//! `orie make-face`: a test character drawn from simple shapes, exercising
//! the runtime: a looping breath, blinking at random intervals, a crossfade to
//! a smile (a mouth blend shape) on a bool input, a jump on a trigger that
//! reports a `landed` event, gaze blended in 2D by two number inputs, and a
//! lean that bends the body, skinned to a hip and a head bone.

use std::path::Path;

use anyhow::Result;
use serde_json::{Value, json};

use crate::write_json;

/// Canvas size and the body's size, in character pixels.
const CANVAS: (f32, f32) = (220.0, 260.0);
const BODY: f32 = 160.0;

pub fn make_face(out: &Path) -> Result<()> {
    for sub in ["meshes", "textures", "animations", "state-machines"] {
        std::fs::create_dir_all(out.join(sub))?;
    }
    disc(
        &out.join("textures/body.png"),
        160,
        160,
        [255, 205, 120],
        [120, 80, 40],
    )?;
    disc(
        &out.join("textures/white.png"),
        26,
        32,
        [250, 250, 245],
        [70, 55, 45],
    )?;
    disc(
        &out.join("textures/pupil.png"),
        16,
        16,
        [40, 32, 30],
        [40, 32, 30],
    )?;
    pill(&out.join("textures/mouth.png"), 40, 10, [120, 50, 40])?;

    let mut bin = Bin::default();
    let body = grid(&mut bin, BODY, BODY, 6, 6, true);
    let white = grid(&mut bin, 26.0, 32.0, 1, 1, false);
    let pupil = grid(&mut bin, 16.0, 16.0, 1, 1, false);
    let mouth = grid(&mut bin, 40.0, 10.0, 4, 1, false);

    // The body is skinned to the hip and head bones: weight moves to the head
    // over the middle third of its height.
    let (mut bone_indices, mut weights) = (Vec::new(), Vec::new());
    for p in body.points.as_chunks::<2>().0 {
        let height = -p[1] / BODY;
        let t = ((height - 0.33) / 0.33).clamp(0.0, 1.0);
        let head = (t * t * (3.0 - 2.0 * t) * 255.0).round() as u8;
        bone_indices.extend([0u8, 1, 0, 0]);
        weights.extend([255 - head, head, 0, 0]);
    }
    let vertices = body.points.len() / 2;
    let skin_indices = bin.put(bone_indices, vertices, "u8", 4);
    let skin_weights = bin.put(weights, vertices, "u8_normalized", 4);

    // The smile: the mouth's corners rise and it widens a little.
    let smile: Vec<f32> = mouth
        .points
        .as_chunks::<2>()
        .0
        .iter()
        .flat_map(|p| {
            let u = p[0] / 20.0; // -1 at the left corner, 1 at the right
            [p[0] * 0.25, -6.0 * u * u + 1.5]
        })
        .collect();
    let smile = bin.put(f32_bytes(&smile), mouth.points.len() / 2, "f32", 2);

    // The face's hit area: a circle in the head bone's space, so it leans with it.
    let circle: Vec<f32> = (0..24)
        .flat_map(|i| {
            let a = i as f32 / 24.0 * std::f32::consts::TAU;
            [78.0 * a.cos(), 78.0 * a.sin()]
        })
        .collect();
    let circle = bin.put(f32_bytes(&circle), 24, "f32", 2);
    std::fs::write(out.join("meshes/face.bin"), &bin.bytes)?;

    let animations = [
        "breath",
        "blink",
        "eyes-open",
        "smile",
        "neutral",
        "jump",
        "rest",
        "gaze-center",
        "gaze-left",
        "gaze-right",
        "gaze-up",
        "gaze-down",
        "lean-left",
        "lean-center",
        "lean-right",
    ];
    let mut files: Vec<String> = animations
        .iter()
        .map(|a| format!("animations/{a}.json"))
        .collect();
    files.push("state-machines/main.json".into());
    write_json(
        &out.join("orie.json"),
        &json!({
            "format": 1,
            "name": "Face",
            "author": "orie make-face",
            "license": "CC0-1.0",
            "rig": "rig.json",
            "files": files,
        }),
    )?;

    let sprite = |id: &str, texture: &str, mesh: &Mesh, x: f32, y: f32, order: i32| {
        json!({ "type": "Sprite", "id": id, "name": id, "texture": texture, "x": x, "y": y,
                "draw_order": order, "positions": mesh.positions.clone(), "uvs": mesh.uvs.clone(),
                "triangles": mesh.triangles.clone() })
    };
    // Gaze moves the pupils; each is clipped to its eye white.
    let clipped = |mut sprite: Value, mask: &str| {
        sprite["children"] = json!([{ "type": "ClipMask", "source": mask }]);
        sprite
    };
    let mut body_sprite = sprite("body", "body-texture", &body, 0.0, 0.0, 0);
    body_sprite["children"] = json!([
        { "type": "Skin", "bone_indices": skin_indices, "weights": skin_weights,
          "children": [ { "type": "SkinBone", "bone": "hip" }, { "type": "SkinBone", "bone": "head" } ] },
        { "type": "SoftBody", "name": "wobble", "pin_weights": body.pins.clone().expect("the body has pins"),
          "stiffness": 0.7, "damping": 0.98, "iterations": 6, "anchor_stiffness": 18.0, "inertia_scale": 1.0 }
    ]);
    write_json(
        &out.join("rig.json"),
        &json!({
            "type": "Character", "id": "character", "name": "face",
            "width": CANVAS.0, "height": CANVAS.1, "origin_x": 0.5, "origin_y": 1.0,
            "children": [
                { "type": "Texture", "id": "body-texture", "source": "textures/body.png" },
                { "type": "Texture", "id": "white-texture", "source": "textures/white.png" },
                { "type": "Texture", "id": "pupil-texture", "source": "textures/pupil.png" },
                { "type": "Texture", "id": "mouth-texture", "source": "textures/mouth.png" },
                { "type": "InputBool", "id": "input-happy", "name": "happy" },
                { "type": "InputTrigger", "id": "input-jump", "name": "jump" },
                { "type": "InputNumber", "id": "input-look_x", "name": "look_x", "min": -1.0, "max": 1.0 },
                { "type": "InputNumber", "id": "input-look_y", "name": "look_y", "min": -1.0, "max": 1.0 },
                { "type": "InputNumber", "id": "input-lean", "name": "lean", "min": -1.0, "max": 1.0 },
                { "type": "Event", "id": "landed", "name": "landed" },
                { "type": "Event", "id": "poked", "name": "poked" },
                { "type": "PointerFollow", "name": "gaze", "origin": "eyes",
                  "input_x": "input-look_x", "input_y": "input-look_y",
                  "range_x": 150.0, "range_y": 150.0, "smoothing": 0.12, "active": "always" },
                { "type": "Node", "id": "root", "name": "root", "x": CANVAS.0 / 2.0, "y": CANVAS.1 - 10.0,
                  "children": [
                    { "type": "Node", "id": "torso", "name": "torso", "children": [
                        body_sprite,
                        { "type": "Bone", "id": "hip", "name": "hip", "length": 80.0, "children": [
                            { "type": "Bone", "id": "head", "name": "head", "y": -80.0, "length": 80.0, "children": [
                                { "type": "Node", "id": "eyes", "name": "eyes", "y": -20.0, "children": [
                                    sprite("white_l", "white-texture", &white, -30.0, 0.0, 1),
                                    sprite("white_r", "white-texture", &white, 30.0, 0.0, 1),
                                    { "type": "Node", "id": "pupils", "name": "pupils", "children": [
                                        clipped(sprite("pupil_l", "pupil-texture", &pupil, -30.0, 0.0, 2), "white_l"),
                                        clipped(sprite("pupil_r", "pupil-texture", &pupil, 30.0, 0.0, 2), "white_r")
                                    ] }
                                ] },
                                sprite("mouth", "mouth-texture", &mouth, 0.0, 25.0, 1),
                                { "type": "HitArea", "name": "face", "shape": "polygon", "polygon": circle,
                                  "children": [
                                    { "type": "Listener", "event": "enter", "children": [
                                        { "type": "SetInput", "input": "input-happy", "value": 1.0 } ] },
                                    { "type": "Listener", "event": "exit", "children": [
                                        { "type": "SetInput", "input": "input-happy", "value": 0.0 } ] },
                                    { "type": "Listener", "event": "down", "children": [
                                        { "type": "EmitEvent", "event": "poked" } ] },
                                    { "type": "Listener", "event": "click", "children": [
                                        { "type": "FireTrigger", "input": "input-jump" } ] }
                                  ] }
                            ] }
                        ] }
                    ] }
                  ] }
            ]
        }),
    )?;

    let ease = |key: Value| {
        merge(
            key,
            json!({ "interpolation": "bezier", "bezier_x1": 0.42, "bezier_y1": 0.0, "bezier_x2": 0.58, "bezier_y2": 1.0 }),
        )
    };
    let key = |time: f32, value: f32| json!({ "type": "KeyFloat", "time": time, "value": value });
    let track = |target: &str, property: &str, keys: Vec<Value>| json!({ "type": "Track", "target": target, "property": property, "children": keys });
    let animation = |id: &str, duration: f32, looping: &str, children: Vec<Value>| json!({ "type": "Animation", "id": id, "name": id, "duration": duration, "loop": looping, "children": children });
    let pose = |id: &str, tracks: Vec<(&str, &str, f32)>| {
        animation(
            id,
            0.0,
            "once",
            tracks
                .into_iter()
                .map(|(t, p, v)| track(t, p, vec![key(0.0, v)]))
                .collect(),
        )
    };
    let save =
        |name: &str, value: Value| write_json(&out.join(format!("animations/{name}.json")), &value);

    save(
        "breath",
        animation(
            "breath",
            3.0,
            "loop",
            vec![track(
                "torso",
                "scale_y",
                vec![ease(key(0.0, 1.0)), ease(key(1.5, 1.03)), key(3.0, 1.0)],
            )],
        ),
    )?;
    let squint = |eye: &str| {
        track(
            eye,
            "scale_y",
            vec![ease(key(0.0, 1.0)), ease(key(0.08, 0.1)), key(0.2, 1.0)],
        )
    };
    save(
        "blink",
        animation(
            "blink",
            0.2,
            "once",
            vec![squint("white_l"), squint("white_r")],
        ),
    )?;
    save("eyes-open", animation("eyes-open", 0.0, "once", vec![]))?;
    save(
        "smile",
        animation(
            "smile",
            0.0,
            "once",
            vec![
                json!({ "type": "Track", "target": "mouth", "property": "vertex_offsets",
                         "children": [ { "type": "KeyDeform", "time": 0.0, "offsets": smile } ] }),
            ],
        ),
    )?;
    save("neutral", animation("neutral", 0.0, "once", vec![]))?;
    save("rest", animation("rest", 0.0, "once", vec![]))?;
    let rise = json!({ "interpolation": "bezier", "bezier_x1": 0.2, "bezier_y1": 0.8, "bezier_x2": 0.4, "bezier_y2": 1.0 });
    let fall = json!({ "interpolation": "bezier", "bezier_x1": 0.6, "bezier_y1": 0.0, "bezier_x2": 0.8, "bezier_y2": 0.2 });
    let mut jump = animation(
        "jump",
        0.6,
        "once",
        vec![track(
            "torso",
            "y",
            vec![
                merge(key(0.0, 0.0), rise),
                merge(key(0.3, -40.0), fall),
                key(0.6, 0.0),
            ],
        )],
    );
    jump["children"].as_array_mut().expect("children").push(json!({
        "type": "EventTrack", "children": [ { "type": "KeyEvent", "time": 0.6, "event": "landed" } ] }));
    save("jump", jump)?;
    // Closing the whites (above) closes the eyes: the pupils are clipped to them.
    let gaze_pose =
        |id: &str, x: f32, y: f32| pose(id, vec![("pupils", "x", x), ("pupils", "y", y)]);
    for (id, x, y) in [
        ("gaze-center", 0.0, 0.0),
        ("gaze-left", -10.0, 0.0),
        ("gaze-right", 10.0, 0.0),
        ("gaze-up", 0.0, -9.0),
        ("gaze-down", 0.0, 9.0),
    ] {
        save(id, gaze_pose(id, x, y))?;
    }
    for (id, angle) in [
        ("lean-left", -0.3),
        ("lean-center", 0.0),
        ("lean-right", 0.3),
    ] {
        save(id, pose(id, vec![("head", "rotation", angle)]))?;
    }

    let state = |id: &str, animation: &str, transitions: Vec<Value>| json!({ "type": "AnimationState", "id": id, "name": id, "animation": animation, "children": transitions });
    let to =
        |target: &str, extra: Value| merge(json!({ "type": "Transition", "to": target }), extra);
    let when = |input: &str, op: &str, value: f32| json!({ "type": "Condition", "input": input, "op": op, "value": value });
    let point2 = |animation: &str, x: f32, y: f32| json!({ "type": "BlendPoint2D", "animation": animation, "x": x, "y": y });
    let point1 = |animation: &str, value: f32| json!({ "type": "BlendPoint1D", "animation": animation, "value": value });
    write_json(
        &out.join("state-machines/main.json"),
        &json!({
            "type": "StateMachine", "id": "main", "name": "main",
            "children": [
                { "type": "Layer", "id": "body-layer", "name": "body", "entry": "breathing",
                  "children": [ state("breathing", "breath", vec![]) ] },
                { "type": "Layer", "id": "blink-layer", "name": "blink", "entry": "open",
                  "children": [
                    state("open", "eyes-open", vec![to("closing", json!({ "delay_min": 2.0, "delay_max": 5.0 }))]),
                    state("closing", "blink", vec![to("open", json!({ "exit_time": 1.0 }))]) ] },
                { "type": "Layer", "id": "mood-layer", "name": "mood", "entry": "neutral-state",
                  "children": [
                    state("neutral-state", "neutral", vec![merge(to("happy-state", json!({ "duration": 0.2 })),
                        json!({ "children": [when("input-happy", "eq", 1.0)] }))]),
                    state("happy-state", "smile", vec![merge(to("neutral-state", json!({ "duration": 0.2 })),
                        json!({ "children": [when("input-happy", "eq", 0.0)] }))]) ] },
                { "type": "Layer", "id": "action-layer", "name": "action", "entry": "resting",
                  "children": [
                    state("resting", "rest", vec![merge(to("jumping", json!({})),
                        json!({ "children": [when("input-jump", "triggered", 0.0)] }))]),
                    state("jumping", "jump", vec![to("resting", json!({ "exit_time": 1.0 }))]) ] },
                { "type": "Layer", "id": "lean-layer", "name": "lean", "entry": "leaning",
                  "children": [
                    { "type": "Blend1D", "id": "leaning", "name": "leaning", "input": "input-lean",
                      "children": [ point1("lean-left", -1.0), point1("lean-center", 0.0), point1("lean-right", 1.0) ] } ] },
                { "type": "Layer", "id": "gaze-layer", "name": "gaze", "entry": "looking",
                  "children": [
                    { "type": "Blend2D", "id": "looking", "name": "looking", "input_x": "input-look_x", "input_y": "input-look_y",
                      "children": [ point2("gaze-center", 0.0, 0.0), point2("gaze-left", -1.0, 0.0),
                                    point2("gaze-right", 1.0, 0.0), point2("gaze-up", 0.0, -1.0), point2("gaze-down", 0.0, 1.0) ] } ] }
            ]
        }),
    )?;
    println!("{}: test face", out.display());
    Ok(())
}

fn merge(mut a: Value, b: Value) -> Value {
    if let (Some(a), Value::Object(b)) = (a.as_object_mut(), b) {
        a.extend(b);
    }
    a
}

/// The mesh file's bytes, and inline accessors into it.
#[derive(Default)]
struct Bin {
    bytes: Vec<u8>,
}

impl Bin {
    fn put(&mut self, bytes: Vec<u8>, count: usize, component: &str, dimensions: u32) -> Value {
        while !self.bytes.len().is_multiple_of(4) {
            self.bytes.push(0);
        }
        let offset = self.bytes.len();
        self.bytes.extend(bytes);
        json!({ "file": "meshes/face.bin", "byte_offset": offset, "count": count,
                "component": component, "dimensions": dimensions })
    }
}

fn f32_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

struct Mesh {
    /// Vertex positions, x and y interleaved.
    points: Vec<f32>,
    positions: Value,
    uvs: Value,
    triangles: Value,
    pins: Option<Value>,
}

/// A `columns` x `rows` grid mesh of `w` x `h` pixels: centered, or standing
/// on its bottom edge (with pin weights, feet held) when `standing`.
fn grid(bin: &mut Bin, w: f32, h: f32, columns: u32, rows: u32, standing: bool) -> Mesh {
    let mut points = Vec::new();
    let mut uvs = Vec::new();
    let mut pins = Vec::new();
    for row in 0..=rows {
        for col in 0..=columns {
            let (u, v) = (col as f32 / columns as f32, row as f32 / rows as f32);
            let y = if standing {
                (v - 1.0) * h
            } else {
                (v - 0.5) * h
            };
            points.extend([(u - 0.5) * w, y]);
            uvs.extend([u, v]);
            pins.push(v.powf(2.0).max(0.15));
        }
    }
    let stride = (columns + 1) as u16;
    let mut triangles: Vec<u16> = Vec::new();
    for row in 0..rows as u16 {
        for col in 0..columns as u16 {
            let i = row * stride + col;
            triangles.extend([i, i + 1, i + stride, i + 1, i + stride + 1, i + stride]);
        }
    }
    let count = points.len() / 2;
    Mesh {
        positions: bin.put(f32_bytes(&points), count, "f32", 2),
        uvs: bin.put(f32_bytes(&uvs), count, "f32", 2),
        triangles: bin.put(
            triangles.iter().flat_map(|i| i.to_le_bytes()).collect(),
            triangles.len(),
            "u16",
            1,
        ),
        pins: standing.then(|| bin.put(f32_bytes(&pins), count, "f32", 1)),
        points,
    }
}

/// An anti-aliased filled ellipse with an outline, as a PNG.
fn disc(path: &Path, w: u32, h: u32, fill: [u8; 3], outline: [u8; 3]) -> Result<()> {
    let (rx, ry) = (w as f32 / 2.0 - 1.0, h as f32 / 2.0 - 1.0);
    let image = image::RgbaImage::from_fn(w, h, |x, y| {
        let (dx, dy) = (
            (x as f32 + 0.5 - w as f32 / 2.0) / rx,
            (y as f32 + 0.5 - h as f32 / 2.0) / ry,
        );
        // Signed distance in pixels, approximately, from the ellipse's edge.
        let d = ((dx * dx + dy * dy).sqrt() - 1.0) * rx.min(ry);
        let alpha = (0.5 - d).clamp(0.0, 1.0);
        let color = if d > -4.0 { outline } else { fill };
        image::Rgba([color[0], color[1], color[2], (alpha * 255.0) as u8])
    });
    image.save(path)?;
    Ok(())
}

/// An anti-aliased rounded bar, as a PNG.
fn pill(path: &Path, w: u32, h: u32, color: [u8; 3]) -> Result<()> {
    let r = h as f32 / 2.0 - 0.5;
    let image = image::RgbaImage::from_fn(w, h, |x, y| {
        let px = (x as f32 + 0.5).clamp(r + 0.5, w as f32 - r - 0.5);
        let d =
            ((x as f32 + 0.5 - px).powi(2) + (y as f32 + 0.5 - h as f32 / 2.0).powi(2)).sqrt() - r;
        image::Rgba([
            color[0],
            color[1],
            color[2],
            ((0.5 - d).clamp(0.0, 1.0) * 255.0) as u8,
        ])
    });
    image.save(path)?;
    Ok(())
}
