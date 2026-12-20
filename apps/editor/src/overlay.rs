//! Lightweight wgpu 2D overlay renderer for the editor viewport.
//!
//! Draws filled quads (canvas backdrop, node handles) and line segments
//! (canvas frame, origin crosshair, bones, selected sprite wireframe/bounds)
//! directly into the same `Rgba8Unorm` target texture that `orie-render-wgpu`
//! renders into.

use bytemuck::{Pod, Zeroable};
use glam::{Affine2, Vec2};

use crate::session::{EditOverlayData, EditTool};

const SHADER: &str = r#"
struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_main(@location(0) pos: vec2<f32>, @location(1) color: vec4<f32>) -> VertexOut {
    return VertexOut(vec4<f32>(pos, 0.0, 1.0), color);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    return in.color;
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    pos: [f32; 2],
    color: [f32; 4],
}

fn premul(r: f32, g: f32, b: f32, a: f32) -> [f32; 4] {
    [r * a, g * a, b * a, a]
}

fn to_clip(screen: Vec2, size: Vec2) -> [f32; 2] {
    [
        (screen.x / size.x) * 2.0 - 1.0,
        1.0 - (screen.y / size.y) * 2.0,
    ]
}

struct DynamicBuffer {
    buffer: Option<wgpu::Buffer>,
    capacity: usize,
}

impl DynamicBuffer {
    fn new() -> Self {
        Self {
            buffer: None,
            capacity: 0,
        }
    }

    fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, vertices: &[Vertex]) {
        if vertices.is_empty() {
            return;
        }
        let bytes = bytemuck::cast_slice(vertices);
        if bytes.len() > self.capacity {
            let cap = bytes.len().next_power_of_two().max(4096);
            self.buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("orie editor overlay buffer"),
                size: cap as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.capacity = cap;
        }
        if let Some(buffer) = &self.buffer {
            queue.write_buffer(buffer, 0, bytes);
        }
    }
}

pub struct OverlayRenderer {
    tri_pipeline: wgpu::RenderPipeline,
    line_pipeline: wgpu::RenderPipeline,
    backdrop_buf: DynamicBuffer,
    tri_buf: DynamicBuffer,
    line_buf: DynamicBuffer,
    backdrop_verts: Vec<Vertex>,
    tri_verts: Vec<Vertex>,
    line_verts: Vec<Vertex>,
}

impl OverlayRenderer {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("orie editor overlay shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("orie editor overlay layout"),
            bind_group_layouts: &[],
            immediate_size: 0,
        });
        let make = |topology: wgpu::PrimitiveTopology, label: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: size_of::<Vertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x4],
                    })],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            tri_pipeline: make(wgpu::PrimitiveTopology::TriangleList, "orie overlay tris"),
            line_pipeline: make(wgpu::PrimitiveTopology::LineList, "orie overlay lines"),
            backdrop_buf: DynamicBuffer::new(),
            tri_buf: DynamicBuffer::new(),
            line_buf: DynamicBuffer::new(),
            backdrop_verts: Vec::new(),
            tri_verts: Vec::new(),
            line_verts: Vec::new(),
        }
    }

    /// Clears the target to the viewport background and draws the character
    /// canvas backdrop rect `(0, 0)..canvas` behind the character.
    #[allow(clippy::too_many_arguments)]
    pub fn render_backdrop(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        viewport: (u32, u32),
        transform: Affine2,
        canvas: Vec2,
    ) {
        let vp = Vec2::new(viewport.0.max(1) as f32, viewport.1.max(1) as f32);
        self.backdrop_verts.clear();
        let p0 = transform.transform_point2(Vec2::ZERO);
        let p1 = transform.transform_point2(canvas);
        push_rect(
            &mut self.backdrop_verts,
            p0,
            p1,
            vp,
            premul(0.115, 0.12, 0.155, 1.0),
        );
        self.backdrop_buf.upload(device, queue, &self.backdrop_verts);

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("orie editor backdrop"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.075,
                        g: 0.078,
                        b: 0.105,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if let Some(buf) = &self.backdrop_buf.buffer
            && !self.backdrop_verts.is_empty()
        {
            pass.set_pipeline(&self.tri_pipeline);
            pass.set_vertex_buffer(0, buf.slice(..));
            pass.draw(0..self.backdrop_verts.len() as u32, 0..1);
        }
    }

    /// Draws editor overlays on top of the rendered character.
    #[allow(clippy::too_many_arguments)]
    pub fn render_overlay(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        viewport: (u32, u32),
        transform: Affine2,
        data: &EditOverlayData,
        show_edit_guides: bool,
        tool: EditTool,
        active_vertex: Option<usize>,
        brush_cursor_screen: Option<(Vec2, f32)>,
    ) {
        let vp = Vec2::new(viewport.0.max(1) as f32, viewport.1.max(1) as f32);
        self.tri_verts.clear();
        self.line_verts.clear();

        // Canvas border.
        let c0 = transform.transform_point2(Vec2::ZERO);
        let c1 = transform.transform_point2(data.canvas);
        let border_color = if show_edit_guides {
            premul(0.36, 0.42, 0.54, 0.85)
        } else {
            premul(0.30, 0.34, 0.44, 0.4)
        };
        push_rect_outline(&mut self.line_verts, c0, c1, vp, border_color);

        if show_edit_guides {
            // Character origin crosshair.
            let origin_screen = transform.transform_point2(data.canvas * data.origin);
            let origin_color = premul(0.92, 0.68, 0.28, 0.9);
            push_line(
                &mut self.line_verts,
                origin_screen - Vec2::new(8.0, 0.0),
                origin_screen + Vec2::new(8.0, 0.0),
                vp,
                origin_color,
            );
            push_line(
                &mut self.line_verts,
                origin_screen - Vec2::new(0.0, 8.0),
                origin_screen + Vec2::new(0.0, 8.0),
                vp,
                origin_color,
            );

            // Selected sprite wireframe & bounding box.
            let wire_color = premul(0.45, 0.80, 1.0, 0.45);
            for &(a, b) in &data.selected_wireframe {
                push_line(
                    &mut self.line_verts,
                    transform.transform_point2(a),
                    transform.transform_point2(b),
                    vp,
                    wire_color,
                );
            }
            // Selected HitArea polygon outline (emerald green).
            let hit_color = premul(0.28, 0.92, 0.56, 0.92);
            for &(a, b) in &data.hit_area_outline {
                push_line(
                    &mut self.line_verts,
                    transform.transform_point2(a),
                    transform.transform_point2(b),
                    vp,
                    hit_color,
                );
            }
            if tool == EditTool::Select
                && let Some((bmin, bmax)) = data.selected_bounds
            {
                push_rect_outline(
                    &mut self.line_verts,
                    transform.transform_point2(bmin),
                    transform.transform_point2(bmax),
                    vp,
                    premul(1.0, 0.68, 0.25, 0.9),
                );
            }

            // Vertex handles for Mesh & PinPaint tools.
            if matches!(tool, EditTool::Mesh | EditTool::PinPaint) {
                for (i, &(pos, pin)) in data.selected_vertices.iter().enumerate() {
                    let s = transform.transform_point2(pos);
                    let is_active = active_vertex == Some(i);
                    let (r, color) = match tool {
                        EditTool::PinPaint => {
                            let w = pin.unwrap_or(0.5);
                            (5.0, weight_heatmap_color(w))
                        }
                        _ if is_active => (6.0, premul(1.0, 0.55, 0.15, 1.0)),
                        _ => (4.0, premul(0.88, 0.95, 1.0, 0.9)),
                    };
                    push_diamond(&mut self.tri_verts, s, r, vp, color);
                }
            }

            // Bones as classic diamond segments.
            for &(start, tip, selected) in &data.bones {
                let s = transform.transform_point2(start);
                let t = transform.transform_point2(tip);
                let color = if selected {
                    premul(1.0, 0.62, 0.20, 0.95)
                } else {
                    premul(0.85, 0.88, 0.45, 0.78)
                };
                let dir = t - s;
                let len = dir.length();
                if len > 2.0 {
                    let u = dir / len;
                    let perp = Vec2::new(-u.y, u.x) * (len * 0.14).clamp(3.0, 9.0);
                    let mid = s + u * (len * 0.22);
                    push_line(&mut self.line_verts, s, mid + perp, vp, color);
                    push_line(&mut self.line_verts, mid + perp, t, vp, color);
                    push_line(&mut self.line_verts, t, mid - perp, vp, color);
                    push_line(&mut self.line_verts, mid - perp, s, vp, color);
                }
                push_diamond(&mut self.tri_verts, s, 4.0, vp, color);
            }

            // Selected bone tip grab handle (Select tool).
            if tool == EditTool::Select
                && let Some(tip) = data.selected_bone_tip
            {
                let t = transform.transform_point2(tip);
                push_circle_outline(&mut self.line_verts, t, 7.0, 16, vp, premul(1.0, 0.85, 0.3, 0.95));
                push_diamond(&mut self.tri_verts, t, 4.5, vp, premul(1.0, 0.85, 0.3, 0.95));
            }

            // Selected node origin handle.
            if let Some(sel) = data.selected_origin {
                let s = transform.transform_point2(sel);
                push_diamond(&mut self.tri_verts, s, 5.5, vp, premul(1.0, 0.58, 0.18, 0.95));
            }

            // Pin-paint brush ring around cursor.
            if tool == EditTool::PinPaint
                && let Some((center, radius)) = brush_cursor_screen
            {
                push_circle_outline(
                    &mut self.line_verts,
                    center,
                    radius.max(4.0),
                    32,
                    vp,
                    premul(1.0, 0.85, 0.35, 0.85),
                );
            }
        }

        self.tri_buf.upload(device, queue, &self.tri_verts);
        self.line_buf.upload(device, queue, &self.line_verts);

        if self.tri_verts.is_empty() && self.line_verts.is_empty() {
            return;
        }

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("orie editor overlay"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });

        if !self.line_verts.is_empty()
            && let Some(buf) = &self.line_buf.buffer
        {
            pass.set_pipeline(&self.line_pipeline);
            pass.set_vertex_buffer(0, buf.slice(..));
            pass.draw(0..self.line_verts.len() as u32, 0..1);
        }
        if !self.tri_verts.is_empty()
            && let Some(buf) = &self.tri_buf.buffer
        {
            pass.set_pipeline(&self.tri_pipeline);
            pass.set_vertex_buffer(0, buf.slice(..));
            pass.draw(0..self.tri_verts.len() as u32, 0..1);
        }
    }
}

fn push_line(out: &mut Vec<Vertex>, a: Vec2, b: Vec2, vp: Vec2, color: [f32; 4]) {
    out.push(Vertex {
        pos: to_clip(a, vp),
        color,
    });
    out.push(Vertex {
        pos: to_clip(b, vp),
        color,
    });
}

fn push_rect(out: &mut Vec<Vertex>, p0: Vec2, p1: Vec2, vp: Vec2, color: [f32; 4]) {
    let a = to_clip(Vec2::new(p0.x, p0.y), vp);
    let b = to_clip(Vec2::new(p1.x, p0.y), vp);
    let c = to_clip(Vec2::new(p1.x, p1.y), vp);
    let d = to_clip(Vec2::new(p0.x, p1.y), vp);
    for pos in [a, b, c, a, c, d] {
        out.push(Vertex { pos, color });
    }
}

fn push_rect_outline(out: &mut Vec<Vertex>, p0: Vec2, p1: Vec2, vp: Vec2, color: [f32; 4]) {
    let tl = Vec2::new(p0.x, p0.y);
    let tr = Vec2::new(p1.x, p0.y);
    let br = Vec2::new(p1.x, p1.y);
    let bl = Vec2::new(p0.x, p1.y);
    push_line(out, tl, tr, vp, color);
    push_line(out, tr, br, vp, color);
    push_line(out, br, bl, vp, color);
    push_line(out, bl, tl, vp, color);
}

fn push_diamond(out: &mut Vec<Vertex>, center: Vec2, r: f32, vp: Vec2, color: [f32; 4]) {
    let n = to_clip(center + Vec2::new(0.0, -r), vp);
    let e = to_clip(center + Vec2::new(r, 0.0), vp);
    let s = to_clip(center + Vec2::new(0.0, r), vp);
    let w = to_clip(center + Vec2::new(-r, 0.0), vp);
    for pos in [n, e, s, n, s, w] {
        out.push(Vertex { pos, color });
    }
}

fn push_circle_outline(
    out: &mut Vec<Vertex>,
    center: Vec2,
    radius: f32,
    segments: usize,
    vp: Vec2,
    color: [f32; 4],
) {
    for i in 0..segments {
        let a0 = (i as f32 / segments as f32) * std::f32::consts::TAU;
        let a1 = ((i + 1) as f32 / segments as f32) * std::f32::consts::TAU;
        let p0 = center + Vec2::new(a0.cos(), a0.sin()) * radius;
        let p1 = center + Vec2::new(a1.cos(), a1.sin()) * radius;
        push_line(out, p0, p1, vp, color);
    }
}

/// Maps pin weight `0.0` (free: cyan) -> `0.5` (yellow) -> `1.0` (pinned: red).
fn weight_heatmap_color(w: f32) -> [f32; 4] {
    let w = w.clamp(0.0, 1.0);
    let (r, g, b) = if w < 0.5 {
        let t = w * 2.0;
        (0.18 + 0.82 * t, 0.80 + 0.06 * t, 1.0 - 0.78 * t)
    } else {
        let t = (w - 0.5) * 2.0;
        (1.0, 0.86 - 0.58 * t, 0.22 - 0.06 * t)
    };
    premul(r, g, b, 0.95)
}
