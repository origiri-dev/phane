//! Draws directly into Qt's own in-flight `VkCommandBuffer`/`VkRenderPass`
//! via a `QSGRenderNode` (see `cpp/viewport_render_item.cpp`). wgpu's
//! `create_render_pipeline` isn't usable here -- wgpu expects to own and
//! begin/submit its own command buffer, not append to one Qt already has
//! open -- so the WGSL source is compiled straight to SPIR-V with `naga`
//! and the `VkPipeline`/`VkShaderModule` are built directly with `ash`.
//!
//! Drives `orie_core::PbdMesh`'s physics step every frame and re-uploads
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
use orie_core::{Geometry, NodeId, PbdMesh, Scene, Transform};
pub use origiri_viewport::vulkan::VulkanContext;
use origiri_viewport::vulkan::buffer::{
    GpuBuffer, compile_spirv, create_instance_buffer, destroy_gpu_buffer, find_memory_type_index,
    sample_count_flags, write_into_buffer,
};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

const TEXTURE_BYTES: &[u8] = include_bytes!("../../../assets/openmoji_1F600_test.png");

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
const PLUCK_OFFSET: Vec3 = Vec3::new(0.35, -0.25, 0.0);
const PLUCK_RADIUS: f32 = 0.4;
/// How close, in item-local pixels (so it stays correct regardless of
/// zoom, unlike a local-mesh-unit radius), the cursor must be to a
/// particle's *projected screen position* to grab/pin/delete it. Particles
/// can sit at any depth now (Move Z), so picking is screen-space nearest-
/// projected-vertex rather than a flat-plane local-unit radius -- see
/// `MeshRenderer::nearest_particle_on_screen`.
const GRAB_RADIUS_PX: f32 = 14.0;
/// Dolly multiplier per 120-unit `QWheelEvent::angleDelta().y()` step (one
/// physical notch on most mice).
const DOLLY_WHEEL_STEP: f32 = 0.1;
/// On-screen radius (item-local pixels, so constant regardless of zoom) of
/// the highlight drawn over each currently-grabbed particle.
const GIZMO_RADIUS_PX: f32 = 5.0;
const GIZMO_COLOR: [f32; 4] = [1.0, 0.85, 0.1, 0.9];
/// On-screen radius/color of the small dot marking every particle's
/// position while `edit_mode` is on -- lets you see where a click will
/// actually land for Add/Delete Vertex, instead of guessing at an
/// invisible grid. Smaller and dimmer than `GIZMO_RADIUS_PX`/`GIZMO_COLOR`
/// so an actively-grabbed particle's highlight still reads as distinct.
const VERTEX_DOT_RADIUS_PX: f32 = 3.0;
const VERTEX_DOT_COLOR: [f32; 4] = [0.9, 0.9, 0.95, 0.55];
/// A selected particle's dot uses this instead -- brighter/larger, same
/// `GizmoInstance` mechanism as the unselected dots, just a second color/
/// radius pair.
const SELECTED_VERTEX_DOT_RADIUS_PX: f32 = 4.0;
const SELECTED_VERTEX_DOT_COLOR: [f32; 4] = [1.0, 0.55, 0.15, 0.95];
/// Wireframe (face-edge) overlay color, drawn alongside the vertex dots
/// while `edit_mode` is on, so faces/edges are visible too -- not just
/// vertices. Dim enough not to compete with the texture underneath.
const WIREFRAME_COLOR: [f32; 4] = [0.6, 0.85, 1.0, 0.35];
/// How far apart (in the shared "world" unit space Transform::translation
/// lives in) newly-added nodes are placed, so they don't spawn stacked
/// exactly on top of each other. A mesh's own rest size is ~1.6 units
/// wide, so this leaves a visible gap.
const NODE_SPACING: f32 = 2.2;
/// Reference grid on the world XY plane (Z=0), spatial-orientation aid for
/// the free-orbit camera -- unnecessary before 3D-ification, when every
/// node sat in that same flat plane the camera never left. Deliberately
/// *not* a Y=0 "floor" plane: every mesh node already lives at Z=0 (see
/// `mesh_to_vertices` -- a node's own geometry is authored in its local
/// Z=0 plane), so this grid sits right behind them, coplanar, rather than
/// perpendicular. A floor grid was tried first and rejected: at the
/// camera's default pitch=0, `Camera::eye()`'s height exactly equals the
/// Y=0 plane's own height, so the plane is viewed edge-on and its far
/// corners jitter wildly across the screen (project_to_screen has no
/// near-plane clipping) -- a degenerate case that can't happen here, since
/// `Camera::eye()` is always `distance` (clamped >= `camera::DOLLY_MIN`)
/// units off the Z=0 plane at the default orbit.
const GRID_HALF_EXTENT_UNITS: i32 = 10;
const GRID_SPACING: f32 = 1.0;
const GRID_LINE_COLOR: [f32; 4] = [0.5, 0.5, 0.5, 0.35];
/// Axis lines singled out Blender/Unity-style so orbiting also teaches
/// which way is which: X in red, Y in green.
const GRID_AXIS_X_COLOR: [f32; 4] = [0.85, 0.25, 0.25, 0.7];
const GRID_AXIS_Y_COLOR: [f32; 4] = [0.3, 0.75, 0.35, 0.7];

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

/// Ground-plane reference grid, drawn as a plain per-vertex-colored
/// `LINE_LIST` -- no SDF/instancing needed like the gizmo shader, each line
/// is just two vertices with its own baked color.
const GRID_SHADER_SRC: &str = r#"
var<immediate> mvp: mat4x4<f32>;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
}

@vertex
fn vs_main(
    @location(0) pos: vec2<f32>,
    @location(1) color: vec4<f32>,
) -> VertexOutput {
    return VertexOutput(mvp * vec4<f32>(pos, 0.0, 1.0), color);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    return in.color;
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

#[repr(C)]
#[derive(Clone, Copy)]
struct GridVertex {
    pos: [f32; 2],
    color_rgba: u32,
}

/// How many `record()` calls (frames) a retired `GpuBuffer` sits in
/// `MeshRenderer::retiring_buffers` before actually being destroyed --
/// see `DeferredGrowBuffer`'s doc for why. Generous relative to any
/// realistic swapchain image count (Qt Quick's Vulkan backend typically
/// buffers 2-3 frames deep).
const RETIRE_DELAY_FRAMES: u64 = 4;

/// Like `origiri_vulkan_bridge`'s `GrowableInstanceBuffer` (reuse in place
/// if `data` still fits, else grow), but never blocks and never destroys
/// its old backing buffer synchronously on growth.
///
/// `GrowableInstanceBuffer::update` expects a `wait_idle` closure to be
/// called before it frees an old, possibly-still-GPU-referenced buffer on
/// growth -- appropriate for a renderer that owns its own command buffer
/// submission, but not for this one: `MeshRenderer::record()` always runs
/// *inside* an already-active, Qt-owned render pass (see its own Safety
/// doc), where blocking on `vkDeviceWaitIdle`/`QRhi::finish` is simply
/// illegal -- confirmed via Vulkan validation (`vkEndCommandBuffer():
/// invalid inside an active VkRenderPass`, and everything recorded after
/// that call failing with "called before vkBeginCommandBuffer()") when
/// this was tried. Destroying a buffer itself is a plain host-side call
/// with no render-pass interaction, so it's *not* illegal to call from
/// here -- only the *waiting* was the problem. So: skip the wait
/// entirely, and just defer the actual destroy by
/// `RETIRE_DELAY_FRAMES` frames instead (`MeshRenderer::retiring_buffers`,
/// drained once per `record()` call), by which point the GPU is
/// overwhelmingly certain to be done with it.
struct DeferredGrowBuffer<T> {
    buffer: Option<GpuBuffer>,
    capacity_bytes: usize,
    _marker: std::marker::PhantomData<T>,
}

impl<T> Default for DeferredGrowBuffer<T> {
    fn default() -> Self {
        Self {
            buffer: None,
            capacity_bytes: 0,
            _marker: std::marker::PhantomData,
        }
    }
}

impl<T> DeferredGrowBuffer<T> {
    fn buffer(&self) -> Option<&GpuBuffer> {
        self.buffer.as_ref()
    }

    /// # Safety
    /// `ash_device` must be a valid `VkDevice`, and `memory_properties`
    /// must be the memory properties of the physical device `ash_device`
    /// was created from.
    unsafe fn update(
        &mut self,
        ash_device: &ash::Device,
        memory_properties: &vk::PhysicalDeviceMemoryProperties,
        data: &[T],
        frame_counter: u64,
        retiring_buffers: &mut Vec<(u64, GpuBuffer)>,
    ) -> Result<()> {
        let needed_bytes = std::mem::size_of_val(data);
        if needed_bytes == 0 {
            return Ok(());
        }
        if self.buffer.is_some() && needed_bytes <= self.capacity_bytes {
            unsafe { write_into_buffer(ash_device, self.buffer.as_ref().unwrap(), data) };
        } else {
            if let Some(old) = self.buffer.take() {
                retiring_buffers.push((frame_counter, old));
            }
            self.buffer = unsafe { create_instance_buffer(ash_device, memory_properties, data) }?;
            self.capacity_bytes = needed_bytes;
        }
        Ok(())
    }

    /// # Safety
    /// Same as `destroy_gpu_buffer`: `ash_device` must be valid, and the
    /// buffer (if any) must not currently be referenced by any in-flight
    /// command buffer -- appropriate for final teardown (`Drop for
    /// MeshRenderer`, after `device_wait_idle`), not for a live frame.
    unsafe fn destroy(&mut self, ash_device: &ash::Device) {
        if let Some(buf) = self.buffer.take() {
            unsafe { destroy_gpu_buffer(ash_device, buf) };
        }
    }
}

/// World-space endpoints (Z=0 plane, coplanar with every mesh node -- see
/// `GRID_HALF_EXTENT_UNITS`'s doc for why) of the reference grid's lines,
/// paired with each line's color (see `GRID_LINE_COLOR`/`GRID_AXIS_*_COLOR`).
/// Static -- computed once in `MeshRenderer::new()` and re-projected to
/// screen space fresh every `record()` call (world position never changes,
/// only the camera does).
fn build_grid_lines() -> Vec<(Vec3, Vec3, [f32; 4])> {
    let extent = GRID_HALF_EXTENT_UNITS as f32 * GRID_SPACING;
    let mut lines = Vec::with_capacity((GRID_HALF_EXTENT_UNITS as usize * 2 + 1) * 2);
    for i in -GRID_HALF_EXTENT_UNITS..=GRID_HALF_EXTENT_UNITS {
        let offset = i as f32 * GRID_SPACING;
        let is_axis = i == 0;
        // Line parallel to the X axis, at Y=offset -- this *is* the X axis
        // when offset is 0.
        lines.push((
            Vec3::new(-extent, offset, 0.0),
            Vec3::new(extent, offset, 0.0),
            if is_axis {
                GRID_AXIS_X_COLOR
            } else {
                GRID_LINE_COLOR
            },
        ));
        // Line parallel to the Y axis, at X=offset -- the Y axis when
        // offset is 0.
        lines.push((
            Vec3::new(offset, -extent, 0.0),
            Vec3::new(offset, extent, 0.0),
            if is_axis {
                GRID_AXIS_Y_COLOR
            } else {
                GRID_LINE_COLOR
            },
        ));
    }
    lines
}

/// Flattens a mesh's explicit `faces` (triangle vertex-index triples) into
/// a GPU index buffer -- topology-agnostic, unlike the old grid-formula
/// `build_indices` this replaces (see `orie-core/src/physics.rs`'s
/// `PbdMesh::faces` doc).
fn indices_from_faces(mesh: &PbdMesh) -> Vec<u16> {
    mesh.faces
        .iter()
        .flat_map(|&[a, b, c]| [a as u16, b as u16, c as u16])
        .collect()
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
        .map(|p| {
            let world_pos = world_matrix.transform_point3(p.pos);
            let screen_pos =
                camera::project_to_screen(world_pos, view_proj, viewport_width, viewport_height);
            Vertex {
                pos: [screen_pos.x, screen_pos.y],
                uv: [p.uv.x, p.uv.y],
            }
        })
        .collect()
}

/// # Safety
/// `ash_device` must be a valid `VkDevice`, and `memory_properties` must be
/// the memory properties of the physical device `ash_device` was created
/// from. Same contract as `origiri_vulkan_bridge::vk_buffer::create_instance_buffer`,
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

/// Semantic keyboard actions `MeshRenderer::on_key_press` understands --
/// decoded from the actual `Qt::Key_*` value by the C++ side
/// (`ViewportRenderItem::keyPressEvent`) before crossing the FFI boundary,
/// same "C++ does the Qt-specific part, Rust gets a plain value" convention
/// every other bridge entry point in this file already follows.
enum KeyAction {
    /// G: start a modal grab on the current selection.
    Grab,
    /// X: delete the current selection.
    Delete,
    /// Escape (or right-click, handled directly in
    /// `on_mouse_right_press`): cancel an in-progress modal grab.
    Cancel,
    /// Enter/Return (or left-click, handled directly in
    /// `on_mouse_press`): confirm an in-progress modal grab.
    Confirm,
}

impl KeyAction {
    fn from_u8(action: u8) -> Option<Self> {
        match action {
            0 => Some(Self::Grab),
            1 => Some(Self::Delete),
            2 => Some(Self::Cancel),
            3 => Some(Self::Confirm),
            _ => None,
        }
    }
}

/// A rubber-band drag in progress (`MeshRenderer::box_select`) -- started
/// on a left-press that misses every vertex, while `edit_mode` is on (see
/// `on_mouse_press`'s doc), resolved into `selected_vertices` on release.
struct BoxSelectState {
    start_screen: Vec2,
    current_screen: Vec2,
    /// Shift held at press time: add to `selected_vertices` on release
    /// instead of
    /// replacing it.
    additive: bool,
}

/// A modal grab in progress (`MeshRenderer::modal_grab`), started by
/// pressing G with a non-empty `selected_vertices` -- Blender-style: no mouse
/// button needs to be held, every selected vertex previews following the
/// cursor (see `on_mouse_move`'s doc), and a left-click/Enter commits or a
/// right-click/Escape reverts (see `on_mouse_press`/`on_mouse_right_press`/
/// `on_key_press`).
struct ModalGrabState {
    /// Each grabbed vertex's node, index, world-space position, and
    /// `inv_mass`, all as of the moment G was pressed -- the revert target
    /// on cancel, and the base `world_delta` (see below) is added to.
    grab_positions: Vec<(NodeId, usize, Vec3, f32)>,
    /// World-space translation to apply to every `grab_positions` entry,
    /// recomputed each `on_mouse_move` from the cursor's movement within
    /// the camera-facing plane through the *first* grabbed vertex's own
    /// position -- one shared rigid translation for the whole selection
    /// (matching Blender), not each vertex independently re-projected
    /// (which would distort their relative layout as the camera orbits).
    world_delta: Vec3,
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
    /// One vertex buffer per mesh node (each has its own deforming
    /// particle positions).
    vertex_buffers: HashMap<NodeId, DeferredGrowBuffer<Vertex>>,
    /// One index buffer per mesh node -- each node's `PbdMesh` has its own
    /// explicit `faces` (see `orie-core`), so topology is no longer
    /// guaranteed shared across nodes the way the old grid-formula
    /// `build_indices` assumed. Built once per node at creation time (not
    /// rebuilt per-frame like `vertex_buffers`, since nothing mutates a
    /// node's topology after creation yet).
    index_buffers: HashMap<NodeId, (GpuBuffer, u32)>,
    /// Highlight-ring pass, drawn after the mesh so it's always on top.
    /// Shares `pipeline_layout` (identical push-constant layout: just the
    /// mvp), but needs its own shader modules/pipeline/instance buffer
    /// since its vertex input (instanced center/radius/color) differs from
    /// the mesh's (per-vertex pos/uv).
    gizmo_vs_module: vk::ShaderModule,
    gizmo_fs_module: vk::ShaderModule,
    cached_gizmo_pipeline: Option<(vk::RenderPass, vk::SampleCountFlags, vk::Pipeline)>,
    gizmo_instances: DeferredGrowBuffer<GizmoInstance>,
    gizmo_instance_count: u32,
    /// Ground-plane reference grid, drawn first (before the mesh/gizmo
    /// passes) so meshes draw on top of it -- see `build_grid_lines`. Line
    /// endpoints (`grid_lines`) are static in world space, computed once;
    /// only the projected `grid_vertices` buffer is rebuilt every frame, as
    /// the camera moves. Shares `pipeline_layout` with the gizmo pass (also
    /// push-constant-only, no descriptor sets).
    grid_lines: Vec<(Vec3, Vec3, [f32; 4])>,
    grid_vs_module: vk::ShaderModule,
    grid_fs_module: vk::ShaderModule,
    cached_grid_pipeline: Option<(vk::RenderPass, vk::SampleCountFlags, vk::Pipeline)>,
    grid_vertices: DeferredGrowBuffer<GridVertex>,
    grid_vertex_count: u32,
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
    /// Which particles are selected -- the core persistent state
    /// everything else (G/X, the pane header's Add-Vertex mode aside)
    /// operates on. Unlike the old transient `grabbed`, this survives
    /// across clicks/frames until explicitly changed.
    selected_vertices: HashSet<(NodeId, usize)>,
    /// A rubber-band drag in progress -- see `BoxSelectState`'s doc.
    box_select: Option<BoxSelectState>,
    /// A modal G-grab in progress -- see `ModalGrabState`'s doc.
    modal_grab: Option<ModalGrabState>,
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
    /// Edit-mode-only: while `true`, a plain left-click splits the
    /// clicked face instead of selecting (see `try_split_face_at`) -- the
    /// one remaining "click means something other than select" toggle,
    /// deliberately kept separate from the select/grab/delete core (same
    /// as how Blender's Add/Knife tools are separate from its default
    /// select tool). Toggled from the pane header's menu, not a toolbar.
    add_vertex_mode: bool,
    /// Nodes whose `faces` changed (via `split_face`/`remove_vertex`)
    /// since their GPU index buffer was last built, processed at the
    /// start of the next `record()` call (see `process_pending_index_
    /// rebuilds`). Deliberately *not* rebuilt immediately from the
    /// GUI-thread mouse handler that triggers the edit -- besides being
    /// the wrong thread, `record()` always runs inside an already-active
    /// render pass (see its own Safety doc), where there is no safe point
    /// to block on the GPU at all (see `DeferredGrowBuffer`'s doc for the
    /// full story -- the fix ended up being "never block," not "block on
    /// the right thread").
    pending_index_rebuild: HashSet<NodeId>,
    /// Incremented once per `record()` call. Used only to timestamp
    /// `retiring_buffers` entries.
    frame_counter: u64,
    /// Buffers replaced by a `DeferredGrowBuffer::update` growth (or an
    /// index-buffer rebuild in `process_pending_index_rebuilds`),
    /// paired with the `frame_counter` value at retirement. Actually
    /// destroyed once `RETIRE_DELAY_FRAMES` frames have passed -- see
    /// `DeferredGrowBuffer`'s doc for why this exists instead of an
    /// immediate wait-then-destroy.
    retiring_buffers: Vec<(u64, GpuBuffer)>,
    ctx: VulkanContext,
}

impl MeshRenderer {
    /// # Safety
    /// `ctx` must contain valid Vulkan handles.
    pub unsafe fn new(ctx: &VulkanContext) -> Result<Self> {
        let ash_device = ctx.ash_device.clone();
        let memory_properties = ctx.memory_properties;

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

        let grid_vs_spirv = compile_spirv(GRID_SHADER_SRC, naga::ShaderStage::Vertex, "vs_main")?;
        let grid_fs_spirv = compile_spirv(GRID_SHADER_SRC, naga::ShaderStage::Fragment, "fs_main")?;
        let grid_vs_module = create_shader_module(&grid_vs_spirv)?;
        let grid_fs_module = create_shader_module(&grid_fs_spirv)?;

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

        let queue = ctx.queue;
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
        for i in mesh.particles_near(Vec3::ZERO, PLUCK_RADIUS) {
            mesh.particles[i].pos += PLUCK_OFFSET;
        }

        let indices = indices_from_faces(&mesh);
        let index_count = indices.len() as u32;
        let index_buffer =
            unsafe { create_index_buffer(&ash_device, &memory_properties, &indices) }?;

        let mut scene = Scene::new();
        let mesh_node = scene.create_node("mesh 0");
        scene.set_geometry(mesh_node, Geometry::PbdMesh(mesh));

        let mut index_buffers = HashMap::new();
        index_buffers.insert(mesh_node, (index_buffer, index_count));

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
            index_buffers,
            gizmo_vs_module,
            gizmo_fs_module,
            cached_gizmo_pipeline: None,
            gizmo_instances: DeferredGrowBuffer::default(),
            gizmo_instance_count: 0,
            grid_lines: build_grid_lines(),
            grid_vs_module,
            grid_fs_module,
            cached_grid_pipeline: None,
            grid_vertices: DeferredGrowBuffer::default(),
            grid_vertex_count: 0,
            scene,
            mesh_nodes: vec![mesh_node],
            selected_node: Some(mesh_node),
            last_step: Instant::now(),
            last_viewport_size: (0.0, 0.0),
            selected_vertices: HashSet::new(),
            box_select: None,
            modal_grab: None,
            camera: Camera::default(),
            orbiting: false,
            orbit_start_cursor_screen: Vec2::ZERO,
            orbit_start_yaw_pitch: (0.0, 0.0),
            panning: false,
            pan_start_cursor_screen: Vec2::ZERO,
            pan_start_target: Vec3::ZERO,
            edit_mode: false,
            add_vertex_mode: false,
            pending_index_rebuild: HashSet::new(),
            frame_counter: 0,
            retiring_buffers: Vec::new(),
            ctx: ctx.clone(),
        })
    }

    pub fn edit_mode(&self) -> bool {
        self.edit_mode
    }

    pub fn set_edit_mode(&mut self, on: bool) {
        self.edit_mode = on;
    }

    pub fn add_vertex_mode(&self) -> bool {
        self.add_vertex_mode
    }

    pub fn set_add_vertex_mode(&mut self, on: bool) {
        self.add_vertex_mode = on;
    }

    /// `Some((x, y, width, height))` in item-local pixels (top-left
    /// origin, always non-negative width/height regardless of which
    /// corner the drag started from) while a rubber-band is in progress,
    /// for the QML-side overlay rectangle to bind to -- see
    /// `BoxSelectState`'s doc. `None` when no `box_select` is active.
    pub fn box_select_rect(&self) -> Option<(f32, f32, f32, f32)> {
        let box_select = self.box_select.as_ref()?;
        let min = box_select.start_screen.min(box_select.current_screen);
        let max = box_select.start_screen.max(box_select.current_screen);
        Some((min.x, min.y, max.x - min.x, max.y - min.y))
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

    /// Casts a ray from the camera through the item-local pixel coordinate
    /// and transforms it into `id`'s local space (the space
    /// `PbdMesh::particles`/`faces` operate in). Returns `(Vec3::ZERO,
    /// Vec3::Z)` if the viewport has no area yet, which shouldn't happen
    /// in practice once a frame has rendered.
    fn screen_to_node_ray(&self, id: NodeId, screen_x: f32, screen_y: f32) -> (Vec3, Vec3) {
        let (width, height) = self.last_viewport_size;
        if width <= 0.0 || height <= 0.0 {
            return (Vec3::ZERO, Vec3::Z);
        }
        let view_proj = self.camera.view_projection(width / height);
        let (origin, dir) =
            camera::screen_to_ray(screen_x, screen_y, width, height, view_proj.inverse());

        let world_matrix = self
            .scene
            .node(id)
            .map(|n| n.world_matrix)
            .unwrap_or(Mat4::IDENTITY);
        let inverse = world_matrix.inverse();
        let local_origin = inverse.transform_point3(origin);
        let local_dir = inverse.transform_vector3(dir).normalize_or_zero();
        (local_origin, local_dir)
    }

    /// Intersects the cursor ray (world-space, no per-node transform) with
    /// the plane through `plane_point` whose normal is the camera's own
    /// view direction (`Camera::forward`) -- the "viewport-relative" plane
    /// a modal grab's default (unconstrained) move follows, per the user's
    /// framing ("ビューポートをもとにした平行移動"): pushing/dragging a
    /// vertex always feels relative to what you're currently looking at,
    /// not the mesh node's own (possibly tilted, post-orbit) local axes.
    /// Returns `plane_point` unchanged if the ray is (near-)parallel to
    /// the plane.
    fn screen_to_view_plane_world(&self, screen_x: f32, screen_y: f32, plane_point: Vec3) -> Vec3 {
        let (width, height) = self.last_viewport_size;
        if width <= 0.0 || height <= 0.0 {
            return plane_point;
        }
        let view_proj = self.camera.view_projection(width / height);
        let (origin, dir) =
            camera::screen_to_ray(screen_x, screen_y, width, height, view_proj.inverse());
        let normal = self.camera.forward();
        let denom = dir.dot(normal);
        if denom.abs() < 1e-6 {
            return plane_point;
        }
        let t = (plane_point - origin).dot(normal) / denom;
        origin + dir * t
    }

    /// Screen-space nearest-projected-vertex picking: projects every
    /// particle of `id`'s mesh to item-local pixels (same projection
    /// `mesh_to_vertices` uses for rendering) and returns the index of
    /// whichever lands closest to `(screen_x, screen_y)`, within
    /// `radius_px`, or `None` if none are that close. Unlike the old
    /// flat-plane-then-local-unit-radius approach, this stays correct once
    /// a particle can sit at any depth (Move Z) -- its actual screen
    /// position is what matters, not a flat-plane guess at where it might
    /// be.
    fn nearest_particle_on_screen(
        &self,
        id: NodeId,
        screen_x: f32,
        screen_y: f32,
        radius_px: f32,
    ) -> Option<usize> {
        let (width, height) = self.last_viewport_size;
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        let view_proj = self.camera.view_projection(width / height);
        let world_matrix = self.scene.node(id).map(|n| n.world_matrix)?;
        let mesh = match &self.scene.node(id)?.geometry {
            Some(Geometry::PbdMesh(mesh)) => mesh,
            _ => return None,
        };
        let click = Vec2::new(screen_x, screen_y);
        mesh.particles
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let world_pos = world_matrix.transform_point3(p.pos);
                let screen_pos = camera::project_to_screen(world_pos, view_proj, width, height);
                (i, screen_pos.distance(click))
            })
            .filter(|&(_, dist)| dist <= radius_px)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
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
        for i in mesh.particles_near(Vec3::ZERO, PLUCK_RADIUS) {
            mesh.particles[i].pos += PLUCK_OFFSET;
        }

        let indices = indices_from_faces(&mesh);
        let index_count = indices.len() as u32;
        let index_buffer =
            unsafe { create_index_buffer(&self.ash_device, &self.memory_properties, &indices) }
                .expect("failed to create index buffer for new mesh node");

        let node = self.scene.create_node(format!("mesh {index}"));
        self.scene.set_geometry(node, Geometry::PbdMesh(mesh));
        self.index_buffers.insert(node, (index_buffer, index_count));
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

    /// Left-click dispatch, in priority order:
    /// 1. A modal grab in progress -- confirms it (`confirm_modal_grab`)
    ///    and does nothing else; no selection side-effect, matching
    ///    Blender's "click confirms a transform" convention.
    /// 2. `add_vertex_mode` -- splits the clicked face (`try_split_face_at`),
    ///    the one remaining click-does-something-other-than-select mode.
    /// 3. Otherwise, normal selection: the single *closest* particle on
    ///    screen within `GRAB_RADIUS_PX` (see `nearest_particle_on_screen`'s
    ///    doc), nearest-node-first. A hit toggles it in `selected_vertices`
    ///    if `shift`, else replaces the whole selection with just it. A
    ///    miss starts orbiting if `!edit_mode` (unchanged pre-editing
    ///    behavior), or a rubber-band (`box_select`) if `edit_mode` --
    ///    resolved in `on_mouse_release`, including the "plain click on
    ///    empty clears the selection" case (a zero-size box naturally
    ///    selects nothing, so no separate click-vs-drag distinction is
    ///    needed there).
    pub fn on_mouse_press(&mut self, screen_x: f32, screen_y: f32, shift: bool) {
        if self.modal_grab.is_some() {
            self.confirm_modal_grab();
            return;
        }
        if self.edit_mode && self.add_vertex_mode {
            self.try_split_face_at(screen_x, screen_y);
            return;
        }

        for id in self.nodes_sorted_by_distance(true) {
            let Some(index) =
                self.nearest_particle_on_screen(id, screen_x, screen_y, GRAB_RADIUS_PX)
            else {
                continue;
            };
            if shift {
                if !self.selected_vertices.remove(&(id, index)) {
                    self.selected_vertices.insert((id, index));
                }
            } else {
                self.selected_vertices.clear();
                self.selected_vertices.insert((id, index));
            }
            self.selected_node = Some(id);
            return;
        }

        if self.edit_mode {
            self.box_select = Some(BoxSelectState {
                start_screen: Vec2::new(screen_x, screen_y),
                current_screen: Vec2::new(screen_x, screen_y),
                additive: shift,
            });
        } else {
            self.orbiting = true;
            self.orbit_start_cursor_screen = Vec2::new(screen_x, screen_y);
            self.orbit_start_yaw_pitch = (self.camera.yaw, self.camera.pitch);
        }
    }

    /// `add_vertex_mode`: tries every mesh node (nearest-to-camera first,
    /// same convention as `on_mouse_press`'s picking) for a face
    /// containing the click (a real ray-vs-triangle-plane test, via
    /// `screen_to_node_ray` -- necessary since faces aren't guaranteed
    /// flat at Z=0), splits the first one found (see `PbdMesh::
    /// split_face`), and marks that node's index buffer for rebuild (see
    /// `pending_index_rebuild`'s doc). A no-op if nothing was hit.
    fn try_split_face_at(&mut self, screen_x: f32, screen_y: f32) {
        for id in self.nodes_sorted_by_distance(true) {
            let (origin, dir) = self.screen_to_node_ray(id, screen_x, screen_y);
            let Some(mesh) = self.mesh_mut(id) else {
                continue;
            };
            let Some((face_index, hit)) = mesh.face_containing(origin, dir) else {
                continue;
            };
            mesh.split_face(face_index, hit);
            self.pending_index_rebuild.insert(id);
            return;
        }
    }

    /// Rebuilds the GPU index buffer for every node in `pending_index_rebuild`
    /// (queued by `try_split_face_at`/`try_delete_vertex_at`, whose
    /// `split_face`/`remove_vertex` calls change `faces`). Called from
    /// `record()`, but the old buffer is *retired* rather than destroyed
    /// on the spot -- see `DeferredGrowBuffer`'s doc for why nothing in
    /// this file blocks on the GPU from inside `record()` at all anymore.
    fn process_pending_index_rebuilds(&mut self) {
        for id in self.pending_index_rebuild.drain().collect::<Vec<_>>() {
            let Some(mesh) = self.mesh_mut(id) else {
                continue;
            };
            let indices = indices_from_faces(mesh);
            let index_count = indices.len() as u32;

            // Retired, not destroyed immediately -- see `DeferredGrowBuffer`'s
            // doc for why (this function isn't itself a `DeferredGrowBuffer`,
            // but the same "no safe point to wait inside record()" reasoning
            // applies, so it uses the same `retiring_buffers` queue).
            if let Some((old_buffer, _)) = self.index_buffers.remove(&id) {
                self.retiring_buffers.push((self.frame_counter, old_buffer));
            }
            let index_buffer =
                unsafe { create_index_buffer(&self.ash_device, &self.memory_properties, &indices) }
                    .expect("failed to rebuild index buffer after a topology edit");
            self.index_buffers.insert(id, (index_buffer, index_count));
        }
    }

    /// Destroys every `retiring_buffers` entry old enough (see
    /// `RETIRE_DELAY_FRAMES`) that the GPU is overwhelmingly certain to be
    /// done with it. Called once per `record()` call.
    fn destroy_retired_buffers(&mut self) {
        let frame_counter = self.frame_counter;
        let (still_retiring, ready): (Vec<_>, Vec<_>) = std::mem::take(&mut self.retiring_buffers)
            .into_iter()
            .partition(|&(retired_at, _)| frame_counter - retired_at < RETIRE_DELAY_FRAMES);
        self.retiring_buffers = still_retiring;
        for (_, buffer) in ready {
            unsafe {
                destroy_gpu_buffer(&self.ash_device, buffer);
            }
        }
    }

    /// If a modal grab is in progress, right-click **cancels** it (revert,
    /// matching Blender's RMB-cancels-transform convention) instead of its
    /// usual job. Otherwise, edit-mode-only: toggles a permanent pin
    /// (`inv_mass` 0/1) on the particle nearest the click, in the nearest
    /// node that has one closest on screen within `GRAB_RADIUS_PX` (see
    /// `nearest_particle_on_screen`'s doc). A no-op outside edit mode, so
    /// right-click can't accidentally pin anything while just using the
    /// viewport normally.
    pub fn on_mouse_right_press(&mut self, screen_x: f32, screen_y: f32) {
        if self.modal_grab.is_some() {
            self.cancel_modal_grab();
            return;
        }
        if !self.edit_mode {
            return;
        }
        for id in self.nodes_sorted_by_distance(true) {
            let Some(i) = self.nearest_particle_on_screen(id, screen_x, screen_y, GRAB_RADIUS_PX)
            else {
                continue;
            };
            let Some(mesh) = self.mesh_mut(id) else {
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

    /// Starts a middle-mouse-drag pan (translates `camera.target`, unlike
    /// left-click which either grabs a particle or orbits -- middle-click
    /// always acts on the camera, no picking involved).
    pub fn on_mouse_middle_press(&mut self, screen_x: f32, screen_y: f32) {
        self.panning = true;
        self.pan_start_cursor_screen = Vec2::new(screen_x, screen_y);
        self.pan_start_target = self.camera.target;
    }

    pub fn on_mouse_move(&mut self, screen_x: f32, screen_y: f32) {
        if self.panning {
            let current = Vec2::new(screen_x, screen_y);
            let delta = current - self.pan_start_cursor_screen;
            let (_, height) = self.last_viewport_size;
            self.camera
                .pan_from(self.pan_start_target, delta.x, delta.y, height);
            return;
        }
        if self.orbiting {
            let current = Vec2::new(screen_x, screen_y);
            let delta = current - self.orbit_start_cursor_screen;
            let (start_yaw, start_pitch) = self.orbit_start_yaw_pitch;
            self.camera
                .orbit_from(start_yaw, start_pitch, delta.x, delta.y);
            return;
        }
        if self.modal_grab.is_some() {
            // Reference point: the *first* grabbed vertex's grab-time
            // world position -- see `ModalGrabState::world_delta`'s doc
            // for why this is one shared rigid translation, not each
            // vertex independently re-projected.
            let reference_pos = self.modal_grab.as_ref().unwrap().grab_positions[0].2;
            let new_ref = self.screen_to_view_plane_world(screen_x, screen_y, reference_pos);
            self.modal_grab.as_mut().unwrap().world_delta = new_ref - reference_pos;
            return;
        }
        if let Some(box_select) = &mut self.box_select {
            box_select.current_screen = Vec2::new(screen_x, screen_y);
        }
    }

    /// Ends an orbit, if one was in progress. Resolves an in-progress
    /// rubber-band (`box_select`, see its own field doc) into
    /// `selected_vertices` -- projects every node's particles to screen
    /// pixels and keeps whichever fall within the drag rectangle,
    /// replacing the selection (or unioning into it, if `additive`). A
    /// rectangle that never grew past a single point (a plain click on
    /// empty space) naturally keeps/adds nothing, which is exactly
    /// Blender's "click empty space deselects all" behavior for the
    /// non-additive case, with no separate click-vs-drag distinction
    /// needed. Modal-grab confirm/cancel are handled by left-click/
    /// right-click directly, not here -- releasing the mouse has no
    /// effect on a modal grab (it isn't holding any button).
    pub fn on_mouse_release(&mut self) {
        self.orbiting = false;
        self.panning = false;
        let Some(box_select) = self.box_select.take() else {
            return;
        };
        let (width, height) = self.last_viewport_size;
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        let min = box_select.start_screen.min(box_select.current_screen);
        let max = box_select.start_screen.max(box_select.current_screen);
        let view_proj = self.camera.view_projection(width / height);

        if !box_select.additive {
            self.selected_vertices.clear();
        }
        for &id in &self.mesh_nodes {
            let Some(node) = self.scene.node(id) else {
                continue;
            };
            let world_matrix = node.world_matrix;
            let Some(Geometry::PbdMesh(mesh)) = &node.geometry else {
                continue;
            };
            for (i, p) in mesh.particles.iter().enumerate() {
                let world_pos = world_matrix.transform_point3(p.pos);
                let screen_pos = camera::project_to_screen(world_pos, view_proj, width, height);
                if screen_pos.x >= min.x
                    && screen_pos.x <= max.x
                    && screen_pos.y >= min.y
                    && screen_pos.y <= max.y
                {
                    self.selected_vertices.insert((id, i));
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

    /// Dispatches a keyboard action -- `action` is a small semantic code
    /// the C++ side (`ViewportRenderItem::keyPressEvent`) already decoded
    /// from the actual `Qt::Key_*` value, so this layer (like every other
    /// bridge entry point in this file) doesn't need to know anything
    /// about Qt's own key-code scheme. See `KeyAction`'s doc for the
    /// encoding.
    pub fn on_key_press(&mut self, action: u8) {
        match KeyAction::from_u8(action) {
            Some(KeyAction::Grab) => self.start_modal_grab(),
            Some(KeyAction::Delete) => self.delete_selected(),
            Some(KeyAction::Cancel) => self.cancel_modal_grab(),
            Some(KeyAction::Confirm) => self.confirm_modal_grab(),
            None => {}
        }
    }

    /// G: starts a modal grab on every currently-selected vertex (a no-op
    /// if `selected_vertices` is empty, or if a grab is already in
    /// progress -- doesn't restart it). Records each one's world-space
    /// position and `inv_mass` (then pins it, `inv_mass = 0`, the same way
    /// the old click-and-hold grab used to) as the revert target for
    /// `cancel_modal_grab`.
    fn start_modal_grab(&mut self) {
        if self.modal_grab.is_some() || self.selected_vertices.is_empty() {
            return;
        }
        let mut grab_positions = Vec::with_capacity(self.selected_vertices.len());
        for &(id, index) in &self.selected_vertices {
            let Some(node) = self.scene.node(id) else {
                continue;
            };
            let world_matrix = node.world_matrix;
            let Some(Geometry::PbdMesh(mesh)) = &node.geometry else {
                continue;
            };
            let Some(p) = mesh.particles.get(index) else {
                continue;
            };
            let world_pos = world_matrix.transform_point3(p.pos);
            grab_positions.push((id, index, world_pos, p.inv_mass));
        }
        if grab_positions.is_empty() {
            return;
        }
        for &(id, index, _, _) in &grab_positions {
            if let Some(mesh) = self.mesh_mut(id) {
                mesh.particles[index].inv_mass = 0.0;
            }
        }
        self.modal_grab = Some(ModalGrabState {
            grab_positions,
            world_delta: Vec3::ZERO,
        });
    }

    /// Left-click/Enter: commits a modal grab. Positions are already live
    /// (`record()` writes them every frame while `modal_grab` is `Some`),
    /// so this only needs to restore each grabbed particle's pre-grab
    /// `inv_mass` (handing non-pinned ones back to `PbdMesh::step`'s own
    /// anchor-spring integration in Simulate mode) and drop the modal
    /// state.
    fn confirm_modal_grab(&mut self) {
        let Some(grab) = self.modal_grab.take() else {
            return;
        };
        for (id, index, _, inv_mass) in grab.grab_positions {
            if let Some(mesh) = self.mesh_mut(id) {
                mesh.particles[index].inv_mass = inv_mass;
            }
        }
    }

    /// Right-click/Escape: cancels a modal grab, reverting every grabbed
    /// particle to its recorded grab-time world position (converted back
    /// to that particle's own node-local space) and `inv_mass`.
    fn cancel_modal_grab(&mut self) {
        let Some(grab) = self.modal_grab.take() else {
            return;
        };
        let edit_mode = self.edit_mode;
        for (id, index, world_pos, inv_mass) in grab.grab_positions {
            let world_matrix = self
                .scene
                .node(id)
                .map(|n| n.world_matrix)
                .unwrap_or(Mat4::IDENTITY);
            let local_pos = world_matrix.inverse().transform_point3(world_pos);
            if let Some(mesh) = self.mesh_mut(id) {
                let p = &mut mesh.particles[index];
                p.pos = local_pos;
                p.prev_pos = local_pos;
                if edit_mode {
                    p.rest_pos = local_pos;
                }
                p.inv_mass = inv_mass;
            }
        }
    }

    /// X: deletes every selected vertex. Groups `selected_vertices` by
    /// node and removes each node's indices in **descending** order --
    /// provably safe without re-validating indices between removals (each
    /// removed index is the current max of that node's remaining set, so
    /// the particle `PbdMesh::remove_vertex`'s `swap_remove` moves into its
    /// slot is never itself still-selected -- see that method's own "don't
    /// hold an index across a call" warning). Marks every affected node
    /// for an index-buffer rebuild and clears the selection.
    fn delete_selected(&mut self) {
        let mut by_node: HashMap<NodeId, Vec<usize>> = HashMap::new();
        for &(id, index) in &self.selected_vertices {
            by_node.entry(id).or_default().push(index);
        }
        for (id, mut indices) in by_node {
            indices.sort_unstable_by(|a, b| b.cmp(a));
            let Some(mesh) = self.mesh_mut(id) else {
                continue;
            };
            for index in indices {
                mesh.remove_vertex(index);
            }
            self.pending_index_rebuild.insert(id);
        }
        self.selected_vertices.clear();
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

    /// Returns the selected node's physics parameters `(damping, anchor_strength, solver_iterations)`.
    pub fn selected_node_physics(&self) -> Option<(f32, f32, u32)> {
        let id = self.selected_node?;
        let node = self.scene.node(id)?;
        if let Some(Geometry::PbdMesh(ref mesh)) = node.geometry {
            Some((
                mesh.damping,
                mesh.anchor_strength,
                mesh.solver_iterations as u32,
            ))
        } else {
            None
        }
    }

    /// Sets the selected node's physics parameters.
    pub fn set_selected_node_physics(
        &mut self,
        damping: f32,
        anchor_strength: f32,
        iterations: u32,
    ) {
        let Some(id) = self.selected_node else { return };
        let Some(node) = self.scene.node_mut(id) else {
            return;
        };
        if let Some(Geometry::PbdMesh(ref mut mesh)) = node.geometry {
            mesh.damping = damping.clamp(0.0, 1.0);
            mesh.anchor_strength = anchor_strength.max(0.0);
            mesh.solver_iterations = (iterations as usize).clamp(1, 32);
        }
    }

    /// Plucks the selected node's mesh particles to trigger physics wobble.
    pub fn pluck_selected_node(&mut self) {
        let Some(id) = self.selected_node else { return };
        let Some(node) = self.scene.node_mut(id) else {
            return;
        };
        if let Some(Geometry::PbdMesh(ref mut mesh)) = node.geometry {
            mesh.pluck(Vec3::ZERO, PLUCK_RADIUS, PLUCK_OFFSET);
        }
    }

    /// Removes the selected node and selects an adjacent node if available.
    /// Returns true if a node was removed.
    pub fn remove_selected_node(&mut self) -> bool {
        let Some(id) = self.selected_node else {
            return false;
        };
        let Some(pos) = self.mesh_nodes.iter().position(|&n| n == id) else {
            return false;
        };

        self.mesh_nodes.remove(pos);
        if let Some((old_buffer, _)) = self.index_buffers.remove(&id) {
            self.retiring_buffers.push((self.frame_counter, old_buffer));
        }
        self.scene.remove_node(id);

        self.selected_vertices.retain(|&(node_id, _)| node_id != id);

        if self.mesh_nodes.is_empty() {
            self.selected_node = None;
        } else {
            let next_idx = pos.min(self.mesh_nodes.len() - 1);
            self.selected_node = Some(self.mesh_nodes[next_idx]);
        }

        true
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

    fn ensure_grid_pipeline(
        &mut self,
        render_pass: vk::RenderPass,
        sample_count: vk::SampleCountFlags,
    ) -> Result<vk::Pipeline> {
        if let Some((cached_pass, cached_samples, pipeline)) = self.cached_grid_pipeline {
            if cached_pass == render_pass && cached_samples == sample_count {
                return Ok(pipeline);
            }
            unsafe { self.ash_device.destroy_pipeline(pipeline, None) };
            self.cached_grid_pipeline = None;
        }

        let entry_vs = c"vs_main";
        let entry_fs = c"fs_main";
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(self.grid_vs_module)
                .name(entry_vs),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(self.grid_fs_module)
                .name(entry_fs),
        ];

        let binding = vk::VertexInputBindingDescription::default()
            .binding(0)
            .stride(std::mem::size_of::<GridVertex>() as u32)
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
                .format(vk::Format::R8G8B8A8_UNORM)
                .offset(8),
        ];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(std::slice::from_ref(&binding))
            .vertex_attribute_descriptions(&attributes);

        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::LINE_LIST);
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

        self.cached_grid_pipeline = Some((render_pass, sample_count, pipeline));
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
    /// artifact-free (e.g. for a recorded/exported render). This function
    /// never calls `wait_render_idle`/blocks on the GPU at all, in fact --
    /// it can't safely: it always runs *inside* an already-active render
    /// pass per the paragraph above, and blocking here is illegal (see
    /// `DeferredGrowBuffer`'s doc for how buffer growth is handled instead).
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
        self.frame_counter += 1;

        // Rebuilds any node's index buffer whose `faces` changed since
        // last frame (`split_face`/`remove_vertex`), and frees any buffer
        // that's been retired long enough to destroy safely -- see
        // `DeferredGrowBuffer`'s doc for why nothing here ever blocks.
        self.process_pending_index_rebuilds();
        self.destroy_retired_buffers();

        // Recomputes world_matrix for every node whose own or an ancestor's
        // Transform changed since last frame -- see Scene::update's
        // dirty-tracking. A no-op once nothing's moved.
        self.scene.update();
        let view_proj = self
            .camera
            .view_projection(viewport_width / viewport_height);

        let edit_mode = self.edit_mode;
        let selected_vertices = self.selected_vertices.clone();
        // Grouped by node once, up front, rather than scanning the whole
        // selection inside every node's loop iteration below -- `delta` is
        // one shared rigid translation for the entire grab (see
        // `ModalGrabState::world_delta`'s doc), so it's the same for every
        // node's entries.
        let modal_grab_delta = self.modal_grab.as_ref().map(|g| g.world_delta);
        let mut modal_grab_by_node: HashMap<NodeId, Vec<(usize, Vec3)>> = HashMap::new();
        if let Some(grab) = &self.modal_grab {
            for &(id, index, world_pos, _) in &grab.grab_positions {
                modal_grab_by_node
                    .entry(id)
                    .or_default()
                    .push((index, world_pos));
            }
        }
        // Farthest-first so nearer nodes draw on top (painter's algorithm --
        // there's no depth buffer; see `nodes_sorted_by_distance`'s doc).
        let node_ids = self.nodes_sorted_by_distance(false);

        // Step every node's physics and re-upload its vertex data,
        // regardless of selection -- unselected meshes keep animating.
        // Any node with an entry in `modal_grab_by_node` has those
        // particles' preview positions updated to follow the grab.
        let mut gizmo_instances: Vec<GizmoInstance> = Vec::new();
        // Edit-mode wireframe overlay (face edges), merged into the same
        // LINE_LIST draw as the static reference grid -- see where
        // `grid_vertices_data` is built, below this loop.
        let mut wireframe_vertices: Vec<GridVertex> = Vec::new();
        for id in node_ids.iter().copied() {
            let world_matrix = self
                .scene
                .node(id)
                .map(|n| n.world_matrix)
                .unwrap_or(Mat4::IDENTITY);
            let Some(mesh) = self.mesh_mut(id) else {
                continue;
            };
            if let (Some(delta), Some(entries)) = (modal_grab_delta, modal_grab_by_node.get(&id)) {
                let inverse = world_matrix.inverse();
                for &(i, world_pos_at_grab) in entries {
                    let new_local_pos = inverse.transform_point3(world_pos_at_grab + delta);
                    let p = &mut mesh.particles[i];
                    p.prev_pos = p.pos;
                    p.pos = new_local_pos;
                    // Edit mode moves the *rest* position too, so the edit
                    // sticks once confirmed instead of the (paused, but
                    // still authoritative once resumed) anchor spring
                    // pulling it back to where it used to be.
                    if edit_mode {
                        p.rest_pos = new_local_pos;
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
            if edit_mode {
                // Reuses `vertices`' already-projected screen positions
                // rather than re-projecting each particle -- see
                // `VERTEX_DOT_RADIUS_PX`'s doc for why this exists.
                // Selected particles get a distinct color/radius (see
                // `SELECTED_VERTEX_DOT_COLOR`'s doc) so the selection is
                // actually visible, not just tracked internally.
                for (i, vertex) in vertices.iter().enumerate() {
                    let selected = selected_vertices.contains(&(id, i));
                    gizmo_instances.push(GizmoInstance {
                        center: vertex.pos,
                        radius: if selected {
                            SELECTED_VERTEX_DOT_RADIUS_PX
                        } else {
                            VERTEX_DOT_RADIUS_PX
                        },
                        color_rgba: pack_rgba(if selected {
                            SELECTED_VERTEX_DOT_COLOR
                        } else {
                            VERTEX_DOT_COLOR
                        }),
                    });
                }
                // Wireframe: each face's 3 edges, deduped (interior edges
                // are shared by 2 faces) so a shared edge isn't drawn --
                // and alpha-blended -- twice.
                let mut drawn_edges: HashSet<(usize, usize)> = HashSet::new();
                let wireframe_color = pack_rgba(WIREFRAME_COLOR);
                for &[a, b, c] in &mesh.faces {
                    for &(x, y) in &[(a, b), (b, c), (c, a)] {
                        let edge = (x.min(y), x.max(y));
                        if !drawn_edges.insert(edge) {
                            continue;
                        }
                        wireframe_vertices.push(GridVertex {
                            pos: vertices[x].pos,
                            color_rgba: wireframe_color,
                        });
                        wireframe_vertices.push(GridVertex {
                            pos: vertices[y].pos,
                            color_rgba: wireframe_color,
                        });
                    }
                }
            }
            if let Some(entries) = modal_grab_by_node.get(&id) {
                for &(i, _) in entries {
                    let p = mesh.particles[i].pos;
                    let world_pos = world_matrix.transform_point3(p);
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
                    self.frame_counter,
                    &mut self.retiring_buffers,
                )?;
            }
        }

        unsafe {
            self.gizmo_instances.update(
                &self.ash_device,
                &self.memory_properties,
                &gizmo_instances,
                self.frame_counter,
                &mut self.retiring_buffers,
            )?;
        }
        self.gizmo_instance_count = gizmo_instances.len() as u32;

        // Grid is static in world space; only its screen-space projection
        // changes as the camera moves, so it's rebuilt fresh every frame
        // like the mesh/gizmo vertices are (see `build_grid_lines`'s doc).
        let grid_aspect = viewport_width / viewport_height;
        let mut grid_vertices_data: Vec<GridVertex> = self
            .grid_lines
            .iter()
            .filter_map(|&(a, b, color)| {
                // Near-plane-clipped: unlike mesh particles (which stay
                // close to their owning node), this grid is a large static
                // shape that regularly has one or both endpoints behind the
                // eye as the camera orbits/dollies -- see
                // `Camera::project_segment_to_screen`'s doc for why that
                // needs real clipping rather than a raw `project_to_screen`
                // per endpoint.
                let (pa, pb) = self.camera.project_segment_to_screen(
                    a,
                    b,
                    grid_aspect,
                    viewport_width,
                    viewport_height,
                )?;
                let packed = pack_rgba(color);
                Some([
                    GridVertex {
                        pos: [pa.x, pa.y],
                        color_rgba: packed,
                    },
                    GridVertex {
                        pos: [pb.x, pb.y],
                        color_rgba: packed,
                    },
                ])
            })
            .flatten()
            .collect();
        grid_vertices_data.extend(wireframe_vertices);
        unsafe {
            self.grid_vertices.update(
                &self.ash_device,
                &self.memory_properties,
                &grid_vertices_data,
                self.frame_counter,
                &mut self.retiring_buffers,
            )?;
        }
        self.grid_vertex_count = grid_vertices_data.len() as u32;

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

            // Drawn first (before the mesh/gizmo passes), so meshes draw on
            // top of it -- painter's algorithm, no depth buffer (see
            // `nodes_sorted_by_distance`'s doc for the same limitation
            // elsewhere in this renderer).
            if self.grid_vertex_count > 0 {
                if let Some(grid_buffer) = self.grid_vertices.buffer().map(|b| b.buffer) {
                    let grid_pipeline =
                        self.ensure_grid_pipeline(render_pass, sample_count_flags(sample_count))?;
                    self.ash_device.cmd_bind_pipeline(
                        cmd,
                        vk::PipelineBindPoint::GRAPHICS,
                        grid_pipeline,
                    );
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
                        .cmd_bind_vertex_buffers(cmd, 0, &[grid_buffer], &[0]);
                    self.ash_device
                        .cmd_draw(cmd, self.grid_vertex_count, 1, 0, 0);
                }
            }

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
            for id in node_ids.iter().copied() {
                let (Some(vertex_buf), Some(&(ref index_buf, index_count))) = (
                    self.vertex_buffers.get(&id).and_then(|b| b.buffer()),
                    self.index_buffers.get(&id),
                ) else {
                    continue;
                };
                self.ash_device.cmd_bind_index_buffer(
                    cmd,
                    index_buf.buffer,
                    0,
                    vk::IndexType::UINT16,
                );
                self.ash_device
                    .cmd_bind_vertex_buffers(cmd, 0, &[vertex_buf.buffer], &[0]);
                self.ash_device
                    .cmd_draw_indexed(cmd, index_count, 1, 0, 0, 0);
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
            // Every buffer/pipeline below may still be referenced by a
            // command buffer the GPU hasn't finished executing yet (there's
            // no per-resource fence tracking in this renderer) -- without
            // this, destroying them at shutdown is a use-after-free from
            // the GPU's perspective (`vkDestroyBuffer(): can't be called on
            // VkBuffer ... currently in use`), intermittent since it's a
            // race against however far the GPU happened to get. Best-effort
            // (`.ok()`): shutdown shouldn't panic over a wait failure.
            let _ = self.ash_device.device_wait_idle();

            if let Some((_, _, pipeline)) = self.cached_pipeline.take() {
                self.ash_device.destroy_pipeline(pipeline, None);
            }
            if let Some((_, _, pipeline)) = self.cached_gizmo_pipeline.take() {
                self.ash_device.destroy_pipeline(pipeline, None);
            }
            if let Some((_, _, pipeline)) = self.cached_grid_pipeline.take() {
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
            self.ash_device
                .destroy_shader_module(self.grid_vs_module, None);
            self.ash_device
                .destroy_shader_module(self.grid_fs_module, None);
            for buf in self.vertex_buffers.values_mut() {
                buf.destroy(&self.ash_device);
            }
            self.gizmo_instances.destroy(&self.ash_device);
            self.grid_vertices.destroy(&self.ash_device);
            for (index_buffer, _) in self.index_buffers.values() {
                destroy_gpu_buffer(
                    &self.ash_device,
                    GpuBuffer {
                        buffer: index_buffer.buffer,
                        memory: index_buffer.memory,
                    },
                );
            }
            // Any buffer still waiting out `RETIRE_DELAY_FRAMES` -- safe to
            // destroy now regardless of that delay, since `device_wait_idle`
            // above already guarantees the GPU is done with everything.
            for (_, buffer) in self.retiring_buffers.drain(..) {
                destroy_gpu_buffer(&self.ash_device, buffer);
            }
        }
    }
}

impl MeshRenderer {
    pub fn node_labels(&self) -> Vec<String> {
        (0..self.mesh_nodes.len())
            .map(|i| format!("Mesh Node {}", i + 1))
            .collect()
    }

    /// Renders to an offscreen wgpu texture using `origiri_viewport::vulkan::OffscreenPass`.
    ///
    /// # Safety
    /// `device`, `queue`, and `texture` must be backed by Vulkan.
    pub unsafe fn render_to_texture(
        &mut self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> Result<()> {
        if width == 0 || height == 0 {
            return Ok(());
        }

        let mut pass = unsafe {
            origiri_viewport::vulkan::OffscreenPass::new(self.ctx.clone(), [0.08, 0.08, 0.11, 1.0])?
        };

        let mvp = Mat4::IDENTITY.to_cols_array();
        unsafe {
            pass.render(texture, width, height, |cmd, render_pass| {
                self.record(
                    cmd,
                    render_pass,
                    width as f32,
                    height as f32,
                    1,
                    &mvp,
                    (0, 0, width, height),
                )
            })
        }
    }
}
