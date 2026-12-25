//! Vector shapes play like sprites do: bones and deform keys move their
//! points, they clip and are clipped, and they stay smooth at any size.

use std::path::Path as FilePath;
use std::sync::Arc;

use glam::{Affine2, Vec2};
use laminis_render::{Item, Path, PixelFormat, Samples, Target, render};
use phane_format::*;
use phane_runtime::{File, phane_format};

const BIN: &str = "meshes/shapes.bin";

fn shape(id: &str, at: Vec2, path: &Path, fill: [u8; 4]) -> ProjectNode {
    let kind = Kind::Shape(Shape {
        node: NodeProps {
            x: at.x,
            y: at.y,
            ..NodeProps::default()
        },
        fill: Color(fill),
        ..Shape::default()
    });
    let mut node = ProjectNode::new(id, id, kind);
    node.set_path(BIN, path);
    node
}

fn circle(radius: f32) -> Path {
    let mut path = Path::new();
    path.circle(Vec2::ZERO, radius);
    path
}

fn bar() -> Path {
    let mut path = Path::new();
    path.rect(Vec2::new(-5.0, -30.0), Vec2::new(5.0, 30.0));
    path
}

const RED: [u8; 4] = [255, 0, 0, 255];

/// An eye (a white circle with a blue outline) clipping a red pupil, and a bar
/// skinned to a bone.
fn project() -> Project {
    let mut project = Project::new("shapes", 100.0, 100.0);
    let mut eye = shape("eye", Vec2::new(30.0, 30.0), &circle(20.0), [255; 4]);
    if let Kind::Shape(shape) = &mut eye.kind {
        shape.stroke = Color([0, 0, 255, 255]);
        shape.stroke_width = 4.0;
    }
    let mut area = ProjectNode::new("area", "eye", Kind::HitArea(HitArea::default()));
    if let Kind::HitArea(hit) = &mut area.kind {
        hit.shape = HitShape::Mesh;
    }
    area.set_ref(HitArea::KEY_MESH, "eye");
    eye.children.push(area);

    let mut pupil = shape("pupil", Vec2::new(48.0, 30.0), &circle(10.0), RED);
    let mut clip = ProjectNode::new("", "", Kind::ClipMask(ClipMask::default()));
    clip.set_ref(ClipMask::KEY_SOURCE, "eye");
    pupil.children.push(clip);

    let bone = ProjectNode::new("bone", "bone", Kind::Bone(Bone::default()));
    let mut skinned = shape("bar", Vec2::new(80.0, 60.0), &bar(), RED);
    let mut skin = ProjectNode::new("", "", Kind::Skin(Skin::default()));
    // Only the bar's lower two points hang on the bone.
    let weights = [[255, 0, 0, 0], [255, 0, 0, 0], [0, 255, 0, 0], [0, 255, 0, 0]];
    skin.set_accessor(
        Skin::KEY_BONE_INDICES,
        AccessorData::from_u8x4(BIN, &[[0, 1, 0, 0]; 4], false),
    );
    skin.set_accessor(Skin::KEY_WEIGHTS, AccessorData::from_u8x4(BIN, &weights, true));
    for id in ["still", "bone"] {
        let mut bone = ProjectNode::new("", "", Kind::SkinBone(SkinBone::default()));
        bone.set_ref(SkinBone::KEY_BONE, id);
        skin.children.push(bone);
    }
    skinned.children.push(skin);
    let still = ProjectNode::new("still", "still", Kind::Bone(Bone::default()));
    project.rig.children.extend([still, bone, eye, pupil, skinned]);

    // "move" shifts the bone and pulls the eye's right side outward.
    let mut animation = ProjectNode::new(
        "move",
        "move",
        Kind::Animation(Animation {
            duration: 1.0,
            loop_mode: LoopMode::Once,
            ..Animation::default()
        }),
    );
    let mut slide = ProjectNode::new("slide", "", Kind::Track(Track::default()));
    slide.set_ref(Track::KEY_TARGET, "bone");
    slide.set_property_name(Track::KEY_PROPERTY, "x");
    let mut pull = ProjectNode::new("pull", "", Kind::Track(Track::default()));
    pull.set_ref(Track::KEY_TARGET, "eye");
    pull.set_property_name(Track::KEY_PROPERTY, "vertex_offsets");
    for (n, time) in [0.0, 1.0].into_iter().enumerate() {
        let key = KeyFrame { time };
        slide.children.push(ProjectNode::new(
            format!("slide-{n}"),
            "",
            Kind::KeyFloat(KeyFloat {
                key,
                value: time * 10.0,
                ..KeyFloat::default()
            }),
        ));
        let deform = Kind::KeyDeform(KeyDeform {
            key,
            ..KeyDeform::default()
        });
        let mut deform = ProjectNode::new(format!("pull-{n}"), "", deform);
        let mut offsets = vec![Vec2::ZERO; circle(1.0).points().len()];
        // The circle starts and ends at its rightmost point.
        for point in [0, 1, 11, 12] {
            offsets[point].x = time * 15.0;
        }
        deform.set_accessor(KeyDeform::KEY_OFFSETS, AccessorData::from_vec2(BIN, &offsets));
        pull.children.push(deform);
    }
    animation.children.extend([slide, pull]);
    project.rig.children.push(animation);
    project
}

fn load(project: &Project) -> Arc<File> {
    File::from_document(project.to_document().unwrap()).unwrap()
}

fn draw(items: &[Item<'_>], size: u32) -> impl Fn(u32, u32) -> [u8; 4] + use<> {
    let mut pixels = vec![0; (size * size * 4) as usize];
    let target = Target {
        pixels: &mut pixels,
        width: size,
        height: size,
        format: PixelFormat::default(),
    };
    render(items, [0.0; 4], Samples::X4, target);
    move |x, y| pixels.as_chunks().0[(y * size + x) as usize]
}

#[test]
fn both_file_forms_keep_shapes() {
    let project = project();
    let document = project.to_document().unwrap();
    let root = FilePath::new(env!("CARGO_TARGET_TMPDIR")).join("shapes");
    let _ = std::fs::remove_dir_all(&root);
    project.save(&root).unwrap();
    let binary = phane_file::read(&phane_file::write(&document).unwrap()).unwrap();
    let shapes = |document: &Document| -> Vec<_> {
        let shape = |object: &Object| match &object.kind {
            Kind::Shape(shape) => Some((document.path(shape), shape.fill, shape.stroke)),
            _ => None,
        };
        document.objects.iter().filter_map(shape).collect()
    };
    assert_eq!(shapes(&document).len(), 3);
    assert_eq!(shapes(&dir::load(&root).unwrap()), shapes(&document));
    assert_eq!(shapes(&binary), shapes(&document));
    let rig = std::fs::read_to_string(root.join("rig.json")).unwrap();
    assert!(rig.contains("\"#ff0000\""), "colors are readable");
}

#[test]
fn a_path_that_does_not_fit_its_points_is_refused() {
    let mut project = project();
    let eye = project.find_mut("eye").unwrap();
    eye.set_accessor(Shape::KEY_POINTS, AccessorData::from_vec2(BIN, &[Vec2::ZERO]));
    // The deform keys count the points too; the path is what is wrong first.
    let error = project.to_document().and_then(File::from_document).unwrap_err();
    assert!(error.to_string().contains("exactly its points"), "{error}");
}

#[test]
fn shapes_are_filled_stroked_and_clipped() {
    let character = load(&project()).instantiate();
    let at = draw(&character.items(Affine2::IDENTITY), 100);
    assert_eq!(at(20, 30), [255; 4], "the eye");
    assert_eq!(at(30, 10), [0, 0, 255, 255], "its outline, 4 wide");
    assert_eq!(at(30, 7), [0; 4], "outside");
    assert_eq!(at(45, 30), RED, "the pupil");
    assert_eq!(at(54, 30), [0; 4], "not outside the eye");
    assert_eq!(at(80, 60), RED, "the bar");
}

#[test]
fn a_translucent_shape_is_one_picture() {
    let mut project = project();
    if let Kind::Shape(eye) = &mut project.find_mut("eye").unwrap().kind {
        eye.node.opacity = 0.5;
    }
    let character = load(&project).instantiate();
    let at = draw(&character.items(Affine2::IDENTITY), 100);
    // The stroke's inner half lies on the fill, which must not shine through.
    assert_eq!(at(30, 11), [0, 0, 128, 128]);
}

#[test]
fn bones_and_deform_keys_move_the_points() {
    let mut character = load(&project()).instantiate();
    character.evaluate_animation(0, 1.0);
    let at = draw(&character.items(Affine2::IDENTITY), 100);
    assert_eq!(at(76, 32), RED, "the bar's top stays");
    assert_eq!(at(76, 88), [0; 4], "its foot has moved away");
    assert_eq!(at(93, 88), RED);
    assert_eq!(at(60, 30), [255; 4], "the eye is pulled to the right");
    assert_eq!(character.hit_test(Vec2::new(60.0, 30.0)), Some("eye"));
    character.reset_to_setup_pose();
    assert_eq!(character.hit_test(Vec2::new(60.0, 30.0)), None);
    assert_eq!(character.hit_test(Vec2::new(30.0, 9.0)), Some("eye"), "on the stroke");
}

#[test]
fn shapes_are_cut_finer_when_shown_larger() {
    let mut character = load(&project()).instantiate();
    let vertices = |c: &phane_runtime::Character| match &c.items(Affine2::IDENTITY)[0] {
        Item::Mesh { positions, .. } => positions.len(),
        Item::Group { .. } => 0,
    };
    let small = vertices(&character);
    assert!(!character.set_scale(1.0), "already fine enough");
    assert!(character.set_scale(12.0));
    assert!(!character.set_scale(15.0), "not cut anew for a little more");
    assert!(vertices(&character) > small * 2);
}
