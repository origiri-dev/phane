//! Animation timeline helpers: listing animations, sampling keys for edit
//! overlays, recording `KeyFloat` / `KeyDeform` keyframes, and updating
//! interpolation.

use glam::Vec2;
use orie_format::{
    AccessorData, Animation, Interpolation, KeyDeform, KeyFloat, KeyFrame, Kind, LoopMode,
    Project, ProjectNode, SplitFile, Sprite, Track,
};

const KEY_TIME_EPS: f32 = 1e-3;

#[derive(Debug, Clone, PartialEq)]
pub struct AnimationEntry {
    pub file_index: usize,
    pub runtime_index: usize,
    pub name: String,
    pub duration: f32,
    pub loop_mode: LoopMode,
    pub fps: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct KeyMarker {
    pub key_index: usize,
    pub time: f32,
    pub fraction: f32,
    pub interpolation: Interpolation,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrackRow {
    pub track_index: usize,
    pub label: String,
    pub is_deform: bool,
    pub keys: Vec<KeyMarker>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SelectedKeyInfo {
    pub track_index: usize,
    pub key_index: usize,
    pub track_label: String,
    pub time: f32,
    pub interpolation: Interpolation,
    pub float_value: Option<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TimelineSnapshot {
    pub animations: Vec<AnimationEntry>,
    pub active_index: Option<usize>,
    pub active_runtime_index: Option<usize>,
    pub duration: f32,
    pub loop_mode: LoopMode,
    pub fps: f32,
    pub playhead: f32,
    pub playing: bool,
    pub auto_key: bool,
    pub deform_mode: bool,
    pub tracks: Vec<TrackRow>,
    pub selected_key: Option<SelectedKeyInfo>,
}

/// Lists all split-file animations in `project.files`, together with their
/// runtime animation index (counting any rig-embedded animations first).
pub fn list_animations(project: &Project) -> Vec<AnimationEntry> {
    let mut runtime_index = count_animations(&project.rig);
    let mut out = Vec::new();
    for (file_index, split) in project.files.iter().enumerate() {
        if let Kind::Animation(anim) = &split.root.kind {
            let name = if !split.root.name.is_empty() {
                split.root.name.clone()
            } else if !split.root.id.is_empty() {
                split.root.id.clone()
            } else {
                split.path.clone()
            };
            out.push(AnimationEntry {
                file_index,
                runtime_index,
                name,
                duration: anim.duration,
                loop_mode: anim.loop_mode,
                fps: anim.fps,
            });
        }
        runtime_index += count_animations(&split.root);
    }
    out
}

fn count_animations(node: &ProjectNode) -> usize {
    let self_count = usize::from(matches!(node.kind, Kind::Animation(_)));
    self_count + node.children.iter().map(count_animations).sum::<usize>()
}

/// Builds the UI-ready track rows for an animation root node.
pub fn track_rows(anim_node: &ProjectNode, duration: f32) -> Vec<TrackRow> {
    let span = duration.max(0.001);
    let mut rows = Vec::new();
    for (track_index, child) in anim_node.children.iter().enumerate() {
        if !matches!(child.kind, Kind::Track(_)) {
            continue;
        }
        let target = child.get_ref(Track::KEY_TARGET).unwrap_or("?");
        let prop = child.get_property_name(Track::KEY_PROPERTY).unwrap_or("?");
        let is_deform = prop == "vertex_offsets";
        let mut keys = Vec::new();
        for (key_index, key_node) in child.children.iter().enumerate() {
            let kf = match &key_node.kind {
                Kind::KeyFloat(k) => Some(&k.key),
                Kind::KeyDeform(k) => Some(&k.key),
                _ => None,
            };
            if let Some(kf) = kf {
                keys.push(KeyMarker {
                    key_index,
                    time: kf.time,
                    fraction: (kf.time / span).clamp(0.0, 1.0),
                    interpolation: kf.interpolation,
                });
            }
        }
        rows.push(TrackRow {
            track_index,
            label: format!("{target} · {prop}"),
            is_deform,
            keys,
        });
    }
    rows
}

pub fn selected_key_info(
    anim_node: &ProjectNode,
    track_index: usize,
    key_index: usize,
) -> Option<SelectedKeyInfo> {
    let track = anim_node.children.get(track_index)?;
    if !matches!(track.kind, Kind::Track(_)) {
        return None;
    }
    let key_node = track.children.get(key_index)?;
    let target = track.get_ref(Track::KEY_TARGET).unwrap_or("?");
    let prop = track.get_property_name(Track::KEY_PROPERTY).unwrap_or("?");
    let (kf, float_value) = match &key_node.kind {
        Kind::KeyFloat(k) => (&k.key, Some(k.value)),
        Kind::KeyDeform(k) => (&k.key, None),
        _ => return None,
    };
    Some(SelectedKeyInfo {
        track_index,
        key_index,
        track_label: format!("{target} · {prop}"),
        time: kf.time,
        interpolation: kf.interpolation,
        float_value,
    })
}

/// Creates a new split animation file with a unique path and ID.
pub fn make_new_animation(project: &Project, base_name: &str) -> SplitFile {
    let id = project.generate_id(base_name);
    let mut path = format!("animations/{id}.json");
    let mut n = 1u64;
    while project.files.iter().any(|f| f.path == path) {
        path = format!("animations/{id}-{n}.json");
        n += 1;
    }
    let root = ProjectNode::new(
        &id,
        &id,
        Kind::Animation(Animation {
            duration: 2.0,
            loop_mode: LoopMode::Loop,
            fps: 60.0,
        }),
    );
    SplitFile { path, root }
}

/// Inserts or updates a `KeyFloat` on `anim_node` for `(target_id, property_name)` at `time`.
pub fn upsert_float_key(
    anim_node: &mut ProjectNode,
    target_id: &str,
    property_name: &str,
    time: f32,
    value: f32,
) -> (usize, usize) {
    let time = time.max(0.0);
    let track_index = find_or_create_track(anim_node, target_id, property_name);
    let track = &mut anim_node.children[track_index];

    if let Some(existing) = track.children.iter().position(|k| match &k.kind {
        Kind::KeyFloat(kf) => (kf.key.time - time).abs() <= KEY_TIME_EPS,
        _ => false,
    }) {
        if let Kind::KeyFloat(kf) = &mut track.children[existing].kind {
            kf.value = value;
        }
        return (track_index, existing);
    }

    let key = ProjectNode::new(
        "",
        "",
        Kind::KeyFloat(KeyFloat {
            key: KeyFrame {
                time,
                interpolation: Interpolation::Linear,
                ..KeyFrame::default()
            },
            value,
        }),
    );
    let insert_at = track
        .children
        .iter()
        .position(|k| key_time(k).is_some_and(|t| t > time))
        .unwrap_or(track.children.len());
    track.children.insert(insert_at, key);
    (track_index, insert_at)
}

/// Inserts or updates a `KeyDeform` offset array on `anim_node` for `sprite_id` at `time`.
pub fn upsert_deform_key(
    anim_node: &mut ProjectNode,
    sprite_id: &str,
    bin_file: &str,
    time: f32,
    offsets: &[Vec2],
) -> (usize, usize) {
    let time = time.max(0.0);
    let track_index = find_or_create_track(anim_node, sprite_id, "vertex_offsets");
    let track = &mut anim_node.children[track_index];

    if let Some(existing) = track.children.iter().position(|k| match &k.kind {
        Kind::KeyDeform(kd) => (kd.key.time - time).abs() <= KEY_TIME_EPS,
        _ => false,
    }) {
        track.children[existing].set_accessor(
            KeyDeform::KEY_OFFSETS,
            AccessorData::from_vec2(bin_file, offsets),
        );
        return (track_index, existing);
    }

    let mut key = ProjectNode::new(
        "",
        "",
        Kind::KeyDeform(KeyDeform {
            key: KeyFrame {
                time,
                interpolation: Interpolation::Linear,
                ..KeyFrame::default()
            },
            offsets: u32::MAX,
        }),
    );
    key.set_accessor(
        KeyDeform::KEY_OFFSETS,
        AccessorData::from_vec2(bin_file, offsets),
    );
    let insert_at = track
        .children
        .iter()
        .position(|k| key_time(k).is_some_and(|t| t > time))
        .unwrap_or(track.children.len());
    track.children.insert(insert_at, key);
    (track_index, insert_at)
}

/// Evaluates the vertex offsets for `sprite_id` at `time` from `anim_node` (linear/hold
/// preview for edit-mode vertex handles).
pub fn sample_deform_offsets(
    anim_node: &ProjectNode,
    sprite_id: &str,
    vertex_count: usize,
    time: f32,
) -> Vec<Vec2> {
    let mut out = vec![Vec2::ZERO; vertex_count];
    let Some(track) = anim_node.children.iter().find(|c| {
        matches!(c.kind, Kind::Track(_))
            && c.get_ref(Track::KEY_TARGET) == Some(sprite_id)
            && c.get_property_name(Track::KEY_PROPERTY) == Some("vertex_offsets")
    }) else {
        return out;
    };

    let keys: Vec<(f32, Interpolation, Vec<Vec2>)> = track
        .children
        .iter()
        .filter_map(|k| match &k.kind {
            Kind::KeyDeform(kd) => {
                let offs = k.get_accessor(KeyDeform::KEY_OFFSETS)?.as_vec2();
                (offs.len() == vertex_count).then_some((kd.key.time, kd.key.interpolation, offs))
            }
            _ => None,
        })
        .collect();
    if keys.is_empty() {
        return out;
    }
    if time <= keys[0].0 || keys.len() == 1 {
        return keys[0].2.clone();
    }
    let last = &keys[keys.len() - 1];
    if time >= last.0 {
        return last.2.clone();
    }
    for pair in keys.windows(2) {
        let (t0, interp, a) = &pair[0];
        let (t1, _, b) = &pair[1];
        if time >= *t0 && time <= *t1 {
            if *interp == Interpolation::Hold || (t1 - t0).abs() < 1e-6 {
                return a.clone();
            }
            let f = ((time - t0) / (t1 - t0)).clamp(0.0, 1.0);
            for ((dst, va), vb) in out.iter_mut().zip(a).zip(b) {
                *dst = va.lerp(*vb, f);
            }
            return out;
        }
    }
    out
}

/// Evaluates a float property track for `(target_id, property_name)` at `time` if present.
pub fn sample_float_track(
    anim_node: &ProjectNode,
    target_id: &str,
    property_name: &str,
    time: f32,
) -> Option<f32> {
    let track = anim_node.children.iter().find(|c| {
        matches!(c.kind, Kind::Track(_))
            && c.get_ref(Track::KEY_TARGET) == Some(target_id)
            && c.get_property_name(Track::KEY_PROPERTY) == Some(property_name)
    })?;
    let keys: Vec<(f32, Interpolation, f32)> = track
        .children
        .iter()
        .filter_map(|k| match &k.kind {
            Kind::KeyFloat(kf) => Some((kf.key.time, kf.key.interpolation, kf.value)),
            _ => None,
        })
        .collect();
    if keys.is_empty() {
        return None;
    }
    if time <= keys[0].0 || keys.len() == 1 {
        return Some(keys[0].2);
    }
    let last = keys[keys.len() - 1];
    if time >= last.0 {
        return Some(last.2);
    }
    for pair in keys.windows(2) {
        let (t0, interp, v0) = pair[0];
        let (t1, _, v1) = pair[1];
        if time >= t0 && time <= t1 {
            if interp == Interpolation::Hold || (t1 - t0).abs() < 1e-6 {
                return Some(v0);
            }
            let f = ((time - t0) / (t1 - t0)).clamp(0.0, 1.0);
            return Some(v0 + (v1 - v0) * f);
        }
    }
    Some(last.2)
}

/// Ensures a sprite's `KeyDeform` tracks stay in sync if a sprite is subdivided.
pub fn resize_deform_tracks(project: &mut Project, sprite_id: &str, new_vertex_count: usize) {
    if sprite_id.is_empty() {
        return;
    }
    let zeros = vec![Vec2::ZERO; new_vertex_count];
    for split in &mut project.files {
        if !matches!(split.root.kind, Kind::Animation(_)) {
            continue;
        }
        for track in &mut split.root.children {
            if matches!(track.kind, Kind::Track(_))
                && track.get_ref(Track::KEY_TARGET) == Some(sprite_id)
                && track.get_property_name(Track::KEY_PROPERTY) == Some("vertex_offsets")
            {
                for key in &mut track.children {
                    if let Some(acc) = key.get_accessor(KeyDeform::KEY_OFFSETS) {
                        let bin_file = acc.file.clone();
                        key.set_accessor(
                            KeyDeform::KEY_OFFSETS,
                            AccessorData::from_vec2(bin_file, &zeros),
                        );
                    }
                }
            }
        }
    }
}

pub fn set_key_interpolation(
    anim_node: &mut ProjectNode,
    track_index: usize,
    key_index: usize,
    interpolation: Interpolation,
) -> bool {
    let Some(track) = anim_node.children.get_mut(track_index) else {
        return false;
    };
    let Some(key_node) = track.children.get_mut(key_index) else {
        return false;
    };
    let kf = match &mut key_node.kind {
        Kind::KeyFloat(k) => &mut k.key,
        Kind::KeyDeform(k) => &mut k.key,
        _ => return false,
    };
    if kf.interpolation == interpolation {
        return false;
    }
    kf.interpolation = interpolation;
    if interpolation == Interpolation::Bezier
        && kf.bezier_x1 == 0.0
        && kf.bezier_y1 == 0.0
        && kf.bezier_x2 == 1.0
        && kf.bezier_y2 == 1.0
    {
        // Smooth ease-in-out preset when switching to Bezier.
        kf.bezier_x1 = 0.42;
        kf.bezier_y1 = 0.0;
        kf.bezier_x2 = 0.58;
        kf.bezier_y2 = 1.0;
    }
    true
}

pub fn delete_key(anim_node: &mut ProjectNode, track_index: usize, key_index: usize) -> bool {
    let Some(track) = anim_node.children.get_mut(track_index) else {
        return false;
    };
    if key_index >= track.children.len() {
        return false;
    }
    track.children.remove(key_index);
    if track.children.is_empty() {
        anim_node.children.remove(track_index);
    }
    true
}

/// Ensures the sprite node has an explicit ID and returns `(id, bin_file)`.
pub fn sprite_bin_file(sprite: &ProjectNode) -> String {
    sprite
        .get_accessor(Sprite::KEY_POSITIONS)
        .map(|a| a.file.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("meshes/{}.bin", sprite.id))
}

fn find_or_create_track(anim_node: &mut ProjectNode, target_id: &str, property_name: &str) -> usize {
    if let Some(idx) = anim_node.children.iter().position(|c| {
        matches!(c.kind, Kind::Track(_))
            && c.get_ref(Track::KEY_TARGET) == Some(target_id)
            && c.get_property_name(Track::KEY_PROPERTY) == Some(property_name)
    }) {
        return idx;
    }
    let mut track = ProjectNode::new("", "", Kind::Track(Track::default()));
    track.set_ref(Track::KEY_TARGET, target_id);
    track.set_property_name(Track::KEY_PROPERTY, property_name);
    let idx = anim_node.children.len();
    anim_node.children.push(track);
    idx
}

fn key_time(node: &ProjectNode) -> Option<f32> {
    match &node.kind {
        Kind::KeyFloat(k) => Some(k.key.time),
        Kind::KeyDeform(k) => Some(k.key.time),
        Kind::KeyEvent(k) => Some(k.key.time),
        _ => None,
    }
}
