//! Editable project model tests: load, edit, deterministic save, unknown field
//! survival, in-memory compilation to `Document`, and `.phane` export.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use glam::Vec2;
use image::{ImageBuffer, Rgba};
use phane_format::{
    AccessorData, Animation, AnimationState, FormatError, KeyFloat, KeyFrame, Kind, Layer,
    LoopMode, Node, NodeProps, Project, ProjectNode, SoftBody, SplitFile, Sprite, StateMachine,
    Texture, Track, dir, phane_file,
};
use serde_json::json;

fn temp_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("project-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn collect_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, current: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(current).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                walk(base, &path, out);
            } else {
                let rel = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn assert_sample_round_trips(sample_name: &str) {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/characters")
        .join(sample_name);
    let saved_a = temp_dir(&format!("{sample_name}-a"));
    let saved_b = temp_dir(&format!("{sample_name}-b"));

    let project = dir::load_project(&source).expect("sample project loads");
    dir::save(&project, &saved_a).expect("first save succeeds");

    let reloaded = dir::load_project(&saved_a).expect("saved project reloads");
    assert_eq!(reloaded, project, "{sample_name}: project round-trip mismatch");

    // Re-saving without changes must produce byte-for-byte identical files.
    dir::save(&reloaded, &saved_b).expect("second save succeeds");
    assert_eq!(
        collect_files(&saved_a),
        collect_files(&saved_b),
        "{sample_name}: re-saving an unchanged project must be byte-for-byte identical"
    );

    // The saved directory must also pass the strict directory loader and `.phane` export.
    let doc_from_disk = dir::load(&saved_a).expect("saved directory passes strict dir::load");
    let doc_from_mem = project
        .to_document()
        .expect("in-memory Project::to_document succeeds");
    assert_eq!(doc_from_mem.meta, doc_from_disk.meta);
    assert_eq!(doc_from_mem.textures, doc_from_disk.textures);
    assert_eq!(doc_from_mem.objects.len(), doc_from_disk.objects.len());

    let phane_bytes = phane_file::write(&doc_from_mem).expect(".phane export succeeds");
    let read_back = phane_file::read(&phane_bytes).expect(".phane reads back");
    assert_eq!(read_back, doc_from_mem.without_editor_data());
}

#[test]
fn robot_sample_round_trips_and_saves_deterministically() {
    assert_sample_round_trips("robot");
}

#[test]
fn face_sample_round_trips_and_saves_deterministically() {
    assert_sample_round_trips("face");
}

#[test]
fn floats_use_shortest_round_trip_and_schema_field_order() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/characters/robot");
    let out = temp_dir("float-order");

    let project = Project::load(&source).unwrap();
    project.save(&out).unwrap();

    let rig_text = std::fs::read_to_string(out.join("rig.json")).unwrap();
    // 0.985 and 0.6 must NOT widen to f64 artifacts like 0.9850000143051147 or 0.6000000238418579.
    assert!(
        rig_text.contains("\"damping\": 0.985"),
        "expected shortest f32 for 0.985:\n{rig_text}"
    );
    assert!(
        rig_text.contains("\"stiffness\": 0.6"),
        "expected shortest f32 for 0.6:\n{rig_text}"
    );
    assert!(
        !rig_text.contains("0.985000"),
        "f64 widening artifact leaked:\n{rig_text}"
    );

    // Schema field order: `type` -> `id` -> `name` -> schema fields -> `children`.
    let type_pos = rig_text.find("\"type\": \"Character\"").unwrap();
    let id_pos = rig_text.find("\"id\": \"character\"").unwrap();
    let width_pos = rig_text.find("\"width\": 256.0").unwrap();
    let height_pos = rig_text.find("\"height\": 320.0").unwrap();
    let children_pos = rig_text.find("\"children\": [").unwrap();
    assert!(type_pos < id_pos && id_pos < width_pos && width_pos < height_pos && height_pos < children_pos);
}

#[test]
fn unknown_fields_and_unknown_types_survive_save() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/characters/robot");
    let out = temp_dir("unknown-fields");

    let mut project = Project::load(&source).unwrap();
    project
        .manifest_extra
        .insert("generator".into(), json!("future-phane 2.0"));
    let root = project.find_mut("root").expect("root exists");
    root.extra.insert("editor_color".into(), json!("#ff8800"));

    let mut future_child = ProjectNode::new("future-1", "future", Kind::Unknown(0));
    future_child.unknown_type = Some("FutureConstraint".into());
    future_child.extra.insert("strength".into(), json!(0.75));
    future_child.extra.insert("tags".into(), json!(["a", "b"]));
    root.children.push(future_child);

    project.save(&out).unwrap();
    let reloaded = Project::load(&out).unwrap();
    assert_eq!(reloaded, project);

    // Compiling to a runtime Document skips unknown types/fields cleanly.
    let doc = reloaded.to_document().expect("to_document ignores unknown subtree");
    assert!(phane_file::write(&doc).is_ok());
}

#[test]
fn editor_only_fields_round_trip_and_pass_strict_load() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/characters/robot");
    let out = temp_dir("editor-only");

    let mut project = Project::load(&source).unwrap();
    let body = project.find_mut("body").unwrap();
    body.hidden = true;
    body.locked = true;
    let breath = project.find_mut("breath").unwrap();
    if let Kind::Animation(anim) = &mut breath.kind {
        anim.fps = 24.0;
    }

    project.save(&out).unwrap();

    // Editable load preserves hidden, locked, and fps.
    let reloaded = Project::load(&out).unwrap();
    let reloaded_body = reloaded.find("body").unwrap();
    assert!(reloaded_body.hidden);
    assert!(reloaded_body.locked);
    let Kind::Animation(reloaded_anim) = &reloaded.find("breath").unwrap().kind else {
        panic!("expected Animation");
    };
    assert_eq!(reloaded_anim.fps, 24.0);

    // Strict runtime loader accepts hidden, locked, and fps, and .phane export strips them.
    let doc = dir::load(&out).expect("dir::load accepts editor-only fields");
    let bytes = phane_file::write(&doc).unwrap();
    let from_phane = phane_file::read(&bytes).unwrap();
    let anim_in_phane = from_phane
        .objects
        .iter()
        .find_map(|o| match &o.kind {
            Kind::Animation(a) => Some(a),
            _ => None,
        })
        .unwrap();
    assert_eq!(anim_in_phane.fps, Animation::default().fps);
}

#[test]
fn build_character_from_scratch_save_and_export() {
    let out = temp_dir("from-scratch");
    let mut project = Project::new("Scratch", 128.0, 128.0);
    project.meta.author = "Test".into();
    project.meta.license = "MIT".into();

    // Encode a tiny 2x2 PNG into memory.
    let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
        ImageBuffer::from_pixel(2, 2, Rgba([255, 120, 40, 255]));
    let mut png_bytes = Vec::new();
    img.write_to(
        &mut std::io::Cursor::new(&mut png_bytes),
        image::ImageFormat::Png,
    )
    .unwrap();
    project
        .textures
        .insert("textures/quad.png".into(), png_bytes.into());

    let tex_id = project.generate_id("tex");
    let tex_node = ProjectNode::new(
        &tex_id,
        "quad",
        Kind::Texture(Texture {
            source: "textures/quad.png".into(),
        }),
    );

    let mut sprite_node = ProjectNode::new("part", "part", Kind::Sprite(Sprite::default()));
    sprite_node.set_ref(Sprite::KEY_TEXTURE, &tex_id);
    sprite_node.set_accessor(
        Sprite::KEY_POSITIONS,
        AccessorData::from_vec2(
            "meshes/part.bin",
            &[
                Vec2::new(-32.0, -32.0),
                Vec2::new(32.0, -32.0),
                Vec2::new(32.0, 32.0),
                Vec2::new(-32.0, 32.0),
            ],
        ),
    );
    sprite_node.set_accessor(
        Sprite::KEY_UVS,
        AccessorData::from_vec2(
            "meshes/part.bin",
            &[
                Vec2::new(0.0, 0.0),
                Vec2::new(1.0, 0.0),
                Vec2::new(1.0, 1.0),
                Vec2::new(0.0, 1.0),
            ],
        ),
    );
    sprite_node.set_accessor(
        Sprite::KEY_TRIANGLES,
        AccessorData::from_u16("meshes/part.bin", &[0, 1, 2, 0, 2, 3]),
    );
    let mut soft = ProjectNode::new("soft", "soft", Kind::SoftBody(SoftBody::default()));
    soft.set_accessor(
        SoftBody::KEY_PIN_WEIGHTS,
        AccessorData::from_f32("meshes/part.bin", &[1.0, 1.0, 0.2, 0.2]),
    );
    sprite_node.children.push(soft);

    let mut root_node = ProjectNode::new(
        "root",
        "root",
        Kind::Node(Node {
            node: NodeProps {
                x: 64.0,
                y: 64.0,
                ..NodeProps::default()
            },
        }),
    );
    root_node.children.push(sprite_node);
    project.rig.children.push(tex_node);
    project.rig.children.push(root_node);

    // Split animation file.
    let mut track = ProjectNode::new("idle-part-rotation", "", Kind::Track(Track::default()));
    track.set_ref(Track::KEY_TARGET, "part");
    track.set_property_name(Track::KEY_PROPERTY, "rotation");
    track.children.push(ProjectNode::new(
        "idle-part-rotation-0",
        "",
        Kind::KeyFloat(KeyFloat {
            key: KeyFrame { time: 0.0 },
            value: 0.0,
            ..KeyFloat::default()
        }),
    ));
    track.children.push(ProjectNode::new(
        "idle-part-rotation-1",
        "",
        Kind::KeyFloat(KeyFloat {
            key: KeyFrame { time: 1.0 },
            value: 0.25,
            ..KeyFloat::default()
        }),
    ));
    let mut anim = ProjectNode::new(
        "idle",
        "idle",
        Kind::Animation(Animation {
            duration: 1.0,
            loop_mode: LoopMode::PingPong,
            fps: 30.0,
        }),
    );
    anim.children.push(track);
    project.files.push(SplitFile {
        path: "animations/idle.json".into(),
        root: anim,
    });

    // Split state-machine file.
    let mut state = ProjectNode::new("s-idle", "idle", Kind::AnimationState(AnimationState::default()));
    state.set_ref(AnimationState::KEY_ANIMATION, "idle");
    let mut layer = ProjectNode::new("base", "base", Kind::Layer(Layer::default()));
    layer.set_ref(Layer::KEY_ENTRY, "s-idle");
    layer.children.push(state);
    let mut sm = ProjectNode::new("main", "main", Kind::StateMachine(StateMachine {}));
    sm.children.push(layer);
    project.files.push(SplitFile {
        path: "state-machines/main.json".into(),
        root: sm,
    });

    // Save -> reload -> strict dir::load -> .phane round-trip.
    project.save(&out).unwrap();
    assert_eq!(Project::load(&out).unwrap(), project);
    let doc = dir::load(&out).unwrap();
    let bytes = phane_file::write(&doc).unwrap();
    assert_eq!(phane_file::read(&bytes).unwrap(), doc.without_editor_data());
}

#[test]
fn rejects_path_traversal_and_non_finite_floats() {
    let out = temp_dir("reject-invalid");

    let mut bad_path = Project::new("Bad", 64.0, 64.0);
    bad_path.rig_path = "../escape.json".into();
    assert!(matches!(bad_path.save(&out), Err(FormatError::Directory(_))));

    let mut bad_float = Project::new("Nan", 64.0, 64.0);
    if let Kind::Character(c) = &mut bad_float.rig.kind {
        c.width = f32::NAN;
    }
    assert!(matches!(bad_float.save(&out), Err(FormatError::Directory(_))));

    let mut bad_root = Project::new("WrongRoot", 64.0, 64.0);
    bad_root.rig = ProjectNode::new("n", "n", Kind::Node(Node::default()));
    assert!(matches!(bad_root.save(&out), Err(FormatError::Directory(_))));
    assert!(matches!(
        bad_root.to_document(),
        Err(FormatError::Directory(_))
    ));
}

#[test]
fn generate_id_avoids_collisions() {
    let mut project = Project::new("Ids", 64.0, 64.0);
    assert_eq!(project.generate_id("part"), "part");
    project
        .rig
        .children
        .push(ProjectNode::new("part", "part", Kind::Node(Node::default())));
    assert_eq!(project.generate_id("part"), "part-1");
    project
        .rig
        .children
        .push(ProjectNode::new("part-1", "part", Kind::Node(Node::default())));
    assert_eq!(project.generate_id("part"), "part-2");
}
