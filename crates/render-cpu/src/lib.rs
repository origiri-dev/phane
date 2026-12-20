//! `orie-render-cpu`: draws an orie [`DrawList`] into a pixel buffer, no GPU.
//!
//! The same picture as `orie-render-wgpu`, for hosts without a GPU path (chlo's
//! low-memory mode). Triangles are rasterized with edge functions and the
//! top-left fill rule, so triangles sharing an edge cover each pixel exactly
//! once: no seams, no double blending. Textures are sampled bilinearly from
//! the mip level matching the triangle's texel-to-pixel area ratio, and
//! composited premultiplied in sRGB-encoded space (as Slint and Skia do).
//!
//! The target is premultiplied RGBA8, row-major, tightly packed.

use glam::{Affine2, Vec2, Vec4};
use orie_runtime::DrawList;
use orie_runtime::orie_format::{BlendMode, TextureImage};

/// Where to draw: premultiplied RGBA8 pixels, `width * height * 4` bytes.
pub struct Target<'a> {
    pub pixels: &'a mut [u8],
    pub width: u32,
    pub height: u32,
}

impl Target<'_> {
    pub fn clear(&mut self) {
        self.pixels.fill(0);
    }
}

/// Draws `list` over `target`, mapping character pixels to target pixels by `transform`.
pub fn render(list: &DrawList<'_>, transform: Affine2, target: &mut Target<'_>) {
    assert_eq!(
        target.pixels.len(),
        (target.width * target.height * 4) as usize
    );
    let (width, height) = (target.width, target.height);
    // The clip mask of the masks it was last built for; rebuilt only when the
    // mask set changes from one item to the next.
    let mut mask: Vec<u8> = Vec::new();
    let mut mask_of: Option<&[usize]> = None;

    for item in &list.items {
        let sprite = &list.file.sprites()[item.sprite];
        let clip = sprite.clip.as_ref().map(|clip| {
            if mask_of != Some(clip.masks.as_slice()) {
                mask.clear();
                mask.resize((width * height) as usize, 0);
                for &m in &clip.masks {
                    let source = &list.file.sprites()[m];
                    let texture = &list.file.textures()[source.texture];
                    for_each_texel(
                        &screen_positions(list.positions(m), transform),
                        source,
                        width,
                        height,
                        texture,
                        |x, y, uv, level| {
                            let alpha = (sample(texture, level, uv).w * 255.0 + 0.5) as u8;
                            let at = (y * width + x) as usize;
                            mask[at] = mask[at].max(alpha);
                        },
                    );
                }
                mask_of = Some(clip.masks.as_slice());
            }
            clip.invert
        });

        let texture = &list.file.textures()[sprite.texture];
        let pixels = &mut *target.pixels;
        for_each_texel(
            &screen_positions(item.positions, transform),
            sprite,
            width,
            height,
            texture,
            |x, y, uv, level| {
                let at = (y * width + x) as usize;
                let coverage = match clip {
                    None => 1.0,
                    Some(invert) => {
                        let m = f32::from(mask[at]) / 255.0;
                        if invert { 1.0 - m } else { m }
                    }
                };
                let src = sample(texture, level, uv) * (item.opacity * coverage);
                let px = &mut pixels[at * 4..at * 4 + 4];
                let dst = Vec4::new(px[0] as f32, px[1] as f32, px[2] as f32, px[3] as f32) / 255.0;
                let out = composite(src, dst, sprite.blend_mode);
                for (byte, v) in px.iter_mut().zip(out.to_array()) {
                    *byte = (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                }
            },
        );
    }
}

fn screen_positions(positions: &[Vec2], transform: Affine2) -> Vec<Vec2> {
    positions
        .iter()
        .map(|p| transform.transform_point2(*p))
        .collect()
}

/// Calls `f(x, y, uv, mip level)` for every target pixel the sprite's mesh
/// covers (top-left rule: shared edges cover each pixel once).
fn for_each_texel(
    screen: &[Vec2],
    sprite: &orie_runtime::SpriteDef,
    width: u32,
    height: u32,
    texture: &TextureImage,
    mut f: impl FnMut(u32, u32, Vec2, usize),
) {
    for tri in sprite.indices.as_chunks::<3>().0 {
        let [a, b, c] = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
        rasterize(
            [screen[a], screen[b], screen[c]],
            [sprite.uvs[a], sprite.uvs[b], sprite.uvs[c]],
            width,
            height,
            texture,
            &mut f,
        );
    }
}

fn edge(a: Vec2, b: Vec2, p: Vec2) -> f32 {
    (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)
}

/// Top-left rule for a triangle wound clockwise on screen (y down): an edge
/// owns the pixels exactly on it when it is a top edge or a left edge.
fn owns_boundary(a: Vec2, b: Vec2) -> bool {
    let d = b - a;
    (d.y == 0.0 && d.x > 0.0) || d.y < 0.0
}

/// Calls `f(x, y, uv, mip level)` for each pixel center inside the triangle.
fn rasterize(
    mut p: [Vec2; 3],
    mut uv: [Vec2; 3],
    width: u32,
    height: u32,
    texture: &TextureImage,
    f: &mut impl FnMut(u32, u32, Vec2, usize),
) {
    let mut area = edge(p[0], p[1], p[2]);
    if area.abs() < 1e-8 {
        return;
    }
    if area < 0.0 {
        p.swap(1, 2);
        uv.swap(1, 2);
        area = -area;
    }

    // Mip level from how many texels land on one pixel.
    let texel = |t: Vec2| t * Vec2::new(texture.width as f32, texture.height as f32);
    let texel_area = edge(texel(uv[0]), texel(uv[1]), texel(uv[2])).abs();
    let lod = (0.5 * (texel_area / area).log2()).max(0.0);
    let level = (lod.round() as usize).min(texture.levels.len() - 1);

    let min = p[0].min(p[1]).min(p[2]).floor().max(Vec2::ZERO);
    let max = p[0]
        .max(p[1])
        .max(p[2])
        .ceil()
        .min(Vec2::new(width as f32, height as f32));
    if min.x >= max.x || min.y >= max.y {
        return;
    }
    let owns = [
        owns_boundary(p[1], p[2]),
        owns_boundary(p[2], p[0]),
        owns_boundary(p[0], p[1]),
    ];
    for y in min.y as u32..max.y as u32 {
        for x in min.x as u32..max.x as u32 {
            let c = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
            let w = [
                edge(p[1], p[2], c),
                edge(p[2], p[0], c),
                edge(p[0], p[1], c),
            ];
            if (0..3).any(|i| w[i] < 0.0 || (w[i] == 0.0 && !owns[i])) {
                continue;
            }
            f(
                x,
                y,
                (uv[0] * w[0] + uv[1] * w[1] + uv[2] * w[2]) / area,
                level,
            );
        }
    }
}

/// Premultiplied compositing of `src` over `dst`, the same equations as the
/// GPU renderer's fixed-function blend states. Multiply only darkens what is
/// below (`src * dst + dst * (1 - sa)`): it adds nothing over transparency.
fn composite(src: Vec4, dst: Vec4, blend: BlendMode) -> Vec4 {
    let sa = src.w;
    match blend {
        BlendMode::Normal => src + dst * (1.0 - sa),
        BlendMode::Add => (src + dst).min(Vec4::ONE),
        BlendMode::Multiply => src * dst + dst * (1.0 - sa),
        BlendMode::Screen => src + dst - src * dst,
    }
}

/// Bilinear sample of a premultiplied texel, clamped to the edges, in 0..=1.
fn sample(texture: &TextureImage, level: usize, uv: Vec2) -> Vec4 {
    let (w, h) = texture.level_size(level);
    let data = &texture.levels[level];
    let x = (uv.x * w as f32 - 0.5).clamp(0.0, (w - 1) as f32);
    let y = (uv.y * h as f32 - 0.5).clamp(0.0, (h - 1) as f32);
    let (x0, y0) = (x.floor() as u32, y.floor() as u32);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let texel = |tx: u32, ty: u32| {
        let i = ((ty * w + tx) * 4) as usize;
        Vec4::new(
            data[i] as f32,
            data[i + 1] as f32,
            data[i + 2] as f32,
            data[i + 3] as f32,
        )
    };
    let top = texel(x0, y0).lerp(texel(x1, y0), fx);
    let bottom = texel(x0, y1).lerp(texel(x1, y1), fx);
    top.lerp(bottom, fy) / 255.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_edges_are_covered_once() {
        let texture = TextureImage::from_straight_rgba8(2, 2, &[255; 16]);
        let quad = [
            Vec2::new(0.0, 0.0),
            Vec2::new(8.0, 0.0),
            Vec2::new(8.0, 8.0),
            Vec2::new(0.0, 8.0),
        ];
        let mut covered = [0u8; 64];
        for [a, b, c] in [[0, 1, 2], [0, 2, 3]] {
            rasterize(
                [quad[a], quad[b], quad[c]],
                [Vec2::ZERO; 3],
                8,
                8,
                &texture,
                &mut |x, y, _, _| {
                    covered[(y * 8 + x) as usize] += 1;
                },
            );
        }
        assert!(
            covered.iter().all(|&n| n == 1),
            "every pixel covered exactly once: {covered:?}"
        );
    }

    #[test]
    fn premultiplied_normal_blend() {
        let src = Vec4::new(0.5, 0.0, 0.0, 0.5);
        let dst = Vec4::new(0.0, 0.0, 1.0, 1.0);
        assert_eq!(
            composite(src, dst, BlendMode::Normal),
            Vec4::new(0.5, 0.0, 0.5, 1.0)
        );
    }
}
