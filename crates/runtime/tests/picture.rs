//! The test characters as pictures, drawn without a GPU; written next to the
//! build for inspection.

use std::path::Path;
use std::sync::Arc;

use glam::{Affine2, Vec2};
use laminis_render::{PixelFormat, Precision, Samples, Target, render};
use phane_runtime::phane_format::{self, BlendSpace, Kind};
use phane_runtime::{Character, File};

fn load(name: &str, space: BlendSpace) -> Arc<File> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/characters")
        .join(name);
    let mut project = phane_format::Project::load(&root).unwrap();
    let Kind::Character(character) = &mut project.rig.kind else {
        panic!("the root is the character");
    };
    character.blend_space = space;
    // Go through `.phane` like a host does.
    let bytes = phane_format::phane_file::write(&project.to_document().unwrap()).unwrap();
    File::load(&bytes).unwrap()
}

struct Picture {
    pixels: Vec<u8>,
    width: u32,
    height: u32,
}

impl Picture {
    fn of(character: &Character) -> Self {
        let file = character.file();
        let (width, height) = (file.canvas().x as u32, file.canvas().y as u32);
        let mut pixels = vec![0; (width * height * 4) as usize];
        let target = Target {
            pixels: &mut pixels,
            width,
            height,
            format: PixelFormat::new(file.blend_space(), Precision::U8),
        };
        let items = character.items(Affine2::IDENTITY);
        render(&items, [0.0; 4], Samples::X8, target);
        Self {
            pixels,
            width,
            height,
        }
    }

    fn at(&self, x: u32, y: u32) -> [u8; 4] {
        self.pixels.as_chunks().0[(y * self.width + x) as usize]
    }

    fn save(&self, name: &str) {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let color = image::ExtendedColorType::Rgba8;
        image::save_buffer(&path, &self.pixels, self.width, self.height, color).unwrap();
        eprintln!("wrote {}", path.display());
    }
}

fn run(character: &mut Character, seconds: f32) {
    for _ in 0..(seconds * 60.0) as usize {
        character.advance(1.0 / 60.0);
    }
}

#[test]
fn the_robot_is_drawn_in_every_blend_space() {
    for space in BlendSpace::ALL {
        let mut robot = load("robot", space).instantiate();
        assert_eq!(robot.file().blend_space(), space);
        robot.advance(0.0);
        let picture = Picture::of(&robot);
        assert_eq!(picture.at(1, 1)[3], 0, "the corner is empty");
        let (pixels, _) = picture.pixels.as_chunks::<4>();
        let opaque = pixels.iter().filter(|p| p[3] == 255).count();
        assert!(opaque > 5000, "the body is drawn opaque");
        picture.save(&format!("robot-{}.png", space.tag()));
    }
}

#[test]
fn pupils_are_clipped_to_the_eyes() {
    let mut face = load("face", BlendSpace::Srgb).instantiate();
    face.advance(0.0);
    face.pointer_move(Vec2::new(510.0, 170.0));
    run(&mut face, 1.0);
    let picture = Picture::of(&face);
    // Left eye: white centered at x 80 (half width 13), pupil now at x 90
    // (radius 8). At x 96 the pupil would be, but the white is not: body color.
    let (inside, outside) = (picture.at(88, 150), picture.at(96, 150));
    assert!(inside[0] < 90, "the pupil shows in the white: {inside:?}");
    assert!(outside[0] > 200, "not outside it: {outside:?}");
    picture.save("face.png");
}

#[test]
fn a_blank_character_is_an_empty_picture() {
    let blank = phane_format::Project::new("blank", 8.0, 8.0);
    let blank = File::from_document(blank.to_document().unwrap()).unwrap();
    let picture = Picture::of(&blank.instantiate());
    assert!(picture.pixels.iter().all(|&c| c == 0));
}
