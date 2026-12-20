//! `orie-render-wgpu`: draws an orie [`DrawList`] with wgpu.
//!
//! Resources live as long as what they serve, so a frame only writes vertex
//! positions and per-draw uniforms:
//!
//! - [`Renderer`]: pipelines (one per blend mode), layouts and the sampler,
//!   created once per device and target format, shared by every character.
//! - [`FileGpu`]: one file's textures (with mips), UVs and indices, uploaded once.
//! - [`CharacterGpu`]: one instance's deformed positions, rewritten each frame.
//!
//! Compositing is premultiplied in sRGB-encoded space: textures are created as
//! `Rgba8Unorm` (no sRGB decode), matching Slint, Skia and `orie-render-cpu`.
//! Mip levels are picked nearest, as the CPU renderer does.
//!
//! Clip masks are soft: before a clipped sprite, its masks' texture alpha is
//! drawn (max-blended) into a target-sized `R8Unorm` mask, and the sprite's
//! fragments are multiplied by it (or by one minus it when inverted). The
//! mask is redrawn only when the mask set changes from one item to the next.

use glam::{Affine2, Vec2};
use orie_runtime::orie_format::BlendMode;
use orie_runtime::{DrawList, File};
use wgpu::util::DeviceExt;

const SHADER: &str = r#"
struct Draw {
    m0: vec4<f32>,
    m1: vec4<f32>,
    opacity: vec4<f32>,
};
@group(0) @binding(0) var<uniform> draw: Draw;
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@location(0) p: vec2<f32>, @location(1) uv: vec2<f32>) -> VertexOut {
    let x = draw.m0.x * p.x + draw.m0.y * p.y + draw.m0.z;
    let y = draw.m1.x * p.x + draw.m1.y * p.y + draw.m1.z;
    return VertexOut(vec4<f32>(x, y, 0.0, 1.0), uv);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    return textureSample(tex, samp, in.uv) * draw.opacity.x;
}

@group(2) @binding(0) var mask: texture_2d<f32>;

// A clipped sprite: opacity.y is 1 when the clip is inverted.
@fragment
fn fs_masked(in: VertexOut) -> @location(0) vec4<f32> {
    let m = textureLoad(mask, vec2<i32>(in.position.xy), 0).r;
    let coverage = select(m, 1.0 - m, draw.opacity.y > 0.5);
    return textureSample(tex, samp, in.uv) * (draw.opacity.x * coverage);
}

// A mask sprite: its alpha into the mask's red channel.
@fragment
fn fs_mask(in: VertexOut) -> @location(0) vec4<f32> {
    let a = textureSample(tex, samp, in.uv).a;
    return vec4<f32>(a, 0.0, 0.0, a);
}
"#;

const MASK_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;

/// Per-draw uniforms: the character-to-clip-space transform rows and opacity.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct DrawUniform {
    m0: [f32; 4],
    m1: [f32; 4],
    opacity: [f32; 4],
}

/// Pipelines and layouts for one device and target format.
pub struct Renderer {
    format: wgpu::TextureFormat,
    pipelines: [wgpu::RenderPipeline; 4],
    masked_pipelines: [wgpu::RenderPipeline; 4],
    mask_pipeline: wgpu::RenderPipeline,
    mask_layout: wgpu::BindGroupLayout,
    draw_layout: wgpu::BindGroupLayout,
    texture_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    uniform_stride: u64,
}

impl Renderer {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("orie sprite shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let draw_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("orie draw uniforms"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(size_of::<DrawUniform>() as u64),
                },
                count: None,
            }],
        });
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("orie sprite texture"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let mask_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("orie clip mask"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("orie sprite pipeline layout"),
            bind_group_layouts: &[Some(&draw_layout), Some(&texture_layout)],
            immediate_size: 0,
        });
        let masked_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("orie masked sprite pipeline layout"),
            bind_group_layouts: &[
                Some(&draw_layout),
                Some(&texture_layout),
                Some(&mask_layout),
            ],
            immediate_size: 0,
        });
        let vec2_buffer = |location| wgpu::VertexBufferLayout {
            array_stride: 8,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: match location {
                0 => &[wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x2,
                    offset: 0,
                    shader_location: 0,
                }],
                _ => &[wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x2,
                    offset: 0,
                    shader_location: 1,
                }],
            },
        };
        let pipeline = |layout: &wgpu::PipelineLayout,
                        entry: &str,
                        format: wgpu::TextureFormat,
                        blend: wgpu::BlendState,
                        label: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[Some(vec2_buffer(0)), Some(vec2_buffer(1))],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let component = |src, dst| wgpu::BlendComponent {
            src_factor: src,
            dst_factor: dst,
            operation: wgpu::BlendOperation::Add,
        };
        let same = |c: wgpu::BlendComponent| wgpu::BlendState { color: c, alpha: c };
        use wgpu::BlendFactor as F;
        let blends = [
            same(component(F::One, F::OneMinusSrcAlpha)),
            same(component(F::One, F::One)),
            same(component(F::Dst, F::OneMinusSrcAlpha)),
            same(component(F::One, F::OneMinusSrc)),
        ];
        let pipelines = blends.map(|b| pipeline(&layout, "fs_main", format, b, "orie sprite"));
        let masked_pipelines = blends.map(|b| {
            pipeline(
                &masked_layout,
                "fs_masked",
                format,
                b,
                "orie clipped sprite",
            )
        });
        let max = wgpu::BlendComponent {
            src_factor: F::One,
            dst_factor: F::One,
            operation: wgpu::BlendOperation::Max,
        };
        let mask_pipeline = pipeline(&layout, "fs_mask", MASK_FORMAT, same(max), "orie clip mask");
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("orie sprite sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let alignment = u64::from(device.limits().min_uniform_buffer_offset_alignment);
        Self {
            format,
            pipelines,
            masked_pipelines,
            mask_pipeline,
            mask_layout,
            draw_layout,
            texture_layout,
            sampler,
            uniform_stride: (size_of::<DrawUniform>() as u64).next_multiple_of(alignment),
        }
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    fn pipeline(&self, blend: BlendMode, masked: bool) -> &wgpu::RenderPipeline {
        let index = match blend {
            BlendMode::Normal => 0,
            BlendMode::Add => 1,
            BlendMode::Multiply => 2,
            BlendMode::Screen => 3,
        };
        if masked {
            &self.masked_pipelines[index]
        } else {
            &self.pipelines[index]
        }
    }
}

/// Where a sprite's vertices and indices sit in the file's shared buffers.
struct SpriteRange {
    base_vertex: i32,
    first_index: u32,
    index_count: u32,
}

/// One file's textures and static mesh data on the GPU.
pub struct FileGpu {
    textures: Vec<wgpu::BindGroup>,
    uvs: wgpu::Buffer,
    indices: wgpu::Buffer,
    ranges: Vec<SpriteRange>,
    vertex_count: usize,
}

impl FileGpu {
    pub fn new(
        renderer: &Renderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        file: &File,
    ) -> Self {
        let textures = file
            .textures()
            .iter()
            .map(|image| {
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("orie sprite texture"),
                    size: wgpu::Extent3d {
                        width: image.width,
                        height: image.height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: image.levels.len() as u32,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                for (level, pixels) in image.levels.iter().enumerate() {
                    let (w, h) = image.level_size(level);
                    queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &texture,
                            mip_level: level as u32,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        pixels,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(w * 4),
                            rows_per_image: Some(h),
                        },
                        wgpu::Extent3d {
                            width: w,
                            height: h,
                            depth_or_array_layers: 1,
                        },
                    );
                }
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("orie sprite texture"),
                    layout: &renderer.texture_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&renderer.sampler),
                        },
                    ],
                })
            })
            .collect();

        let mut uvs: Vec<Vec2> = Vec::new();
        let mut indices: Vec<u32> = Vec::new();
        let mut ranges = Vec::new();
        for sprite in file.sprites() {
            ranges.push(SpriteRange {
                base_vertex: uvs.len() as i32,
                first_index: indices.len() as u32,
                index_count: sprite.indices.len() as u32,
            });
            uvs.extend(&sprite.uvs);
            indices.extend(&sprite.indices);
        }
        let vertex_count = uvs.len();
        Self {
            textures,
            uvs: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("orie sprite uvs"),
                contents: bytemuck::cast_slice(&uvs),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("orie sprite indices"),
                contents: bytemuck::cast_slice(&indices),
                usage: wgpu::BufferUsages::INDEX,
            }),
            ranges,
            vertex_count,
        }
    }
}

/// One character instance's per-frame buffers.
pub struct CharacterGpu {
    positions: wgpu::Buffer,
    uniforms: wgpu::Buffer,
    uniform_capacity: usize,
    uniform_group: wgpu::BindGroup,
    staging_positions: Vec<Vec2>,
    staging_uniforms: Vec<u8>,
    /// The clip mask target and its bind group, sized to the last target.
    mask: Option<(wgpu::TextureView, wgpu::BindGroup, (u32, u32))>,
}

/// One step of a frame: draw an item, or redraw the clip mask from these sprites.
enum Step<'a> {
    Mask(&'a [usize]),
    Draw { item: usize, clip: Option<bool> },
}

impl CharacterGpu {
    pub fn new(renderer: &Renderer, device: &wgpu::Device, file: &FileGpu) -> Self {
        let positions = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("orie sprite positions"),
            size: (file.vertex_count.max(1) * size_of::<Vec2>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let uniform_capacity = file.ranges.len().max(1);
        let (uniforms, uniform_group) = Self::uniform_buffer(renderer, device, uniform_capacity);
        Self {
            positions,
            uniforms,
            uniform_capacity,
            uniform_group,
            staging_positions: vec![Vec2::ZERO; file.vertex_count],
            staging_uniforms: Vec::new(),
            mask: None,
        }
    }

    fn uniform_buffer(
        renderer: &Renderer,
        device: &wgpu::Device,
        count: usize,
    ) -> (wgpu::Buffer, wgpu::BindGroup) {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("orie draw uniforms"),
            size: renderer.uniform_stride * count as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("orie draw uniforms"),
            layout: &renderer.draw_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(size_of::<DrawUniform>() as u64),
                }),
            }],
        });
        (buffer, group)
    }

    /// Records drawing `list` into `view` (a `target_size` texture of the
    /// renderer's format), mapping character pixels to target pixels by
    /// `transform`. Clears the target to transparent first when `clear`.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        renderer: &Renderer,
        file: &FileGpu,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        target_size: (u32, u32),
        transform: Affine2,
        list: &DrawList<'_>,
        clear: bool,
    ) {
        // The frame's steps: each item, with a mask redraw before a clipped
        // item whose mask set differs from the last one drawn.
        let mut steps = Vec::new();
        let mut current_mask: Option<&[usize]> = None;
        for (index, item) in list.items.iter().enumerate() {
            let clip = list.file.sprites()[item.sprite].clip.as_ref();
            if let Some(clip) = clip
                && current_mask != Some(clip.masks.as_slice())
            {
                steps.push(Step::Mask(&clip.masks));
                current_mask = Some(&clip.masks);
            }
            steps.push(Step::Draw {
                item: index,
                clip: clip.map(|c| c.invert),
            });
        }
        let draws: usize = steps
            .iter()
            .map(|s| match s {
                Step::Mask(masks) => masks.len(),
                Step::Draw { .. } => 1,
            })
            .sum();
        if draws > self.uniform_capacity {
            self.uniform_capacity = draws;
            (self.uniforms, self.uniform_group) =
                Self::uniform_buffer(renderer, device, self.uniform_capacity);
        }
        if current_mask.is_some() && self.mask.as_ref().is_none_or(|m| m.2 != target_size) {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("orie clip mask"),
                size: wgpu::Extent3d {
                    width: target_size.0.max(1),
                    height: target_size.1.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: MASK_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("orie clip mask"),
                layout: &renderer.mask_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                }],
            });
            self.mask = Some((view, group, target_size));
        }

        // Pixels to clip space: x right, y up.
        let (w, h) = (target_size.0.max(1) as f32, target_size.1.max(1) as f32);
        let to_clip = Affine2::from_cols_array(&[2.0 / w, 0.0, 0.0, -2.0 / h, -1.0, 1.0]);
        let m = to_clip * transform;
        let (cx, cy, t) = (m.matrix2.x_axis, m.matrix2.y_axis, m.translation);

        // Every sprite's positions (masks need theirs even if drawn elsewhere).
        for (sprite, range) in file.ranges.iter().enumerate() {
            let positions = list.positions(sprite);
            let start = range.base_vertex as usize;
            self.staging_positions[start..start + positions.len()].copy_from_slice(positions);
        }
        self.staging_uniforms.clear();
        let mut push_uniform = |opacity: f32, invert: bool| {
            let uniform = DrawUniform {
                m0: [cx.x, cy.x, t.x, 0.0],
                m1: [cx.y, cy.y, t.y, 0.0],
                opacity: [opacity, f32::from(u8::from(invert)), 0.0, 0.0],
            };
            self.staging_uniforms
                .extend_from_slice(bytemuck::bytes_of(&uniform));
            self.staging_uniforms.resize(
                self.staging_uniforms
                    .len()
                    .next_multiple_of(renderer.uniform_stride as usize),
                0,
            );
        };
        for step in &steps {
            match step {
                Step::Mask(masks) => masks.iter().for_each(|_| push_uniform(1.0, false)),
                Step::Draw { item, clip } => {
                    push_uniform(list.items[*item].opacity, clip.unwrap_or(false))
                }
            }
        }
        queue.write_buffer(
            &self.positions,
            0,
            bytemuck::cast_slice(&self.staging_positions),
        );
        if !self.staging_uniforms.is_empty() {
            queue.write_buffer(&self.uniforms, 0, &self.staging_uniforms);
        }

        let buffers = (&self.positions, &file.uvs, &file.indices);
        let draw = |pass: &mut wgpu::RenderPass<'_>, sprite: usize, uniform: usize| {
            let range = &file.ranges[sprite];
            pass.set_bind_group(
                0,
                &self.uniform_group,
                &[(uniform as u64 * renderer.uniform_stride) as u32],
            );
            pass.set_bind_group(1, &file.textures[list.file.sprites()[sprite].texture], &[]);
            pass.draw_indexed(
                range.first_index..range.first_index + range.index_count,
                range.base_vertex,
                0..1,
            );
        };

        let mut uniform = 0;
        let first_load = if clear {
            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
        } else {
            wgpu::LoadOp::Load
        };
        let mut pass = Some(begin_pass(encoder, view, first_load, buffers));
        for step in &steps {
            match step {
                Step::Mask(masks) => {
                    drop(pass.take());
                    let mask_view = &self.mask.as_ref().expect("created above").0;
                    let mut mask_pass = begin_pass(
                        encoder,
                        mask_view,
                        wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        buffers,
                    );
                    mask_pass.set_pipeline(&renderer.mask_pipeline);
                    for &sprite in masks.iter() {
                        draw(&mut mask_pass, sprite, uniform);
                        uniform += 1;
                    }
                    drop(mask_pass);
                    pass = Some(begin_pass(encoder, view, wgpu::LoadOp::Load, buffers));
                }
                Step::Draw { item, clip } => {
                    let pass = pass.as_mut().expect("a pass is open between masks");
                    let sprite = list.items[*item].sprite;
                    pass.set_pipeline(
                        renderer.pipeline(list.file.sprites()[sprite].blend_mode, clip.is_some()),
                    );
                    if clip.is_some() {
                        pass.set_bind_group(2, &self.mask.as_ref().expect("created above").1, &[]);
                    }
                    draw(pass, sprite, uniform);
                    uniform += 1;
                }
            }
        }
    }
}

/// A render pass into `target` with the sprite vertex and index buffers bound.
/// It does not borrow the encoder (`forget_lifetime`), so a frame can end it
/// and begin the next; each must be dropped before the next begins.
fn begin_pass(
    encoder: &mut wgpu::CommandEncoder,
    target: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    (positions, uvs, indices): (&wgpu::Buffer, &wgpu::Buffer, &wgpu::Buffer),
) -> wgpu::RenderPass<'static> {
    let mut pass = encoder
        .begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("orie character"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        })
        .forget_lifetime();
    pass.set_vertex_buffer(0, positions.slice(..));
    pass.set_vertex_buffer(1, uvs.slice(..));
    pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
    pass
}
