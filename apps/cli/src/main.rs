//! `orie`: command-line tools for orie characters.
//!
//! - `orie export <dir> <out.orie>`: compile a character directory into the
//!   runtime file, then read it back to prove it loads.
//! - `orie make-sample <out-dir> <image.png>`: write the sample robot
//!   character (a grid mesh over one image, breathing, swaying when its host
//!   window moves) as a character directory.
//! - `orie make-face <out-dir>`: write a test character drawn from shapes that
//!   exercises inputs, transitions, blends and events.

// The test face is one large `json!` tree.
#![recursion_limit = "256"]

mod face;

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::json;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["export", dir, out] => export(Path::new(dir), Path::new(out)),
        ["make-sample", out, image] => make_sample(Path::new(out), Path::new(image)),
        ["make-face", out] => face::make_face(Path::new(out)),
        _ => bail!(
            "usage: orie export <dir> <out.orie> | orie make-sample <out-dir> <image.png> | orie make-face <out-dir>"
        ),
    }
}

fn export(dir: &Path, out: &Path) -> Result<()> {
    let document =
        orie_format::dir::load(dir).with_context(|| format!("loading {}", dir.display()))?;
    let bytes = orie_format::orie_file::write(&document)?;
    let read_back =
        orie_format::orie_file::read(&bytes).context("reading the written file back")?;
    if read_back != document.without_editor_data() {
        bail!("the written file does not read back to the same character");
    }
    std::fs::write(out, &bytes).with_context(|| format!("writing {}", out.display()))?;
    println!(
        "{}: {} objects, {} textures, {} bytes",
        out.display(),
        document.objects.len(),
        document.textures.len(),
        bytes.len()
    );
    Ok(())
}

/// Grid resolution of the sample mesh.
const COLUMNS: u32 = 6;
const ROWS: u32 = 8;

fn make_sample(out: &Path, image: &Path) -> Result<()> {
    let (width, height) = png_size(image)?;
    let (w, h) = (width as f32, height as f32);
    for sub in ["meshes", "textures", "animations", "state-machines"] {
        std::fs::create_dir_all(out.join(sub))?;
    }
    std::fs::copy(image, out.join("textures/robot.png"))?;

    // The sprite's origin is at its feet, centered: x in [-w/2, w/2], y in [-h, 0].
    let mut positions = Vec::new();
    let mut uvs = Vec::new();
    let mut pins = Vec::new();
    for row in 0..=ROWS {
        for col in 0..=COLUMNS {
            let (u, v) = (col as f32 / COLUMNS as f32, row as f32 / ROWS as f32);
            positions.extend([(u - 0.5) * w, (v - 1.0) * h]);
            uvs.extend([u, v]);
            // Feet pinned, head free to sway but always pulled back a little.
            pins.push(v.powf(1.5).max(0.1));
        }
    }
    let mut triangles: Vec<u16> = Vec::new();
    let stride = (COLUMNS + 1) as u16;
    for row in 0..ROWS as u16 {
        for col in 0..COLUMNS as u16 {
            let i = row * stride + col;
            triangles.extend([i, i + 1, i + stride, i + 1, i + stride + 1, i + stride]);
        }
    }

    let mut bin = Vec::new();
    let mut put = |bytes: Vec<u8>| -> u64 {
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let offset = bin.len() as u64;
        bin.extend(bytes);
        offset
    };
    let f32s = |v: &[f32]| v.iter().flat_map(|f| f.to_le_bytes()).collect::<Vec<u8>>();
    let vertex_count = positions.len() / 2;
    let positions_at = put(f32s(&positions));
    let uvs_at = put(f32s(&uvs));
    let pins_at = put(f32s(&pins));
    let triangles_at = put(triangles.iter().flat_map(|i| i.to_le_bytes()).collect());
    std::fs::write(out.join("meshes/body.bin"), &bin)?;
    let accessor = |offset: u64, count: usize, component: &str, dimensions: u32| {
        json!({ "file": "meshes/body.bin", "byte_offset": offset, "count": count,
                "component": component, "dimensions": dimensions })
    };

    let canvas = (w + 64.0, h + 64.0);
    write_json(
        &out.join("orie.json"),
        &json!({
            "format": 1,
            "name": "Robot",
            "author": "Kenney (kenney.nl), rigged by orie make-sample",
            "license": "CC0-1.0",
            "rig": "rig.json",
            "files": ["animations/breath.json", "state-machines/main.json"],
        }),
    )?;
    write_json(
        &out.join("rig.json"),
        &json!({
            "type": "Character", "id": "character", "name": "robot",
            "width": canvas.0, "height": canvas.1, "origin_x": 0.5, "origin_y": 1.0,
            "children": [
                { "type": "Texture", "id": "robot-texture", "name": "robot", "source": "textures/robot.png" },
                { "type": "Node", "id": "root", "name": "root", "x": canvas.0 / 2.0, "y": canvas.1 - 16.0,
                  "children": [
                    { "type": "Sprite", "id": "body", "name": "body", "texture": "robot-texture",
                      "positions": accessor(positions_at, vertex_count, "f32", 2),
                      "uvs": accessor(uvs_at, vertex_count, "f32", 2),
                      "triangles": accessor(triangles_at, triangles.len(), "u16", 1),
                      "children": [
                        { "type": "SoftBody", "name": "sway",
                          "pin_weights": accessor(pins_at, vertex_count, "f32", 1),
                          "stiffness": 0.6, "damping": 0.985, "iterations": 6,
                          "anchor_stiffness": 14.0, "gravity_scale": 0.0, "inertia_scale": 1.0 }
                      ] }
                  ] }
            ]
        }),
    )?;
    let key = |time: f32, value: f32, ease: bool| {
        if ease {
            json!({ "type": "KeyFloat", "time": time, "value": value, "interpolation": "bezier",
                    "bezier_x1": 0.42, "bezier_y1": 0.0, "bezier_x2": 0.58, "bezier_y2": 1.0 })
        } else {
            json!({ "type": "KeyFloat", "time": time, "value": value })
        }
    };
    write_json(
        &out.join("animations/breath.json"),
        &json!({
            "type": "Animation", "id": "breath", "name": "breath", "duration": 3.2, "loop": "loop",
            "children": [
                { "type": "Track", "target": "body", "property": "scale_y",
                  "children": [key(0.0, 1.0, true), key(1.6, 1.03, true), key(3.2, 1.0, false)] },
                { "type": "Track", "target": "body", "property": "scale_x",
                  "children": [key(0.0, 1.0, true), key(1.6, 0.99, true), key(3.2, 1.0, false)] }
            ]
        }),
    )?;
    write_json(
        &out.join("state-machines/main.json"),
        &json!({
            "type": "StateMachine", "id": "main", "name": "main",
            "children": [
                { "type": "Layer", "id": "base", "name": "base", "entry": "idle",
                  "children": [ { "type": "AnimationState", "id": "idle", "name": "idle", "animation": "breath" } ] }
            ]
        }),
    )?;
    println!("{}: sample robot ({vertex_count} vertices)", out.display());
    Ok(())
}

fn png_size(path: &Path) -> Result<(u32, u32)> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    if bytes.len() < 24 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        bail!("{} is not a PNG", path.display());
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into()?);
    let height = u32::from_be_bytes(bytes[20..24].try_into()?);
    Ok((width, height))
}

fn write_json(path: &Path, value: &serde_json::Value) -> Result<()> {
    std::fs::write(path, serde_json::to_string_pretty(value)? + "\n")
        .with_context(|| format!("writing {}", path.display()))
}
