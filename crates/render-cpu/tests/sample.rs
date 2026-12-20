//! Renders the sample robot and checks the picture; writes it for inspection.

use std::path::Path;

use glam::{Affine2, Vec2};
use orie_render_cpu::{Target, render};
use orie_runtime::{File, orie_format};

#[test]
fn renders_the_robot() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/characters/robot");
    let document = orie_format::dir::load(&root).unwrap();
    let file = File::load(&orie_format::orie_file::write(&document).unwrap()).unwrap();
    let mut character = file.instantiate();
    character.advance(0.0);

    let canvas = file.canvas();
    let (w, h) = (canvas.x as u32, canvas.y as u32);
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    let mut target = Target {
        pixels: &mut pixels,
        width: w,
        height: h,
    };
    render(&character.draw_list(), Affine2::IDENTITY, &mut target);

    let alpha = |p: Vec2| pixels[((p.y as u32 * w + p.x as u32) * 4 + 3) as usize];
    assert_eq!(alpha(Vec2::new(1.0, 1.0)), 0, "the corner is empty");
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[3] == 255)
            .count()
            > 5000,
        "the body is drawn opaque"
    );

    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("robot-cpu.png");
    image::save_buffer(&out, &pixels, w, h, image::ExtendedColorType::Rgba8).unwrap();
    eprintln!("wrote {}", out.display());
}
