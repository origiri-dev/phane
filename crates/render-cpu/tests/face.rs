//! Renders the test face in several states side by side, for inspection.

use std::path::Path;

use glam::Affine2;
use orie_render_cpu::{Target, render};
use orie_runtime::{Character, File, orie_format};

fn frame(character: &Character, w: u32, h: u32) -> Vec<u8> {
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    render(
        &character.draw_list(),
        Affine2::IDENTITY,
        &mut Target {
            pixels: &mut pixels,
            width: w,
            height: h,
        },
    );
    pixels
}

#[test]
fn renders_the_face_states() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/characters/face");
    let file = File::load(
        &orie_format::orie_file::write(&orie_format::dir::load(&root).unwrap()).unwrap(),
    )
    .unwrap();
    let (w, h) = (file.canvas().x as u32, file.canvas().y as u32);
    let run = |c: &mut Character, s: f32| {
        (0..(s * 60.0) as usize).for_each(|_| {
            c.advance(1.0 / 60.0);
        })
    };

    let mut frames = Vec::new();
    let mut c = file.instantiate();
    c.set_seed(7);
    c.advance(0.0);
    frames.push(frame(&c, w, h)); // neutral

    let mut happy = file.instantiate();
    happy.set_bool("happy", true).unwrap();
    run(&mut happy, 0.5);
    frames.push(frame(&happy, w, h));

    // Mid-blink: find a frame where the eyes are closing.
    let mut blink = file.instantiate();
    blink.set_seed(7);
    for _ in 0..600 {
        blink.advance(1.0 / 60.0);
        let item = blink
            .draw_list()
            .items
            .iter()
            .find(|i| file.sprites()[i.sprite].name == "white_l")
            .copied()
            .unwrap();
        let (lo, hi) = item
            .positions
            .iter()
            .fold((f32::MAX, f32::MIN), |(lo, hi), p| {
                (lo.min(p.y), hi.max(p.y))
            });
        if hi - lo < 10.0 {
            break;
        }
    }
    frames.push(frame(&blink, w, h));

    let mut jump = file.instantiate();
    jump.advance(0.0);
    jump.fire("jump").unwrap();
    run(&mut jump, 0.3);
    frames.push(frame(&jump, w, h));

    // Looking hard right: the pupils go past the whites and are clipped.
    let mut look = file.instantiate();
    look.advance(0.0);
    look.pointer_move(glam::Vec2::new(510.0, 170.0));
    run(&mut look, 1.0);
    let looking = frame(&look, w, h);
    // Left eye: white centered at x 80 (half width 13), pupil now at x 90
    // (radius 8). At x 96 the pupil would be, but the white is not: body color.
    let px = |x: u32, y: u32| &looking[((y * w + x) * 4) as usize..((y * w + x) * 4 + 4) as usize];
    assert!(
        px(88, 150)[0] < 90,
        "the pupil shows inside the white: {:?}",
        px(88, 150)
    );
    assert!(
        px(96, 150)[0] > 200,
        "the pupil is clipped outside the white: {:?}",
        px(96, 150)
    );
    frames.push(looking);

    let mut lean = file.instantiate();
    lean.set_number("lean", 1.0).unwrap();
    lean.set_bool("happy", true).unwrap();
    run(&mut lean, 1.0);
    frames.push(frame(&lean, w, h));

    let count = frames.len() as u32;
    let mut strip = vec![0u8; (w * count * h * 4) as usize];
    for (i, f) in frames.iter().enumerate() {
        for y in 0..h {
            let src = &f[(y * w * 4) as usize..((y + 1) * w * 4) as usize];
            let at = ((y * w * count + i as u32 * w) * 4) as usize;
            strip[at..at + src.len()].copy_from_slice(src);
        }
    }
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("face-states.png");
    image::save_buffer(&out, &strip, w * count, h, image::ExtendedColorType::Rgba8).unwrap();
    eprintln!("wrote {}", out.display());
}
