//! Animations of a [`Project`]: finding them, sampling them, and keeping
//! their tracks in step with `origiri-keyframes`, which edits the keys.
//!
//! The project's nodes are the only copy of the keys. [`groups`] shows an
//! animation to the key frame editor, [`apply_edit`] writes an edit back.
//! Values between keys come from `phane_runtime::curve`, the evaluator the
//! character plays with, so a pose is the same while editing and playing.

use std::collections::HashMap;

use glam::Vec2;
use phane_format::{
    AccessorData, Animation, EventTrack, HandleMode, Interpolation, KeyDeform, KeyEvent, KeyFloat,
    KeyFrame, Kind, LoopMode, NodeProps, Project, ProjectNode, SplitFile, Shape, Sprite, Track,
};
use phane_runtime::curve::{DeformCurve, FloatCurve};
use origiri_keyframes as keyframes;

/// The property a deform track animates.
const VERTEX_OFFSETS: &str = "vertex_offsets";

#[derive(Debug, Clone, PartialEq)]
pub struct AnimationEntry {
    pub file_index: usize,
    pub runtime_index: usize,
    pub name: String,
    pub duration: f32,
    pub loop_mode: LoopMode,
    pub fps: f32,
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

/// The `.bin` file a drawn object's points are kept in.
pub fn points_bin_file(node: &ProjectNode) -> String {
    node.get_accessor(Sprite::KEY_POSITIONS)
        .or_else(|| node.get_accessor(Shape::KEY_POINTS))
        .map(|a| a.file.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("meshes/{}.bin", node.id))
}

// ----- sampling ------------------------------------------------------------

/// The curves of one animation.
#[derive(Debug, Default)]
pub struct Curves {
    /// By target ID, then property name.
    numbers: HashMap<String, HashMap<String, FloatCurve>>,
    /// By sprite ID.
    deforms: HashMap<String, DeformCurve>,
}

impl Curves {
    pub fn new(animation: &ProjectNode) -> Self {
        let mut curves = Self::default();
        for track in &animation.children {
            let Some((target, property)) = track_target(track) else {
                continue;
            };
            if property == VERTEX_OFFSETS {
                curves
                    .deforms
                    .insert(target.to_string(), deform_curve(track));
            } else {
                curves
                    .numbers
                    .entry(target.to_string())
                    .or_default()
                    .insert(property.to_string(), float_curve(track));
            }
        }
        curves
    }

    /// Replaces the properties of `target` that are animated with their
    /// values at `time`.
    pub fn pose(&self, target: &str, time: f32, props: &mut NodeProps) {
        let Some(curves) = self.numbers.get(target) else {
            return;
        };
        for (name, value) in transform_props(props) {
            if let Some(sample) = curves.get(name).and_then(|c| c.sample(time)) {
                *value = sample;
            }
        }
    }

    /// The offset of each vertex of `sprite` at `time`.
    pub fn deform(&self, sprite: &str, vertex_count: usize, time: f32) -> Vec<Vec2> {
        let mut out = vec![Vec2::ZERO; vertex_count];
        if let Some(curve) = self.deforms.get(sprite) {
            curve.accumulate(time, 1.0, &mut out);
        }
        out
    }
}

/// The properties a node's transform is keyed as, by their names in tracks.
pub fn transform_props(props: &mut NodeProps) -> [(&'static str, &mut f32); 6] {
    [
        ("x", &mut props.x),
        ("y", &mut props.y),
        ("rotation", &mut props.rotation),
        ("scale_x", &mut props.scale_x),
        ("scale_y", &mut props.scale_y),
        ("opacity", &mut props.opacity),
    ]
}

fn float_curve(track: &ProjectNode) -> FloatCurve {
    FloatCurve::new(track.children.iter().filter_map(|k| match k.kind {
        Kind::KeyFloat(key) => Some(key),
        _ => None,
    }))
}

fn deform_curve(track: &ProjectNode) -> DeformCurve {
    DeformCurve::new(track.children.iter().filter_map(|k| match &k.kind {
        Kind::KeyDeform(key) => Some((
            key.clone(),
            k.get_accessor(KeyDeform::KEY_OFFSETS)?.as_vec2(),
        )),
        _ => None,
    }))
}

// ----- the project's tracks as the key frame editor sees them ---------------

/// The object and property a `Track` animates.
fn track_target(track: &ProjectNode) -> Option<(&str, &str)> {
    matches!(track.kind, Kind::Track(_)).then(|| {
        (
            track.get_ref(Track::KEY_TARGET).unwrap_or_default(),
            track
                .get_property_name(Track::KEY_PROPERTY)
                .unwrap_or_default(),
        )
    })
}

/// The tracks of an animation, grouped by the object they animate; event
/// tracks come last.
pub fn groups(project: &Project, animation: &ProjectNode) -> Vec<keyframes::Group> {
    let mut groups: Vec<keyframes::Group> = Vec::new();
    let mut events = Vec::new();
    for node in &animation.children {
        let Some(track) = editor_track(node) else {
            continue;
        };
        let Some((target, _)) = track_target(node) else {
            events.push(track);
            continue;
        };
        match groups.iter_mut().find(|g| g.id == target) {
            Some(group) => group.tracks.push(track),
            None => groups.push(keyframes::Group {
                id: target.to_string(),
                label: project
                    .find(target)
                    .map(|n| &n.name)
                    .filter(|name| !name.is_empty())
                    .map_or_else(|| target.to_string(), Clone::clone),
                tracks: vec![track],
            }),
        }
    }
    if !events.is_empty() {
        groups.push(keyframes::Group {
            // Not an ID an object can have.
            id: String::new(),
            label: "Events".into(),
            tracks: events,
        });
    }
    groups
}

fn editor_track(node: &ProjectNode) -> Option<keyframes::Track> {
    let (label, kind, color) = match (&node.kind, track_target(node)) {
        (Kind::EventTrack(_), _) => ("Events", keyframes::TrackKind::Event, 0),
        (_, Some((_, VERTEX_OFFSETS))) => ("Deform", keyframes::TrackKind::Progress, 3),
        (_, Some((_, property))) => {
            let (label, color) = match property {
                "x" => ("X", 1),
                "y" => ("Y", 2),
                "rotation" => ("Rotation (°)", 3),
                "scale_x" => ("Scale X", 1),
                "scale_y" => ("Scale Y", 2),
                "opacity" => ("Opacity", 0),
                other => (other, 0),
            };
            (label, keyframes::TrackKind::Number, color)
        }
        _ => return None,
    };
    Some(keyframes::Track {
        id: node.id.clone(),
        label: label.to_string(),
        kind,
        color,
        keys: editor_keys(node),
    })
}

/// What a stored value is multiplied by to be shown: angles are stored in
/// radians and read in degrees.
fn shown_scale(track: &ProjectNode) -> f64 {
    match track_target(track) {
        Some((_, "rotation")) => 1f64.to_degrees(),
        _ => 1.0,
    }
}

fn editor_keys(track: &ProjectNode) -> Vec<keyframes::Key> {
    let scale = shown_scale(track);
    let mut keys: Vec<keyframes::Key> = Vec::new();
    // The curve of the segment before, with the length it had to assume.
    let mut eases: Vec<[f64; 4]> = Vec::new();
    for node in &track.children {
        let mut key = keyframes::Key::new(&node.id, 0.0, 0.0);
        match &node.kind {
            Kind::KeyFloat(k) => {
                key.time = k.key.time.into();
                key.value = f64::from(k.value) * scale;
                key.interpolation = shown_interpolation(k.interpolation);
                key.handles = match k.handles {
                    HandleMode::Auto => keyframes::HandleMode::Auto,
                    HandleMode::Aligned => keyframes::HandleMode::Aligned,
                    HandleMode::Free => keyframes::HandleMode::Free,
                };
                key.handle_in = keyframes::Handle {
                    time: k.in_time.into(),
                    value: f64::from(k.in_value) * scale,
                };
                key.handle_out = keyframes::Handle {
                    time: k.out_time.into(),
                    value: f64::from(k.out_value) * scale,
                };
            }
            Kind::KeyDeform(k) => {
                key.time = k.key.time.into();
                key.value = keys.len() as f64;
                key.interpolation = shown_interpolation(k.interpolation);
                key.handles = keyframes::HandleMode::Free;
                eases.push([k.ease_x1, k.ease_y1, k.ease_x2, k.ease_y2].map(f64::from));
            }
            Kind::KeyEvent(k) => key.time = k.key.time.into(),
            _ => continue,
        }
        keys.push(key);
    }
    // Progress curves, as handles over each segment.
    for (n, [x1, y1, x2, y2]) in eases.into_iter().enumerate() {
        if n + 1 < keys.len() {
            let dt = keys[n + 1].time - keys[n].time;
            keys[n].handle_out = keyframes::Handle {
                time: x1 * dt,
                value: y1,
            };
            keys[n + 1].handle_in = keyframes::Handle {
                time: (x2 - 1.0) * dt,
                value: y2 - 1.0,
            };
        }
    }
    keys
}

fn shown_interpolation(interpolation: Interpolation) -> keyframes::Interpolation {
    match interpolation {
        Interpolation::Hold => keyframes::Interpolation::Hold,
        Interpolation::Linear => keyframes::Interpolation::Linear,
        Interpolation::Bezier => keyframes::Interpolation::Bezier,
    }
}

fn stored_interpolation(interpolation: keyframes::Interpolation) -> Interpolation {
    match interpolation {
        keyframes::Interpolation::Hold => Interpolation::Hold,
        keyframes::Interpolation::Linear => Interpolation::Linear,
        keyframes::Interpolation::Bezier => Interpolation::Bezier,
    }
}

/// Makes a track's keys what an edit says: moved, reordered or removed. A
/// track without keys left is removed too.
pub fn apply_edit(animation: &mut ProjectNode, edit: &keyframes::TrackEdit) {
    let Some(at) = animation.children.iter().position(|t| t.id == edit.track) else {
        return;
    };
    write_keys(&mut animation.children[at], &edit.keys);
    if animation.children[at].children.is_empty() {
        animation.children.remove(at);
    }
}

fn write_keys(track: &mut ProjectNode, keys: &[keyframes::Key]) {
    let scale = shown_scale(track);
    let shown = editor_keys(track);
    let mut nodes = std::mem::take(&mut track.children);
    for (n, key) in keys.iter().enumerate() {
        let Some(at) = nodes.iter().position(|node| node.id == key.id) else {
            continue;
        };
        let mut node = nodes.remove(at);
        let next = keys.get(n + 1);
        // A key that did not change keeps its exact numbers; converting them
        // back and forth would touch files the user did not.
        let unchanged = shown.iter().position(|k| k == key).is_some_and(|at| {
            let after = |keys: &[keyframes::Key], n: usize| keys.get(n + 1).cloned();
            !matches!(node.kind, Kind::KeyDeform(_)) || after(&shown, at) == next.cloned()
        });
        if !unchanged {
            write_key(&mut node.kind, key, next, scale);
        }
        track.children.push(node);
    }
    // What is left is deleted, except nodes this version does not know.
    nodes.retain(|n| matches!(n.kind, Kind::Unknown(_)));
    track.children.append(&mut nodes);
}

fn write_key(kind: &mut Kind, key: &keyframes::Key, next: Option<&keyframes::Key>, scale: f64) {
    let time = KeyFrame {
        time: key.time as f32,
    };
    match kind {
        Kind::KeyFloat(k) => {
            *k = KeyFloat {
                key: time,
                value: (key.value / scale) as f32,
                interpolation: stored_interpolation(key.interpolation),
                in_time: key.handle_in.time as f32,
                in_value: (key.handle_in.value / scale) as f32,
                out_time: key.handle_out.time as f32,
                out_value: (key.handle_out.value / scale) as f32,
                handles: match key.handles {
                    keyframes::HandleMode::Auto => HandleMode::Auto,
                    keyframes::HandleMode::Aligned => HandleMode::Aligned,
                    keyframes::HandleMode::Free => HandleMode::Free,
                },
            };
        }
        Kind::KeyDeform(k) => {
            k.key = time;
            k.interpolation = stored_interpolation(key.interpolation);
            // The last key keeps the curve it had: another key may follow.
            if let Some(next) = next.filter(|next| next.time > key.time) {
                let dt = next.time - key.time;
                k.ease_x1 = (key.handle_out.time / dt) as f32;
                k.ease_y1 = key.handle_out.value as f32;
                k.ease_x2 = (1.0 + next.handle_in.time / dt) as f32;
                k.ease_y2 = (1.0 + next.handle_in.value) as f32;
            }
        }
        Kind::KeyEvent(k) => k.key = time,
        _ => {}
    }
}

/// Recomputes what depends on neighbors after keys were added here.
fn settle(track: &mut ProjectNode) {
    track
        .children
        .sort_by(|a, b| key_time(a).total_cmp(&key_time(b)));
    if let Some(mut shown) = editor_track(track)
        && shown.kind == keyframes::TrackKind::Number
    {
        let shape = shown.clone();
        keyframes::settle(&mut shown, &shape);
        write_keys(track, &shown.keys);
    }
}

fn key_time(node: &ProjectNode) -> f32 {
    match &node.kind {
        Kind::KeyFloat(k) => k.key.time,
        Kind::KeyDeform(k) => k.key.time,
        Kind::KeyEvent(k) => k.key.time,
        _ => f32::MAX,
    }
}

// ----- adding keys ---------------------------------------------------------

fn same_time(a: f32, b: f32) -> bool {
    f64::from((a - b).abs()) < keyframes::SAME_TIME
}

/// The key of `track` at `time`.
fn key_at(track: &ProjectNode, time: f32) -> Option<usize> {
    track
        .children
        .iter()
        .position(|k| same_time(key_time(k), time))
}

/// How a key added at `time` goes on: like the one before it.
fn interpolation_at(track: &ProjectNode, time: f32) -> Interpolation {
    let of = |node: &ProjectNode| match &node.kind {
        Kind::KeyFloat(k) => Some(k.interpolation),
        Kind::KeyDeform(k) => Some(k.interpolation),
        _ => None,
    };
    track
        .children
        .iter()
        .filter(|k| key_time(k) <= time)
        .max_by(|a, b| key_time(a).total_cmp(&key_time(b)))
        .or(track.children.first())
        .and_then(of)
        .unwrap_or_default()
}

fn track_index(project: &mut Project, file: usize, target: &str, property: &str) -> usize {
    let tracks = &project.files[file].root.children;
    if let Some(at) = tracks
        .iter()
        .position(|t| track_target(t) == Some((target, property)))
    {
        return at;
    }
    let mut track = ProjectNode::new(
        project.generate_id("track"),
        "",
        Kind::Track(Track::default()),
    );
    track.set_ref(Track::KEY_TARGET, target);
    track.set_property_name(Track::KEY_PROPERTY, property);
    let tracks = &mut project.files[file].root.children;
    tracks.push(track);
    tracks.len() - 1
}

fn event_track_index(project: &mut Project, file: usize) -> usize {
    let is_event_track = |t: &ProjectNode| matches!(t.kind, Kind::EventTrack(_));
    if let Some(at) = project.files[file]
        .root
        .children
        .iter()
        .position(is_event_track)
    {
        return at;
    }
    let track = ProjectNode::new(
        project.generate_id("track"),
        "",
        Kind::EventTrack(EventTrack {}),
    );
    let tracks = &mut project.files[file].root.children;
    tracks.push(track);
    tracks.len() - 1
}

/// Puts `key` on a track, in place of one at the same time. Returns its ID.
fn put_key(project: &mut Project, file: usize, track: usize, mut key: ProjectNode) -> String {
    key.id = project.generate_id("key");
    let id = key.id.clone();
    let track = &mut project.files[file].root.children[track];
    let time = key_time(&key);
    track.children.retain(|k| !same_time(key_time(k), time));
    track.children.push(key);
    settle(track);
    id
}

/// Sets `target`'s `property` to `value` at `time`, adding a key when there
/// is none. Returns the key's ID.
pub fn set_number(
    project: &mut Project,
    file: usize,
    target: &str,
    property: &str,
    time: f32,
    value: f32,
) -> String {
    let at = track_index(project, file, target, property);
    let track = &mut project.files[file].root.children[at];
    if let Some(existing) = key_at(track, time) {
        let node = &mut track.children[existing];
        let id = node.id.clone();
        if let Kind::KeyFloat(k) = &mut node.kind {
            k.value = value;
        }
        settle(track);
        return id;
    }
    let key = KeyFloat {
        key: KeyFrame { time },
        value,
        interpolation: interpolation_at(track, time),
        ..KeyFloat::default()
    };
    put_key(
        project,
        file,
        at,
        ProjectNode::new("", "", Kind::KeyFloat(key)),
    )
}

/// Sets the vertex offsets of `sprite` at `time`, adding a key when there is
/// none. Returns the key's ID.
pub fn set_deform(
    project: &mut Project,
    file: usize,
    sprite: &str,
    bin_file: &str,
    time: f32,
    offsets: &[Vec2],
) -> String {
    let at = track_index(project, file, sprite, VERTEX_OFFSETS);
    let track = &mut project.files[file].root.children[at];
    let data = AccessorData::from_vec2(bin_file, offsets);
    if let Some(existing) = key_at(track, time) {
        let node = &mut track.children[existing];
        node.set_accessor(KeyDeform::KEY_OFFSETS, data);
        return node.id.clone();
    }
    let key = KeyDeform {
        key: KeyFrame { time },
        interpolation: interpolation_at(track, time),
        ..KeyDeform::default()
    };
    let mut node = ProjectNode::new("", "", Kind::KeyDeform(key));
    node.set_accessor(KeyDeform::KEY_OFFSETS, data);
    put_key(project, file, at, node)
}

/// Adds a key to track `track_id` with what the track has at `time` (for an
/// event track: the event of the key before). Returns the key's ID.
pub fn insert_key(project: &mut Project, file: usize, track_id: &str, time: f32) -> Option<String> {
    let at = project.files[file]
        .root
        .children
        .iter()
        .position(|t| t.id == track_id)?;
    let track = &project.files[file].root.children[at];
    let interpolation = interpolation_at(track, time);
    let node = match track_target(track) {
        Some((_, VERTEX_OFFSETS)) => {
            let model = track
                .children
                .first()?
                .get_accessor(KeyDeform::KEY_OFFSETS)?;
            let mut offsets = vec![Vec2::ZERO; model.count as usize];
            deform_curve(track).accumulate(time, 1.0, &mut offsets);
            let key = KeyDeform {
                key: KeyFrame { time },
                interpolation,
                ..KeyDeform::default()
            };
            let data = AccessorData::from_vec2(model.file.clone(), &offsets);
            let mut node = ProjectNode::new("", "", Kind::KeyDeform(key));
            node.set_accessor(KeyDeform::KEY_OFFSETS, data);
            node
        }
        Some(_) => {
            let key = KeyFloat {
                key: KeyFrame { time },
                value: float_curve(track).sample(time)?,
                interpolation,
                ..KeyFloat::default()
            };
            ProjectNode::new("", "", Kind::KeyFloat(key))
        }
        None => {
            let before = track.children.iter().rfind(|k| key_time(k) <= time);
            let mut node = before.or(track.children.first())?.clone();
            set_time(&mut node.kind, time);
            node
        }
    };
    Some(put_key(project, file, at, node))
}

fn set_time(kind: &mut Kind, time: f32) {
    match kind {
        Kind::KeyFloat(KeyFloat { key, .. })
        | Kind::KeyDeform(KeyDeform { key, .. })
        | Kind::KeyEvent(KeyEvent { key, .. }) => key.time = time,
        _ => {}
    }
}

/// Keys taken from an animation, to be put into it or another one.
#[derive(Debug, Clone, Default)]
pub struct Clipboard {
    keys: Vec<CopiedKey>,
}

#[derive(Debug, Clone)]
struct CopiedKey {
    /// The object and property; `None` for an event.
    target: Option<(String, String)>,
    /// Seconds after the first copied key.
    offset: f32,
    node: ProjectNode,
}

impl Clipboard {
    /// Copies the keys with these IDs, given in time order.
    pub fn copy(animation: &ProjectNode, ids: &[String]) -> Self {
        let mut keys: Vec<CopiedKey> = ids
            .iter()
            .filter_map(|id| {
                animation.children.iter().find_map(|track| {
                    let node = track.children.iter().find(|k| k.id == *id)?;
                    Some(CopiedKey {
                        target: track_target(track).map(|(t, p)| (t.into(), p.into())),
                        offset: key_time(node),
                        node: node.clone(),
                    })
                })
            })
            .collect();
        let first = keys.iter().map(|k| k.offset).fold(f32::MAX, f32::min);
        for key in &mut keys {
            key.offset -= first;
        }
        Self { keys }
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Puts the keys into an animation from `time` on, onto the tracks they
    /// came from (made anew if missing). Keys of objects that are gone are
    /// left out. Returns the new keys' IDs.
    pub fn paste(&self, project: &mut Project, file: usize, time: f32) -> Vec<String> {
        let mut ids = Vec::new();
        for copied in &self.keys {
            let at = match &copied.target {
                Some((target, _)) if project.find(target).is_none() => continue,
                Some((target, property)) => track_index(project, file, target, property),
                None => event_track_index(project, file),
            };
            let mut node = copied.node.clone();
            set_time(&mut node.kind, time + copied.offset);
            ids.push(put_key(project, file, at, node));
        }
        ids
    }
}

/// Changes the offsets of every deform key of `target`, whose points have
/// changed: `change` gives the new points' offsets from the old ones'.
pub fn map_deform_tracks(
    project: &mut Project,
    target: &str,
    change: impl Fn(&[Vec2]) -> Vec<Vec2>,
) {
    if target.is_empty() {
        return;
    }
    let animations = project.files.iter_mut().map(|f| &mut f.root);
    for animation in animations.filter(|root| matches!(root.kind, Kind::Animation(_))) {
        for track in &mut animation.children {
            if track_target(track) != Some((target, VERTEX_OFFSETS)) {
                continue;
            }
            for key in &mut track.children {
                if let Some(offsets) = key.get_accessor(KeyDeform::KEY_OFFSETS) {
                    let new = change(&offsets.as_vec2());
                    let data = AccessorData::from_vec2(offsets.file.clone(), &new);
                    key.set_accessor(KeyDeform::KEY_OFFSETS, data);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face() -> Project {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/characters/face");
        Project::load(root.as_ref()).unwrap()
    }

    fn file(project: &Project, name: &str) -> usize {
        project
            .files
            .iter()
            .position(|f| f.root.id == name)
            .unwrap()
    }

    fn edits(project: &Project, animation: &ProjectNode) -> Vec<keyframes::TrackEdit> {
        groups(project, animation)
            .into_iter()
            .flat_map(|g| g.tracks)
            .map(|t| keyframes::TrackEdit {
                track: t.id,
                keys: t.keys,
            })
            .collect()
    }

    #[test]
    fn an_edit_that_changes_nothing_leaves_every_animation_as_it_was() {
        let mut project = face();
        for file in 0..project.files.len() {
            let before = project.files[file].root.clone();
            for edit in edits(&project, &before) {
                apply_edit(&mut project.files[file].root, &edit);
            }
            assert_eq!(project.files[file].root, before);
        }
    }

    #[test]
    fn an_edit_writes_only_the_keys_it_changes() {
        let mut project = face();
        let jump = file(&project, "jump");
        let before = project.files[jump].root.clone();
        let mut edit = edits(&project, &before).remove(0);
        edit.keys[1].value = -50.0;
        apply_edit(&mut project.files[jump].root, &edit);
        let (old, new) = (
            &before.children[0].children,
            &project.files[jump].root.children[0].children,
        );
        assert_eq!((&old[0], &old[2]), (&new[0], &new[2]));
        assert!(matches!(new[1].kind, Kind::KeyFloat(k) if k.value == -50.0));

        edit.keys.clear();
        apply_edit(&mut project.files[jump].root, &edit);
        assert_eq!(
            project.files[jump].root.children.len(),
            before.children.len() - 1
        );
    }

    #[test]
    fn angles_are_shown_in_degrees() {
        let mut project = face();
        let lean = file(&project, "lean-right");
        let mut edit = edits(&project, &project.files[lean].root).remove(0);
        assert!((edit.keys[0].value - f64::from(0.3f32).to_degrees()).abs() < 1e-9);
        edit.keys[0].value = 90.0;
        apply_edit(&mut project.files[lean].root, &edit);
        let curves = Curves::new(&project.files[lean].root);
        let mut props = NodeProps::default();
        curves.pose("head", 0.0, &mut props);
        assert!((props.rotation - std::f32::consts::FRAC_PI_2).abs() < 1e-6);
    }

    #[test]
    fn a_key_inserted_on_a_track_has_the_tracks_value_and_smooth_handles() {
        let mut project = face();
        let breath = file(&project, "breath");
        let track = project.files[breath].root.children[0].clone();
        let expected = float_curve(&track).sample(0.75).unwrap();
        let id = insert_key(&mut project, breath, &track.id, 0.75).unwrap();
        let track = &project.files[breath].root.children[0];
        let Kind::KeyFloat(key) = track.find(&id).unwrap().kind else {
            panic!();
        };
        assert_eq!(key.value, expected);
        assert_eq!(key.interpolation, Interpolation::Bezier);
        assert!(key.out_value > 0.0 && key.out_time > 0.0);
        assert_eq!(
            track.children.iter().map(key_time).collect::<Vec<_>>(),
            [0.0, 0.75, 1.5, 3.0]
        );
        project.to_document().unwrap();
    }

    #[test]
    fn copied_keys_can_go_into_another_animation() {
        let mut project = face();
        let (jump, rest) = (file(&project, "jump"), file(&project, "rest"));
        let ids: Vec<String> = project.files[jump]
            .root
            .children
            .iter()
            .flat_map(|t| t.children.iter().map(|k| k.id.clone()))
            .collect();
        let clipboard = Clipboard::copy(&project.files[jump].root, &ids);
        let pasted = clipboard.paste(&mut project, rest, 1.0);
        assert_eq!(pasted.len(), ids.len());
        let times: Vec<Vec<f32>> = project.files[rest]
            .root
            .children
            .iter()
            .map(|t| t.children.iter().map(key_time).collect())
            .collect();
        assert_eq!(times.len(), 2);
        assert!(
            same_time(times[0][1], 1.3) && same_time(times[1][0], 1.6),
            "{times:?}"
        );
        // Pasting again at the same place replaces them.
        clipboard.paste(&mut project, rest, 1.0);
        assert_eq!(project.files[rest].root.children[0].children.len(), 3);
        project.to_document().unwrap();
    }
}
