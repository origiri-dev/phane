//! Draws directly into Qt's own in-flight `VkCommandBuffer`/`VkRenderPass`
//! via a `QSGRenderNode` (see `cpp/viewport_render_item.cpp`). wgpu's
//! `create_render_pipeline` isn't usable here -- wgpu expects to own and
//! begin/submit its own command buffer, not append to one Qt already has
//! open -- so the WGSL source is compiled straight to SPIR-V with `naga`
//! and the `VkPipeline`/`VkShaderModule` are built directly with `ash`.
//!
//! Drives `nidi_core::PbdMesh`'s physics step every frame and re-uploads
//! its vertex positions, so the mesh is genuinely simulated, not just
//! displayed. Every mesh node samples the same texture (see
//! `crate::texture::Texture`) through one shared descriptor set -- there's
//! only one image asset right now, so per-node textures aren't justified
//! yet.

use crate::camera::{self, Camera};
use crate::texture::Texture;
use anyhow::{Context, Result};
use ash::vk;
use glam::{EulerRot, Mat4, Quat, Vec2, Vec3};
use nidi_core::{Geometry, NodeId, PbdMesh, Scene, Transform};
use origami_vulkan_bridge::vk_buffer::{
    GpuBuffer, GrowableInstanceBuffer, compile_spirv, find_memory_type_index, sample_count_flags,
    write_into_buffer,
};
use origami_vulkan_bridge::vulkan_bridge::SharedVulkanContext;
use std::collections::HashMap;
use std::time::Instant;

const TEXTURE_BYTES: &[u8] = include_bytes!("../../assets/openmoji_1F600_test.png");

const GRID_COLS: usize = 24;
const GRID_ROWS: usize = 24;
const MESH_SIZE: f32 = 1.6;
const DAMPING: f32 = 0.96;
const ANCHOR_STRENGTH: f32 = 220.0;
const SOLVER_ITERATIONS: usize = 4;
/// One-time startup displacement ("pluck") of the mesh's center particles,
/// so the physics visibly springs back and settles instead of sitting
/// motionless (an undisturbed PbdMesh has zero velocity and is already at
/// its anchor position, so it would otherwise never move on its own).
const PLUCK_OFFSET: Vec2 = Vec2::new(0.35, -0.25);
const PLUCK_RADIUS: f32 = 0.4;
/// How close (in the mesh's own unit space) the cursor must be to a
/// particle to grab it on mouse press.
const GRAB_RADIUS: f32 = 0.18;
/// Dolly multiplier per 120-unit `QWheelEvent::angleDelta().y()` step (one
/// physical notch on most mice).
const DOLLY_WHEEL_STEP: f32 = 0.1;
/// On-screen radius (item-local pixels, so constant regardless of zoom) of
/// the highlight drawn over each currently-grabbed particle.
const GIZMO_RADIUS_PX: f32 = 5.0;
const GIZMO_COLOR: [f32; 4] = [1.0, 0.85, 0.1, 0.9];
/// How far apart (in the shared "world" unit space Transform::translation
/// lives in) newly-added nodes are placed, so they don't spawn stacked
/// exactly on top of each other. A mesh's own rest size is ~1.6 units
/// wide, so this leaves a visible gap.
const NODE_SPACING: f32 = 2.2;

const SHADER_SRC: &str = r#"
var<immediate> mvp: mat4x4<f32>;
@group(0) @binding(0) var mesh_texture: texture_2d<f32>;
@group(0) @binding(1) var mesh_sampler: sampler;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
) -> VertexOutput {
    return VertexOutput(mvp * vec4<f32>(pos, 0.0, 1.0), uv);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    return textureSample(mesh_texture, mesh_sampler, in.uv);
}
"#;

/// Highlight ring drawn over each grabbed particle. Instanced quad ->
/// circle-SDF-with-antialiased-edge, same technique as cettila's
/// `graph_render::CIRCLE_SHADER_SRC` (this crate doesn't depend on
/// cettila-renderer, so it's reproduced rather than shared).
const GIZMO_SHADER_SRC: &str = r#"
var<immediate> mvp: mat4x4<f32>;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) local_uv: vec2<f32>,
    @location(1) color: vec4<f32>,
}

@vertex
fn vs_main(
    @builtin(vertex_index) vertex_index: u32,
    @location(0) center: vec2<f32>,
    @location(1) radius: f32,
    @location(2) color: vec4<f32>,
) -> VertexOutput {
    var corner = vec2<f32>(-1.0, -1.0);
    switch vertex_index {
        case 1u, 4u: { corner = vec2<f32>(1.0, -1.0); }
        case 2u, 3u: { corner = vec2<f32>(-1.0, 1.0); }
        case 5u: { corner = vec2<f32>(1.0, 1.0); }
        default: {}
    }
    let world_pos = center + corner * radius;
    return VertexOutput(mvp * vec4<f32>(world_pos, 0.0, 1.0), corner, color);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let dist = length(in.local_uv);
    let edge_width = max(fwidth(dist), 0.0001);
    let alpha = 1.0 - smoothstep(1.0 - edge_width, 1.0 + edge_width, dist);
    return vec4<f32>(in.color.rgb, in.color.a * alpha);
}
"#;

fn pack_rgba(color: [f32; 4]) -> u32 {
    let to_u8 = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
    u32::from_le_bytes([
        to_u8(color[0]),
        to_u8(color[1]),
        to_u8(color[2]),
        to_u8(color[3]),
    ])
}

const PUSH_CONSTANT_SIZE: u32 = 64; // just the mat4x4 mvp

#[repr(C)]
#[derive(Clone, Copy)]
struct GizmoInstance {
    center: [f32; 2],
    radius: f32,
    color_rgba: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Vertex {
    pos: [f32; 2],
    uv: [f32; 2],
}

fn build_indices(cols: usize, rows: usize) -> Vec<u16> {
    let idx = |c: usize, r: usize| (r * cols + c) as u16;
    let mut indices = Vec::with_capacity((cols - 1) * (rows - 1) * 6);
    for r in 0..rows - 1 {
        for c in 0..cols - 1 {
            indices.push(idx(c, r));
            indices.push(idx(c + 1, r));
            indices.push(idx(c, r + 1));

            indices.push(idx(c + 1, r));
            indices.push(idx(c + 1, r + 1));
            indices.push(idx(c, r + 1));
        }
    }
    indices
}

/// Maps the mesh's own rest-space coordinates (roughly -0.8..0.8) to the
/// item's local pixel coordinates that `ViewportRenderNode::render`'s mvp
/// expects: first the owning `Scene` node's `world_matrix` (so moving/
/// rotating/scaling the node via `Scene::set_local_transform` actually
/// takes visible effect, Z included), then `view_proj` (the camera's
/// perspective projection -- see `Camera`) via `camera::project_to_screen`.
/// Recomputed every frame (cheap relative to the physics step itself) so
/// none of window resize, node transform, or camera orbit/dolly needs its
/// own invalidation path.
fn mesh_to_vertices(
    mesh: &PbdMesh,
    world_matrix: Mat4,
    view_proj: Mat4,
    viewport_width: f32,
    viewport_height: f32,
) -> Vec<Vertex> {
    mesh.particles
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let c = i % mesh.cols;
            let r = i / mesh.cols;
            let u = c as f32 / (mesh.cols - 1) as f32;
            let v = 1.0 - r as f32 / (mesh.rows - 1) as f32;
            let world_pos = world_matrix.transform_point3(Vec3::new(p.pos.x, p.pos.y, 0.0));
            let screen_pos =
                camera::project_to_screen(world_pos, view_proj, viewport_width, viewport_height);
            Vertex {
                pos: [screen_pos.x, screen_pos.y],
                uv: [u, v],
            }
        })
        .collect()
}

/// # Safety
/// `ash_device` must be a valid `VkDevice`, and `memory_properties` must be
/// the memory properties of the physical device `ash_device` was created
/// from. Same contract as `origami_vulkan_bridge::vk_buffer::create_instance_buffer`,
/// just with `INDEX_BUFFER` usage instead of `VERTEX_BUFFER` -- indices are
/// static for this mesh's lifetime, so this is only ever called once (no
/// growable/update counterpart needed).
unsafe fn create_index_buffer(
    ash_device: &ash::Device,
    memory_properties: &vk::PhysicalDeviceMemoryProperties,
    indices: &[u16],
) -> Result<GpuBuffer> {
    let size = (indices.len() * std::mem::size_of::<u16>()) as vk::DeviceSize;
    let buffer_info = vk::BufferCreateInfo::default()
        .size(size)
        .usage(vk::BufferUsageFlags::INDEX_BUFFER)
        .sharing_mode(vk::SharingMode::EXCLUSIVE);
    let buffer =
        unsafe { ash_device.create_buffer(&buffer_info, None) }.context("vkCreateBuffer failed")?;

    let requirements = unsafe { ash_device.get_buffer_memory_requirements(buffer) };
    let memory_type_index = find_memory_type_index(
        memory_properties,
        requirements.memory_type_bits,
        vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
    )?;
    let alloc_info = vk::MemoryAllocateInfo::default()
        .allocation_size(requirements.size)
        .memory_type_index(memory_type_index);
    let memory = unsafe { ash_device.allocate_memory(&alloc_info, None) }
        .context("vkAllocateMemory failed")?;
    unsafe { ash_device.bind_buffer_memory(buffer, memory, 0) }
        .context("vkBindBufferMemory failed")?;

    let gpu_buffer = GpuBuffer { buffer, memory };
    unsafe { write_into_buffer(ash_device, &gpu_buffer, indices) };
    Ok(gpu_buffer)
}

pub struct MeshRenderer {
    ash_device: ash::Device,
    memory_properties: vk::PhysicalDeviceMemoryProperties,
    vs_module: vk::ShaderModule,
    fs_module: vk::ShaderModule,
    /// The mesh's own pipeline layout: push constant (mvp) + the texture
    /// descriptor set layout below. Kept separate from the gizmo's
    /// `pipeline_layout` (push constant only, no descriptor sets) since
    /// the gizmo shader doesn't sample anything.
    mesh_pipeline_layout: vk::PipelineLayout,
    texture: Texture,
    descriptor_set_layout: vk::DescriptorSetLayout,
    descriptor_pool: vk::DescriptorPool,
    /// One shared descriptor set bound for every mesh node's draw call --
    /// there's only one texture asset right now, so nothing about it
    /// varies per node.
    descriptor_set: vk::DescriptorSet,
    pipeline_layout: vk::PipelineLayout,
    cached_pipeline: Option<(vk::RenderPass, vk::SampleCountFlags, vk::Pipeline)>,
    /// One vertex buffer per mesh node (all nodes share the same grid
    /// topology, hence one shared `index_buffer` below, but each has its
    /// own deforming particle positions).
    vertex_buffers: HashMap<NodeId, GrowableInstanceBuffer<Vertex>>,
    index_buffer: GpuBuffer,
    index_count: u32,
    /// Highlight-ring pass, drawn after the mesh so it's always on top.
    /// Shares `pipeline_layout` (identical push-constant layout: just the
    /// mvp), but needs its own shader modules/pipeline/instance buffer
    /// since its vertex input (instanced center/radius/color) differs from
    /// the mesh's (per-vertex pos/uv).
    gizmo_vs_module: vk::ShaderModule,
    gizmo_fs_module: vk::ShaderModule,
    cached_gizmo_pipeline: Option<(vk::RenderPass, vk::SampleCountFlags, vk::Pipeline)>,
    gizmo_instances: GrowableInstanceBuffer<GizmoInstance>,
    gizmo_instance_count: u32,
    scene: Scene,
    /// All mesh nodes in creation order (also drives outliner ordering via
    /// `selected_node_index`/`select_node`'s index-into-this-vec scheme).
    mesh_nodes: Vec<NodeId>,
    /// The node a properties panel edits and a mouse-down grabs, if it
    /// lands near one of its particles. `None` only before the first node
    /// exists, which currently never happens (`new()` always creates one).
    selected_node: Option<NodeId>,
    last_step: Instant,
    /// Viewport size from the most recent `record()` call, used to convert
    /// mouse event coordinates (item-local pixels, from the GUI thread)
    /// back into mesh space. A frame stale at worst (mouse events and
    /// `record()` both go through the same `Mutex<MeshRenderer>`, just not
    /// in a fixed order relative to each other), which is imperceptible
    /// for a value that only changes on window resize.
    last_viewport_size: (f32, f32),
    cursor: Vec2,
    dragging: bool,
    /// Grabbed particle indices, each paired with its fixed offset from
    /// `cursor` at grab time (so the dragged region keeps its shape
    /// relative to the cursor rather than snapping to it) and the
    /// particle's `inv_mass` at grab time, restored on release instead of
    /// a hardcoded `1.0` -- this is what makes a permanent edit-mode pin
    /// (see `on_mouse_right_press`) survive being re-grabbed and released.
    grabbed: Vec<(usize, Vec2, f32)>,
    /// Free-orbit perspective camera -- the *view*, not any node's
    /// transform (applied on top of each mesh node's own `world_matrix`).
    /// See `crate::camera`.
    camera: Camera,
    orbiting: bool,
    orbit_start_cursor_screen: Vec2,
    orbit_start_yaw_pitch: (f32, f32),
    /// Middle-mouse-drag pan (translates `camera.target`), same start-
    /// relative convention as the orbit fields above.
    panning: bool,
    pan_start_cursor_screen: Vec2,
    pan_start_target: Vec3,
    /// Editor-wide mode toggle (not per-node -- there's only one
    /// interaction state today). While `true`: physics stepping is paused
    /// for every node (static-pose editing) and dragging a particle moves
    /// its `rest_pos` along with `pos`, so the edit sticks once you
    /// release instead of springing back. See
    /// `.agents/tasks/editor-editing-workflow.md`'s Priority 2.
    edit_mode: bool,
}

impl MeshRenderer {
    /// # Safety
    /// `ctx`'s `wgpu::Device` must actually be backed by the Vulkan
    /// backend (`as_hal::<Vulkan>` must return `Some`).
    pub unsafe fn new(ctx: &SharedVulkanContext) -> Result<Self> {
        let ash_device = {
            let hal_device_guard = unsafe { ctx.wgpu_device.as_hal::<wgpu_hal::api::Vulkan>() }
                .context("wgpu::Device::as_hal::<Vulkan> returned None")?;
            hal_device_guard.raw_device().clone()
        };
        let memory_properties = unsafe {
            ctx.raw_instance
                .get_physical_device_memory_properties(ctx.raw_physical_device)
        };

        let vs_spirv = compile_spirv(SHADER_SRC, naga::ShaderStage::Vertex, "vs_main")?;
        let fs_spirv = compile_spirv(SHADER_SRC, naga::ShaderStage::Fragment, "fs_main")?;
        let create_shader_module = |code: &[u32]| -> Result<vk::ShaderModule> {
            unsafe {
                ash_device
                    .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(code), None)
            }
            .context("vkCreateShaderModule failed")
        };
        let vs_module = create_shader_module(&vs_spirv)?;
        let fs_module = create_shader_module(&fs_spirv)?;

        let gizmo_vs_spirv = compile_spirv(GIZMO_SHADER_SRC, naga::ShaderStage::Vertex, "vs_main")?;
        let gizmo_fs_spirv =
            compile_spirv(GIZMO_SHADER_SRC, naga::ShaderStage::Fragment, "fs_main")?;
        let gizmo_vs_module = create_shader_module(&gizmo_vs_spirv)?;
        let gizmo_fs_module = create_shader_module(&gizmo_fs_spirv)?;

        let push_constant_range = vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::VERTEX)
            .offset(0)
            .size(PUSH_CONSTANT_SIZE);
        let pipeline_layout = unsafe {
            ash_device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .push_constant_ranges(std::slice::from_ref(&push_constant_range)),
                None,
            )
        }
        .context("vkCreatePipelineLayout failed")?;

        let queue = {
            let hal_queue_guard = unsafe { ctx.wgpu_queue.as_hal::<wgpu_hal::api::Vulkan>() }
                .context("wgpu::Queue::as_hal::<Vulkan> returned None")?;
            hal_queue_guard.as_raw()
        };
        let texture_rgba = image::load_from_memory(TEXTURE_BYTES)
            .context("failed to decode embedded texture")?
            .to_rgba8();
        let (texture_width, texture_height) = texture_rgba.dimensions();
        let texture = unsafe {
            Texture::from_rgba8(
                &ash_device,
                &memory_properties,
                queue,
                ctx.queue_family_index,
                texture_width,
                texture_height,
                texture_rgba.as_raw(),
            )
        }?;

        let descriptor_set_layout = {
            let bindings = [
                vk::DescriptorSetLayoutBinding::default()
                    .binding(0)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::FRAGMENT),
                vk::DescriptorSetLayoutBinding::default()
                    .binding(1)
                    .descriptor_type(vk::DescriptorType::SAMPLER)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            ];
            unsafe {
                ash_device.create_descriptor_set_layout(
                    &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                    None,
                )
            }
            .context("vkCreateDescriptorSetLayout failed")?
        };

        let descriptor_pool = {
            let pool_sizes = [
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::SAMPLED_IMAGE,
                    descriptor_count: 1,
                },
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::SAMPLER,
                    descriptor_count: 1,
                },
            ];
            unsafe {
                ash_device.create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .max_sets(1)
                        .pool_sizes(&pool_sizes),
                    None,
                )
            }
            .context("vkCreateDescriptorPool failed")?
        };

        let descriptor_set = {
            let layouts = [descriptor_set_layout];
            let alloc_info = vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(descriptor_pool)
                .set_layouts(&layouts);
            unsafe { ash_device.allocate_descriptor_sets(&alloc_info) }
                .context("vkAllocateDescriptorSets failed")?[0]
        };

        {
            let image_info = vk::DescriptorImageInfo::default()
                .image_view(texture.view())
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
            let sampler_info = vk::DescriptorImageInfo::default().sampler(texture.sampler());
            let writes = [
                vk::WriteDescriptorSet::default()
                    .dst_set(descriptor_set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(std::slice::from_ref(&image_info)),
                vk::WriteDescriptorSet::default()
                    .dst_set(descriptor_set)
                    .dst_binding(1)
                    .descriptor_type(vk::DescriptorType::SAMPLER)
                    .image_info(std::slice::from_ref(&sampler_info)),
            ];
            unsafe { ash_device.update_descriptor_sets(&writes, &[]) };
        }

        let mesh_pipeline_layout = {
            let set_layouts = [descriptor_set_layout];
            unsafe {
                ash_device.create_pipeline_layout(
                    &vk::PipelineLayoutCreateInfo::default()
                        .set_layouts(&set_layouts)
                        .push_constant_ranges(std::slice::from_ref(&push_constant_range)),
                    None,
                )
            }
            .context("vkCreatePipelineLayout failed")?
        };

        let mut mesh = PbdMesh::new_grid(
            GRID_COLS,
            GRID_ROWS,
            Vec2::splat(MESH_SIZE),
            DAMPING,
            ANCHOR_STRENGTH,
            SOLVER_ITERATIONS,
        );
        // "Pluck" the center of the mesh so the physics has something to
        // visibly do on startup (see PLUCK_OFFSET's doc comment).
        for i in mesh.particles_near(Vec2::ZERO, PLUCK_RADIUS) {
            mesh.particles[i].pos += PLUCK_OFFSET;
        }

        let mut scene = Scene::new();
        let mesh_node = scene.create_node("mesh 0");
        scene.set_geometry(mesh_node, Geometry::PbdMesh(mesh));

        let indices = build_indices(GRID_COLS, GRID_ROWS);
        let index_count = indices.len() as u32;
        let index_buffer =
            unsafe { create_index_buffer(&ash_device, &memory_properties, &indices) }?;

        Ok(Self {
            ash_device,
            memory_properties,
            vs_module,
            fs_module,
            mesh_pipeline_layout,
            texture,
            descriptor_set_layout,
            descriptor_pool,
            descriptor_set,
            pipeline_layout,
            cached_pipeline: None,
            vertex_buffers: HashMap::new(),
            index_buffer,
            index_count,
            gizmo_vs_module,
            gizmo_fs_module,
            cached_gizmo_pipeline: None,
            gizmo_instances: GrowableInstanceBuffer::default(),
            gizmo_instance_count: 0,
            scene,
            mesh_nodes: vec![mesh_node],
            selected_node: Some(mesh_node),
            last_step: Instant::now(),
            last_viewport_size: (0.0, 0.0),
            cursor: Vec2::ZERO,
            dragging: false,
            grabbed: Vec::new(),
            camera: Camera::default(),
            orbiting: false,
            orbit_start_cursor_screen: Vec2::ZERO,
            orbit_start_yaw_pitch: (0.0, 0.0),
            edit_mode: false,
        })
    }

    pub fn edit_mode(&self) -> bool {
        self.edit_mode
    }

    pub fn set_edit_mode(&mut self, on: bool) {
        self.edit_mode = on;
    }

    /// Nodes ordered by distance from the camera's eye to their world-space
    /// origin -- `ascending` (nearest first) for mouse-pick priority
    /// (frontmost mesh under the cursor wins), descending (farthest first)
    /// for draw order (painter's algorithm; there's still no depth buffer,
    /// same as before 3D-ification -- see `.agents/tasks/editor-editing-workflow.md`).
    fn nodes_sorted_by_distance(&self, ascending: bool) -> Vec<NodeId> {
        let eye = self.camera.eye();
        let mut nodes: Vec<(NodeId, f32)> = self
            .mesh_nodes
            .iter()
            .map(|&id| {
                let world_pos = self
                    .scene
                    .node(id)
                    .map(|n| n.world_matrix.transform_point3(Vec3::ZERO))
                    .unwrap_or(Vec3::ZERO);
                (id, world_pos.distance_squared(eye))
            })
            .collect();
        nodes.sort_by(|a, b| {
            if ascending {
                a.1.total_cmp(&b.1)
            } else {
                b.1.total_cmp(&a.1)
            }
        });
        nodes.into_iter().map(|(id, _)| id).collect()
    }

    fn mesh_mut(&mut self, id: NodeId) -> Option<&mut PbdMesh> {
        let node = self.scene.node_mut(id)?;
        match node.geometry.as_mut()? {
            Geometry::PbdMesh(mesh) => Some(mesh),
        }
    }

    /// Inverts `mesh_to_vertices`' mapping: casts a ray from the camera
    /// through the item-local pixel coordinate, intersects it with `id`'s
    /// own world-space XY plane (its `world_matrix`-transformed origin and
    /// Z axis), and inverse-transforms the hit point into `id`'s local
    /// space -- the space `PbdMesh::particles_near`/`particles[i].pos`
    /// operate in. Returns `Vec2::ZERO` if the viewport has no area yet or
    /// the ray is (near-)parallel to the plane, neither of which should
    /// happen in practice once a frame has rendered.
    fn screen_to_node_local(&self, id: NodeId, screen_x: f32, screen_y: f32) -> Vec2 {
        let (width, height) = self.last_viewport_size;
        if width <= 0.0 || height <= 0.0 {
            return Vec2::ZERO;
        }
        let view_proj = self.camera.view_projection(width / height);
        let (origin, dir) =
            camera::screen_to_ray(screen_x, screen_y, width, height, view_proj.inverse());

        let world_matrix = self
            .scene
            .node(id)
            .map(|n| n.world_matrix)
            .unwrap_or(Mat4::IDENTITY);
        let plane_point = world_matrix.transform_point3(Vec3::ZERO);
        let plane_normal = world_matrix.transform_vector3(Vec3::Z).normalize_or_zero();

        let denom = dir.dot(plane_normal);
        if denom.abs() < 1e-6 {
            return Vec2::ZERO;
        }
        let t = (plane_point - origin).dot(plane_normal) / denom;
        let world_hit = origin + dir * t;
        let local_pos = world_matrix.inverse().transform_point3(world_hit);
        Vec2::new(local_pos.x, local_pos.y)
    }

    pub fn node_count(&self) -> u32 {
        self.mesh_nodes.len() as u32
    }

    /// Index into `mesh_nodes` (and so into whatever list an outliner
    /// built from it), not the `NodeId` itself -- QML/C++ never need to
    /// know `NodeId`'s representation this way.
    pub fn selected_node_index(&self) -> Option<u32> {
        let selected = self.selected_node?;
        self.mesh_nodes
            .iter()
            .position(|&id| id == selected)
            .map(|i| i as u32)
    }

    pub fn select_node(&mut self, index: u32) {
        if let Some(&id) = self.mesh_nodes.get(index as usize) {
            self.selected_node = Some(id);
        }
    }

    /// Creates a new mesh node (same grid/physics parameters and startup
    /// "pluck" as the first one), placed `NODE_SPACING` further along X
    /// than the previous node so new nodes don't spawn stacked on top of
    /// each other, and selects it.
    pub fn add_mesh_node(&mut self) -> NodeId {
        let index = self.mesh_nodes.len();
        let mut mesh = PbdMesh::new_grid(
            GRID_COLS,
            GRID_ROWS,
            Vec2::splat(MESH_SIZE),
            DAMPING,
            ANCHOR_STRENGTH,
            SOLVER_ITERATIONS,
        );
        for i in mesh.particles_near(Vec2::ZERO, PLUCK_RADIUS) {
            mesh.particles[i].pos += PLUCK_OFFSET;
        }

        let node = self.scene.create_node(format!("mesh {index}"));
        self.scene.set_geometry(node, Geometry::PbdMesh(mesh));
        self.scene.set_local_transform(
            node,
            Transform {
                translation: Vec3::new(NODE_SPACING * index as f32, 0.0, 0.0),
                ..Default::default()
            },
        );

        self.mesh_nodes.push(node);
        self.selected_node = Some(node);
        node
    }

    /// Tries every mesh node (nearest-to-camera first) for a particle near
    /// the press; the first one that has one gets selected and grabbed
    /// (see the field docs on `grabbed`/`dragging`/`selected_node`). If
    /// none do, starts orbiting the camera instead, so clicking empty
    /// space never has to be distinguished from "grab" by anything above
    /// this layer (QML, C++).
    pub fn on_mouse_press(&mut self, screen_x: f32, screen_y: f32) {
        let node_ids = self.nodes_sorted_by_distance(true);
        for id in node_ids {
            let cursor = self.screen_to_node_local(id, screen_x, screen_y);
            let near = match self.mesh_mut(id) {
                Some(mesh) => mesh.particles_near(cursor, GRAB_RADIUS),
                None => Vec::new(),
            };
            if near.is_empty() {
                continue;
            }

            self.selected_node = Some(id);
            self.cursor = cursor;
            self.dragging = true;
            let grabbed = match self.mesh_mut(id) {
                Some(mesh) => {
                    let grabbed: Vec<(usize, Vec2, f32)> = near
                        .iter()
                        .map(|&i| {
                            (
                                i,
                                mesh.particles[i].pos - cursor,
                                mesh.particles[i].inv_mass,
                            )
                        })
                        .collect();
                    for &i in &near {
                        mesh.particles[i].inv_mass = 0.0;
                    }
                    grabbed
                }
                None => Vec::new(),
            };
            self.grabbed = grabbed;
            return;
        }

        self.orbiting = true;
        self.orbit_start_cursor_screen = Vec2::new(screen_x, screen_y);
        self.orbit_start_yaw_pitch = (self.camera.yaw, self.camera.pitch);
    }

    /// Edit-mode-only: toggles a permanent pin (`inv_mass` 0/1) on the
    /// particle nearest the click, in the nearest node that has one within
    /// `GRAB_RADIUS` (same picking convention as `on_mouse_press`). A
    /// no-op outside edit mode, so right-click can't accidentally pin
    /// anything while just using the viewport normally.
    pub fn on_mouse_right_press(&mut self, screen_x: f32, screen_y: f32) {
        if !self.edit_mode {
            return;
        }
        let node_ids = self.nodes_sorted_by_distance(true);
        for id in node_ids {
            let cursor = self.screen_to_node_local(id, screen_x, screen_y);
            let Some(mesh) = self.mesh_mut(id) else {
                continue;
            };
            let near = mesh.particles_near(cursor, GRAB_RADIUS);
            let Some(&i) = near.first() else {
                continue;
            };
            mesh.particles[i].inv_mass = if mesh.particles[i].inv_mass == 0.0 {
                1.0
            } else {
                0.0
            };
            return;
        }
    }

    pub fn on_mouse_move(&mut self, screen_x: f32, screen_y: f32) {
        if self.orbiting {
            let current = Vec2::new(screen_x, screen_y);
            let delta = current - self.orbit_start_cursor_screen;
            let (start_yaw, start_pitch) = self.orbit_start_yaw_pitch;
            self.camera
                .orbit_from(start_yaw, start_pitch, delta.x, delta.y);
            return;
        }
        if let (true, Some(id)) = (self.dragging, self.selected_node) {
            self.cursor = self.screen_to_node_local(id, screen_x, screen_y);
        }
    }

    /// Restores every currently-grabbed particle's pre-grab `inv_mass`
    /// (see `grabbed`'s field doc), handing non-pinned ones back to
    /// `PbdMesh::step`'s own anchor-spring integration -- the "spring
    /// back" moment in Simulate mode. A permanently-pinned particle
    /// (`inv_mass` already `0.0` before the grab, via
    /// `on_mouse_right_press`) stays pinned instead. Also ends an orbit,
    /// if one was in progress. Leaves `selected_node` as-is: the node
    /// stays selected (and so stays shown in a properties panel) after you
    /// let go of it.
    pub fn on_mouse_release(&mut self) {
        self.orbiting = false;
        self.dragging = false;
        let grabbed = std::mem::take(&mut self.grabbed);
        if let Some(id) = self.selected_node {
            if let Some(mesh) = self.mesh_mut(id) {
                for &(i, _, inv_mass) in &grabbed {
                    mesh.particles[i].inv_mass = inv_mass;
                }
            }
        }
    }

    /// `angle_delta_y` is `QWheelEvent::angleDelta().y()` -- typically
    /// ±120 per physical notch on a mouse wheel, finer/continuous on a
    /// touchpad.
    pub fn on_wheel(&mut self, angle_delta_y: f32) {
        let steps = angle_delta_y / 120.0;
        // Negated: wheel-up (positive angle_delta_y, the "zoom in" gesture)
        // should shrink distance, i.e. dolly the camera closer.
        let factor = (1.0 + DOLLY_WHEEL_STEP).powf(-steps);
        self.camera.dolly(factor);
    }

    /// Reads back the *selected* node's own `Transform` as (x, y, rotation
    /// in degrees around Z, uniform scale) -- the 2D-relevant subset a
    /// properties panel edits. Assumes the rotation is Z-only and the
    /// scale is uniform, which holds as long as `set_node_transform` is
    /// the only thing that ever calls `Scene::set_local_transform`.
    /// Returns the identity-transform values if nothing is selected.
    pub fn node_transform(&self) -> (f32, f32, f32, f32) {
        let transform = self
            .selected_node
            .and_then(|id| self.scene.node(id))
            .map(|n| n.local_transform)
            .unwrap_or_default();
        let (_, _, z_radians) = transform.rotation.to_euler(EulerRot::XYZ);
        (
            transform.translation.x,
            transform.translation.y,
            z_radians.to_degrees(),
            transform.scale.x,
        )
    }

    /// No-op if nothing is selected.
    pub fn set_node_transform(&mut self, x: f32, y: f32, rotation_degrees: f32, scale: f32) {
        let Some(id) = self.selected_node else {
            return;
        };
        self.scene.set_local_transform(
            id,
            Transform {
                translation: Vec3::new(x, y, 0.0),
                rotation: Quat::from_rotation_z(rotation_degrees.to_radians()),
                scale: Vec3::splat(scale),
            },
        );
    }

    fn ensure_pipeline(
        &mut self,
        render_pass: vk::RenderPass,
        sample_count: vk::SampleCountFlags,
    ) -> Result<vk::Pipeline> {
        if let Some((cached_pass, cached_samples, pipeline)) = self.cached_pipeline {
            if cached_pass == render_pass && cached_samples == sample_count {
                return Ok(pipeline);
            }
            unsafe { self.ash_device.destroy_pipeline(pipeline, None) };
            self.cached_pipeline = None;
        }

        let entry_vs = c"vs_main";
        let entry_fs = c"fs_main";
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(self.vs_module)
                .name(entry_vs),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(self.fs_module)
                .name(entry_fs),
        ];

        let binding = vk::VertexInputBindingDescription::default()
            .binding(0)
            .stride(std::mem::size_of::<Vertex>() as u32)
            .input_rate(vk::VertexInputRate::VERTEX);
        let attributes = [
            vk::VertexInputAttributeDescription::default()
                .location(0)
                .binding(0)
                .format(vk::Format::R32G32_SFLOAT)
                .offset(0),
            vk::VertexInputAttributeDescription::default()
                .location(1)
                .binding(0)
                .format(vk::Format::R32G32_SFLOAT)
                .offset(8),
        ];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(std::slice::from_ref(&binding))
            .vertex_attribute_descriptions(&attributes);

        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport_state = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let rasterization = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let multisample =
            vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(sample_count);
        let depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default();
        let color_blend_attachment = vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(vk::ColorComponentFlags::RGBA);
        let color_blend = vk::PipelineColorBlendStateCreateInfo::default()
            .attachments(std::slice::from_ref(&color_blend_attachment));
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic_state =
            vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);

        let create_info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&input_assembly)
            .viewport_state(&viewport_state)
            .rasterization_state(&rasterization)
            .multisample_state(&multisample)
            .depth_stencil_state(&depth_stencil)
            .color_blend_state(&color_blend)
            .dynamic_state(&dynamic_state)
            .layout(self.mesh_pipeline_layout)
            .render_pass(render_pass)
            .subpass(0);

        let pipeline = unsafe {
            self.ash_device.create_graphics_pipelines(
                vk::PipelineCache::null(),
                std::slice::from_ref(&create_info),
                None,
            )
        }
        .map_err(|(_, err)| err)
        .context("vkCreateGraphicsPipelines failed")?[0];

        self.cached_pipeline = Some((render_pass, sample_count, pipeline));
        Ok(pipeline)
    }

    fn ensure_gizmo_pipeline(
        &mut self,
        render_pass: vk::RenderPass,
        sample_count: vk::SampleCountFlags,
    ) -> Result<vk::Pipeline> {
        if let Some((cached_pass, cached_samples, pipeline)) = self.cached_gizmo_pipeline {
            if cached_pass == render_pass && cached_samples == sample_count {
                return Ok(pipeline);
            }
            unsafe { self.ash_device.destroy_pipeline(pipeline, None) };
            self.cached_gizmo_pipeline = None;
        }

        let entry_vs = c"vs_main";
        let entry_fs = c"fs_main";
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(self.gizmo_vs_module)
                .name(entry_vs),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(self.gizmo_fs_module)
                .name(entry_fs),
        ];

        let binding = vk::VertexInputBindingDescription::default()
            .binding(0)
            .stride(std::mem::size_of::<GizmoInstance>() as u32)
            .input_rate(vk::VertexInputRate::INSTANCE);
        let attributes = [
            vk::VertexInputAttributeDescription::default()
                .location(0)
                .binding(0)
                .format(vk::Format::R32G32_SFLOAT)
                .offset(0),
            vk::VertexInputAttributeDescription::default()
                .location(1)
                .binding(0)
                .format(vk::Format::R32_SFLOAT)
                .offset(8),
            vk::VertexInputAttributeDescription::default()
                .location(2)
                .binding(0)
                .format(vk::Format::R8G8B8A8_UNORM)
                .offset(12),
        ];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(std::slice::from_ref(&binding))
            .vertex_attribute_descriptions(&attributes);

        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport_state = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let rasterization = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let multisample =
            vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(sample_count);
        let depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default();
        let color_blend_attachment = vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(vk::ColorComponentFlags::RGBA);
        let color_blend = vk::PipelineColorBlendStateCreateInfo::default()
            .attachments(std::slice::from_ref(&color_blend_attachment));
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic_state =
            vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);

        let create_info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&input_assembly)
            .viewport_state(&viewport_state)
            .rasterization_state(&rasterization)
            .multisample_state(&multisample)
            .depth_stencil_state(&depth_stencil)
            .color_blend_state(&color_blend)
            .dynamic_state(&dynamic_state)
            .layout(self.pipeline_layout)
            .render_pass(render_pass)
            .subpass(0);

        let pipeline = unsafe {
            self.ash_device.create_graphics_pipelines(
                vk::PipelineCache::null(),
                std::slice::from_ref(&create_info),
                None,
            )
        }
        .map_err(|(_, err)| err)
        .context("vkCreateGraphicsPipelines failed")?[0];

        self.cached_gizmo_pipeline = Some((render_pass, sample_count, pipeline));
        Ok(pipeline)
    }

    /// # Safety
    /// `cmd` must be actively recording `render_pass` (between
    /// vkCmdBeginRenderPass and vkCmdEndRenderPass), and no other thread
    /// may record to the same `VkCommandBuffer` concurrently.
    ///
    /// This steps the physics and overwrites the vertex buffer in place
    /// every call without waiting for the GPU to finish reading the
    /// previous frame's contents first (unlike cettila's
    /// `GraphRenderer::update_instances`, which requires callers to fence
    /// via `wait_render_idle` before overwriting). Acceptable for now
    /// because this is host-coherent memory and the hazard window is a
    /// single frame of a smoothly-animating, purely-visual mesh -- a real
    /// tear here is a dropped/glitched frame, not a correctness bug in the
    /// simulation state itself. Revisit if this ever needs to be
    /// artifact-free (e.g. for a recorded/exported render).
    pub unsafe fn record(
        &mut self,
        cmd: vk::CommandBuffer,
        render_pass: vk::RenderPass,
        viewport_width: f32,
        viewport_height: f32,
        sample_count: u32,
        mvp: &[f32; 16],
        scissor_rect: (i32, i32, u32, u32),
    ) -> Result<()> {
        if viewport_width <= 0.0 || viewport_height <= 0.0 {
            return Ok(());
        }
        self.last_viewport_size = (viewport_width, viewport_height);

        let dt = self.last_step.elapsed().as_secs_f32().min(1.0 / 30.0);
        self.last_step = Instant::now();

        // Recomputes world_matrix for every node whose own or an ancestor's
        // Transform changed since last frame -- see Scene::update's
        // dirty-tracking. A no-op once nothing's moved.
        self.scene.update();
        let view_proj = self
            .camera
            .view_projection(viewport_width / viewport_height);

        let cursor = self.cursor;
        let dragging = self.dragging;
        let edit_mode = self.edit_mode;
        let selected_node = self.selected_node;
        let grabbed = self.grabbed.clone();
        // Farthest-first so nearer nodes draw on top (painter's algorithm --
        // there's no depth buffer; see `nodes_sorted_by_distance`'s doc).
        let node_ids = self.nodes_sorted_by_distance(false);

        // Step every node's physics and re-upload its vertex data,
        // regardless of selection -- unselected meshes keep animating.
        // Only the *selected* node (if `dragging`) has grabbed particles
        // moved to follow the cursor and gets a gizmo highlight.
        let mut gizmo_instances: Vec<GizmoInstance> = Vec::new();
        for id in node_ids.iter().copied() {
            let world_matrix = self
                .scene
                .node(id)
                .map(|n| n.world_matrix)
                .unwrap_or(Mat4::IDENTITY);
            let Some(mesh) = self.mesh_mut(id) else {
                continue;
            };
            let is_dragging_this_node = dragging && selected_node == Some(id);
            if is_dragging_this_node {
                for &(i, offset, _) in &grabbed {
                    let p = &mut mesh.particles[i];
                    p.prev_pos = p.pos;
                    p.pos = cursor + offset;
                    // Edit mode moves the *rest* position too, so the edit
                    // sticks once released instead of the (paused, but
                    // still authoritative once resumed) anchor spring
                    // pulling it back to where it used to be.
                    if edit_mode {
                        p.rest_pos = cursor + offset;
                    }
                }
            }
            if !edit_mode {
                mesh.step(dt);
            }
            let vertices = mesh_to_vertices(
                mesh,
                world_matrix,
                view_proj,
                viewport_width,
                viewport_height,
            );
            if is_dragging_this_node {
                for &(i, _, _) in &grabbed {
                    let p = mesh.particles[i].pos;
                    let world_pos = world_matrix.transform_point3(Vec3::new(p.x, p.y, 0.0));
                    let screen_pos = camera::project_to_screen(
                        world_pos,
                        view_proj,
                        viewport_width,
                        viewport_height,
                    );
                    gizmo_instances.push(GizmoInstance {
                        center: [screen_pos.x, screen_pos.y],
                        radius: GIZMO_RADIUS_PX,
                        color_rgba: pack_rgba(GIZMO_COLOR),
                    });
                }
            }
            // `mesh`'s last use is above (its borrow of `self.scene` ends
            // here), so `self.vertex_buffers`/`self.ash_device` -- disjoint
            // fields -- can be touched again below.
            unsafe {
                self.vertex_buffers.entry(id).or_default().update(
                    &self.ash_device,
                    &self.memory_properties,
                    &vertices,
                    || {},
                )?;
            }
        }

        unsafe {
            self.gizmo_instances.update(
                &self.ash_device,
                &self.memory_properties,
                &gizmo_instances,
                || {},
            )?;
        }
        self.gizmo_instance_count = gizmo_instances.len() as u32;

        let pipeline = self.ensure_pipeline(render_pass, sample_count_flags(sample_count))?;

        // Qt Quick's Vulkan RHI backend uses a negative-height viewport to
        // reconcile Qt's own Y-down coordinate system with Vulkan's clip
        // space (state->projectionMatrix() already assumes this
        // convention), so this must match it or the Y axis renders
        // flipped.
        let viewport = vk::Viewport::default()
            .x(0.0)
            .y(viewport_height)
            .width(viewport_width)
            .height(-viewport_height)
            .min_depth(0.0)
            .max_depth(1.0);
        let target_width = viewport_width as i32;
        let target_height = viewport_height as i32;
        let (raw_x, raw_y, raw_width, raw_height) = scissor_rect;
        let clamped_x = raw_x.clamp(0, target_width);
        let clamped_y = raw_y.clamp(0, target_height);
        let clamped_right = (raw_x.saturating_add(raw_width as i32)).clamp(0, target_width);
        let clamped_bottom = (raw_y.saturating_add(raw_height as i32)).clamp(0, target_height);
        let scissor = vk::Rect2D::default()
            .offset(vk::Offset2D {
                x: clamped_x,
                y: clamped_y,
            })
            .extent(vk::Extent2D {
                width: (clamped_right - clamped_x).max(0) as u32,
                height: (clamped_bottom - clamped_y).max(0) as u32,
            });

        unsafe {
            self.ash_device
                .cmd_set_viewport(cmd, 0, std::slice::from_ref(&viewport));
            self.ash_device
                .cmd_set_scissor(cmd, 0, std::slice::from_ref(&scissor));
            self.ash_device.cmd_push_constants(
                cmd,
                self.mesh_pipeline_layout,
                vk::ShaderStageFlags::VERTEX,
                0,
                std::slice::from_raw_parts(mvp.as_ptr() as *const u8, PUSH_CONSTANT_SIZE as usize),
            );
            self.ash_device
                .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
            self.ash_device.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::GRAPHICS,
                self.mesh_pipeline_layout,
                0,
                &[self.descriptor_set],
                &[],
            );
            self.ash_device.cmd_bind_index_buffer(
                cmd,
                self.index_buffer.buffer,
                0,
                vk::IndexType::UINT16,
            );
            for id in node_ids.iter().copied() {
                if let Some(buf) = self.vertex_buffers.get(&id).and_then(|b| b.buffer()) {
                    self.ash_device
                        .cmd_bind_vertex_buffers(cmd, 0, &[buf.buffer], &[0]);
                    self.ash_device
                        .cmd_draw_indexed(cmd, self.index_count, 1, 0, 0, 0);
                }
            }
        }

        if self.gizmo_instance_count > 0 && self.gizmo_instances.buffer().is_some() {
            {
                let gizmo_pipeline =
                    self.ensure_gizmo_pipeline(render_pass, sample_count_flags(sample_count))?;
                let gizmo_buf = self.gizmo_instances.buffer().unwrap();
                unsafe {
                    self.ash_device.cmd_bind_pipeline(
                        cmd,
                        vk::PipelineBindPoint::GRAPHICS,
                        gizmo_pipeline,
                    );
                    // Re-push explicitly rather than relying on the mvp
                    // pushed for the mesh draw still applying: it's a
                    // different VkPipelineLayout object (no descriptor
                    // sets), and while the two are push-constant-compatible
                    // per spec (identical ranges), re-pushing costs nothing
                    // and sidesteps that subtlety entirely.
                    self.ash_device.cmd_push_constants(
                        cmd,
                        self.pipeline_layout,
                        vk::ShaderStageFlags::VERTEX,
                        0,
                        std::slice::from_raw_parts(
                            mvp.as_ptr() as *const u8,
                            PUSH_CONSTANT_SIZE as usize,
                        ),
                    );
                    self.ash_device
                        .cmd_bind_vertex_buffers(cmd, 0, &[gizmo_buf.buffer], &[0]);
                    self.ash_device
                        .cmd_draw(cmd, 6, self.gizmo_instance_count, 0, 0);
                }
            }
        }
        Ok(())
    }
}

impl Drop for MeshRenderer {
    fn drop(&mut self) {
        unsafe {
            if let Some((_, _, pipeline)) = self.cached_pipeline.take() {
                self.ash_device.destroy_pipeline(pipeline, None);
            }
            if let Some((_, _, pipeline)) = self.cached_gizmo_pipeline.take() {
                self.ash_device.destroy_pipeline(pipeline, None);
            }
            self.ash_device
                .destroy_pipeline_layout(self.pipeline_layout, None);
            self.ash_device
                .destroy_pipeline_layout(self.mesh_pipeline_layout, None);
            // Destroying the pool implicitly frees the descriptor set
            // allocated from it.
            self.ash_device
                .destroy_descriptor_pool(self.descriptor_pool, None);
            self.ash_device
                .destroy_descriptor_set_layout(self.descriptor_set_layout, None);
            self.texture.destroy(&self.ash_device);
            self.ash_device.destroy_shader_module(self.vs_module, None);
            self.ash_device.destroy_shader_module(self.fs_module, None);
            self.ash_device
                .destroy_shader_module(self.gizmo_vs_module, None);
            self.ash_device
                .destroy_shader_module(self.gizmo_fs_module, None);
            for buf in self.vertex_buffers.values_mut() {
                buf.destroy(&self.ash_device);
            }
            self.gizmo_instances.destroy(&self.ash_device);
            origami_vulkan_bridge::vk_buffer::destroy_gpu_buffer(
                &self.ash_device,
                GpuBuffer {
                    buffer: self.index_buffer.buffer,
                    memory: self.index_buffer.memory,
                },
            );
        }
    }
}
