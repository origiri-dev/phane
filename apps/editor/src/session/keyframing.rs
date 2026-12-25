//! Animating: the active animation, its playback, and its keys as
//! `origiri-keyframes` edits them.

use origiri_keyframes::{HandleMode, Interpolation, KeyframeEditor, Request};

use super::*;
use crate::timeline::{AnimationEntry, Clipboard, Curves};

/// The animation being edited, with everything that belongs to editing it.
#[derive(Default)]
pub(super) struct Keyframing {
    /// Index into `project.files`; `None` is the setup pose.
    file: Option<usize>,
    /// Its curves, as of the last change to the project.
    curves: Curves,
    editor: KeyframeEditor,
    clipboard: Clipboard,
    /// The gesture the last undo step was made for.
    gesture: Option<u64>,
    playhead: f32,
    /// Seconds since playing started from the beginning; the playhead is
    /// where the loop mode puts that. `None` while stopped.
    played: Option<f32>,
    auto_key: bool,
    deform_mode: bool,
}

impl Keyframing {
    /// Keeps how the timeline looks (its size, zoom and mode) and what was
    /// copied when another character is opened.
    pub(super) fn keep_view(&mut self, previous: Self) {
        self.editor = previous.editor;
        self.editor.clear_selection();
        self.editor.fit();
        self.clipboard = previous.clipboard;
    }
}

/// What the timeline panel shows besides the keys.
pub struct TimelineSnapshot {
    pub animations: Vec<AnimationEntry>,
    pub active_index: Option<usize>,
    pub playhead: f32,
    pub playing: bool,
    pub auto_key: bool,
    pub deform_mode: bool,
}

impl EditorSession {
    pub fn timeline_snapshot(&self) -> TimelineSnapshot {
        let k = &self.keyframing;
        let animations = timeline::list_animations(&self.project);
        TimelineSnapshot {
            active_index: animations.iter().position(|a| Some(a.file_index) == k.file),
            animations,
            playhead: k.playhead,
            playing: k.played.is_some(),
            auto_key: k.auto_key,
            deform_mode: k.deform_mode,
        }
    }

    pub fn keyframes(&self) -> &KeyframeEditor {
        &self.keyframing.editor
    }

    /// For input that changes only what is shown or selected. What comes
    /// back as a [`Request`] goes to [`Self::apply_key_request`].
    pub fn keyframes_mut(&mut self) -> &mut KeyframeEditor {
        &mut self.keyframing.editor
    }

    fn active_animation(&self) -> Option<(&ProjectNode, &phane_format::Animation)> {
        let root = &self.project.files.get(self.keyframing.file?)?.root;
        match &root.kind {
            Kind::Animation(animation) => Some((root, animation)),
            _ => None,
        }
    }

    pub(super) fn active_curves(&self) -> Option<&Curves> {
        self.keyframing.file.map(|_| &self.keyframing.curves)
    }

    pub(super) fn playhead(&self) -> f32 {
        self.keyframing.playhead
    }

    /// `props` of node `id` as the active animation has them now.
    pub(super) fn posed(&self, id: &str, mut props: NodeProps) -> NodeProps {
        if let Some(curves) = self.active_curves() {
            curves.pose(id, self.playhead(), &mut props);
        }
        props
    }

    /// Whether moving things in the viewport sets keys.
    pub(super) fn records_transforms(&self) -> bool {
        self.keyframing.auto_key && self.keyframing.file.is_some()
    }

    /// The animation that dragged vertices are recorded into.
    pub(super) fn records_deforms(&self) -> bool {
        self.keyframing.deform_mode && self.keyframing.file.is_some()
    }

    /// Takes over what the project's active animation is now. Everything
    /// that changes the project or the active animation ends here.
    pub(super) fn refresh_keyframing(&mut self) {
        let Some((root, animation)) = self.active_animation() else {
            let k = &mut self.keyframing;
            (k.file, k.played, k.playhead) = (None, None, 0.0);
            k.curves = Curves::default();
            k.editor.set_groups(Vec::new());
            k.editor.set_playhead(None);
            return;
        };
        let curves = Curves::new(root);
        let groups = timeline::groups(&self.project, root);
        let (duration, fps) = (animation.duration, animation.fps);
        let k = &mut self.keyframing;
        k.curves = curves;
        k.editor.set_time(duration.into(), fps.into());
        k.editor.set_groups(groups);
        k.playhead = k.playhead.clamp(0.0, duration.max(0.0));
        k.editor.set_playhead(Some(k.playhead.into()));
    }

    pub fn active_runtime_animation(&self) -> Option<(usize, f32)> {
        let file = self.keyframing.file?;
        let entry = timeline::list_animations(&self.project)
            .into_iter()
            .find(|a| a.file_index == file)?;
        Some((entry.runtime_index, self.keyframing.playhead))
    }

    // ----- animations and playback -----------------------------------------

    pub fn create_animation(&mut self) -> usize {
        self.record_undo();
        let split = timeline::make_new_animation(&self.project, "anim");
        let name = split.root.name.clone();
        let file = self.project.files.len();
        self.project.files.push(split);
        self.activate(Some(file));
        self.keyframing.playhead = 0.0;
        self.mark_mutated();
        self.set_status(format!("Created animation `{name}`"));
        file
    }

    pub fn select_animation(&mut self, list_index: Option<usize>) {
        let animations = timeline::list_animations(&self.project);
        self.activate(
            list_index
                .and_then(|i| animations.get(i))
                .map(|a| a.file_index),
        );
        self.refresh_keyframing();
    }

    fn activate(&mut self, file: Option<usize>) {
        let k = &mut self.keyframing;
        if k.file != file {
            k.file = file;
            k.played = None;
            k.editor.clear_selection();
            k.editor.fit();
        }
    }

    pub fn set_active_animation_props(
        &mut self,
        duration: f32,
        loop_mode: LoopMode,
        fps: f32,
    ) -> bool {
        let Some((_, old)) = self.active_animation() else {
            return false;
        };
        let new = phane_format::Animation {
            duration: duration.clamp(0.0, 300.0),
            loop_mode,
            fps: fps.clamp(1.0, 240.0),
        };
        if *old == new {
            return false;
        }
        let file = self.keyframing.file.expect("an animation is active");
        self.record_undo_mergeable(UndoMergeKey::AnimProps(file));
        self.project.files[file].root.kind = Kind::Animation(new);
        self.mark_mutated();
        true
    }

    pub fn set_playhead(&mut self, time: f32) {
        let duration = self
            .active_animation()
            .map_or(0.0, |(_, a)| a.duration.max(0.0));
        let k = &mut self.keyframing;
        k.playhead = time.clamp(0.0, duration);
        k.played = k.played.map(|_| k.playhead);
        k.editor.set_playhead(k.file.map(|_| k.playhead.into()));
    }

    /// Moves the playhead by whole frames.
    pub fn step_playhead(&mut self, frames: i32) {
        if let Some((_, animation)) = self.active_animation() {
            let frame = (self.keyframing.playhead * animation.fps).round() + frames as f32;
            let time = frame / animation.fps;
            self.keyframing.played = None;
            self.set_playhead(time);
            self.keyframing.editor.reveal_playhead();
        }
    }

    pub fn toggle_timeline_playing(&mut self) {
        let Some((_, animation)) = self.active_animation() else {
            return;
        };
        let at_end =
            animation.loop_mode == LoopMode::Once && self.keyframing.playhead >= animation.duration;
        let k = &mut self.keyframing;
        k.played = match k.played {
            Some(_) => None,
            None if at_end => Some(0.0),
            None => Some(k.playhead),
        };
    }

    pub fn is_timeline_playing(&self) -> bool {
        self.keyframing.played.is_some()
    }

    /// Plays on by `dt` seconds. False when nothing is playing.
    pub fn step_timeline_playback(&mut self, dt: f32) -> bool {
        let (Some(played), Some((_, animation))) =
            (self.keyframing.played, self.active_animation())
        else {
            return false;
        };
        let (duration, loop_mode) = (animation.duration, animation.loop_mode);
        let played = played + dt;
        let k = &mut self.keyframing;
        k.playhead = phane_runtime::curve::position(played, duration, loop_mode);
        let ended = duration <= 0.0 || (loop_mode == LoopMode::Once && played >= duration);
        k.played = (!ended).then_some(played);
        k.editor.set_playhead(Some(k.playhead.into()));
        k.editor.reveal_playhead();
        true
    }

    pub fn set_auto_key(&mut self, on: bool) {
        self.keyframing.auto_key = on;
    }

    pub fn set_deform_mode(&mut self, on: bool) {
        self.keyframing.deform_mode = on;
    }

    // ----- editing keys ----------------------------------------------------

    /// Does what the key frame editor asks for. True when the project
    /// changed.
    pub fn apply_key_request(&mut self, request: Option<Request>) -> bool {
        let (Some(request), Some(file)) = (request, self.keyframing.file) else {
            return false;
        };
        match request {
            Request::Edit { gesture, tracks } => {
                if self.keyframing.gesture != Some(gesture) {
                    self.record_undo();
                    self.keyframing.gesture = Some(gesture);
                }
                for edit in &tracks {
                    timeline::apply_edit(&mut self.project.files[file].root, edit);
                }
                self.mark_mutated();
                true
            }
            Request::Insert { track, time } => {
                self.record_undo();
                let Some(id) = timeline::insert_key(&mut self.project, file, &track, time as f32)
                else {
                    self.undo_stack.pop();
                    return false;
                };
                self.mark_mutated();
                self.keyframing.editor.select_keys([id]);
                true
            }
            Request::Seek(time) => {
                self.keyframing.played = None;
                self.set_playhead(time as f32);
                false
            }
        }
    }

    pub fn delete_selected_keys(&mut self) -> bool {
        let request = self.keyframing.editor.delete_selected();
        self.apply_key_request(request)
    }

    pub fn set_key_interpolation(&mut self, interpolation: Interpolation) -> bool {
        let request = self.keyframing.editor.set_interpolation(interpolation);
        self.apply_key_request(request)
    }

    pub fn set_key_handles(&mut self, mode: HandleMode) -> bool {
        let request = self.keyframing.editor.set_handles(mode);
        self.apply_key_request(request)
    }

    pub fn set_key_value(&mut self, value: f64) -> bool {
        let request = self.keyframing.editor.set_value(value);
        self.apply_key_request(request)
    }

    pub fn nudge_keys(&mut self, frames: i32) -> bool {
        let request = self.keyframing.editor.nudge(frames);
        self.apply_key_request(request)
    }

    /// Escape: ends a drag, or else clears the selection. False when there
    /// was neither.
    pub fn cancel_keys(&mut self) -> bool {
        let editor = &mut self.keyframing.editor;
        let (cancelled, request) = editor.cancel();
        let had_selection = editor.selected().is_some();
        if !cancelled {
            editor.clear_selection();
        }
        self.apply_key_request(request);
        cancelled || had_selection
    }

    fn selected_key_ids(&self) -> Vec<String> {
        let keys = self.keyframing.editor.selected_keys();
        keys.into_iter().map(|(_, k)| k.id.clone()).collect()
    }

    pub fn copy_keys(&mut self) {
        let ids = self.selected_key_ids();
        if let Some((root, _)) = self.active_animation()
            && !ids.is_empty()
        {
            self.keyframing.clipboard = Clipboard::copy(root, &ids);
            self.set_status(format!("Copied {} keys", ids.len()));
        }
    }

    /// Puts the copied keys at the playhead, selected.
    pub fn paste_keys(&mut self) -> bool {
        let clipboard = self.keyframing.clipboard.clone();
        self.paste(&clipboard, self.keyframing.playhead)
    }

    /// Repeats the selected keys right after themselves.
    pub fn duplicate_keys(&mut self) -> bool {
        let ids = self.selected_key_ids();
        let Some((root, animation)) = self.active_animation() else {
            return false;
        };
        let last = self
            .keyframing
            .editor
            .selected_keys()
            .last()
            .map(|(_, k)| k.time);
        let Some(last) = last else {
            return false;
        };
        let clipboard = Clipboard::copy(root, &ids);
        let time = last as f32 + 1.0 / animation.fps;
        self.paste(&clipboard, time)
    }

    fn paste(&mut self, clipboard: &Clipboard, time: f32) -> bool {
        let Some(file) = self.keyframing.file.filter(|_| !clipboard.is_empty()) else {
            return false;
        };
        self.record_undo();
        let ids = clipboard.paste(&mut self.project, file, time);
        self.mark_mutated();
        self.keyframing.editor.select_keys(ids);
        true
    }

    // ----- keying the selected object --------------------------------------

    /// Sets keys for the transform of a rig node at the playhead.
    pub(super) fn write_animated_transform(
        &mut self,
        path: &NodePath,
        mut props: NodeProps,
    ) -> bool {
        let (Some(file), NodePath::Rig(indices)) = (self.keyframing.file, path) else {
            return false;
        };
        if walk_node(&self.project.rig, indices).is_none_or(|n| n.kind.node().is_none()) {
            return false;
        }
        let target = match walk_node(&self.project.rig, indices) {
            Some(node) if !node.id.is_empty() => node.id.clone(),
            _ => String::new(),
        };
        self.record_undo_mergeable(UndoMergeKey::AnimKey(file, target));
        let target = self.ensure_rig_node_id(indices, "node");
        let time = self.keyframing.playhead;
        let ids: Vec<String> = timeline::transform_props(&mut props)
            .into_iter()
            .map(|(name, value)| {
                timeline::set_number(&mut self.project, file, &target, name, time, *value)
            })
            .collect();
        self.mark_mutated();
        self.keyframing.editor.select_keys(ids);
        true
    }

    /// Records the selected node's current transform and opacity at the
    /// playhead.
    pub fn key_selected_transform(&mut self) -> bool {
        if self.keyframing.file.is_none() {
            self.set_error("Select or create an animation first");
            return false;
        }
        let Some(path) = self.selected.clone() else {
            self.set_error("Select a Node, Sprite, or Bone first");
            return false;
        };
        let Some(node) = self.node_at(&path) else {
            return false;
        };
        let Some(setup) = node.kind.node() else {
            self.set_error("Selected component has no Transform to key");
            return false;
        };
        let props = self.posed(&node.id, *setup);
        let ok = self.write_animated_transform(&path, props);
        if ok {
            self.set_status(format!(
                "Keyed transform at {:.2}s",
                self.keyframing.playhead
            ));
        }
        ok
    }

    /// Records the active sprite's vertex offsets at the playhead: the ones
    /// it has there now, changed by `change`.
    pub(super) fn key_deform(&mut self, change: impl FnOnce(&mut [Vec2])) -> bool {
        let Some(file) = self.keyframing.file else {
            self.set_error("Select or create an animation first");
            return false;
        };
        let Some(sprite_path) = self.active_drawn_rig_path() else {
            self.set_error("Select a Sprite or Shape first");
            return false;
        };
        let sprite = self.ensure_rig_node_id(&sprite_path, "drawn");
        let Some(node) = walk_node(&self.project.rig, &sprite_path) else {
            return false;
        };
        let Some(count) = reshape::points_key(&node.kind)
            .and_then(|key| node.get_accessor(key))
            .map(|a| a.count as usize)
        else {
            return false;
        };
        let bin_file = timeline::points_bin_file(node);
        let time = self.keyframing.playhead;
        let mut offsets = self.keyframing.curves.deform(&sprite, count, time);
        change(&mut offsets);
        let id = timeline::set_deform(&mut self.project, file, &sprite, &bin_file, time, &offsets);
        self.mark_mutated();
        self.keyframing.editor.select_keys([id]);
        true
    }

    /// Records the active sprite's shape at the playhead.
    pub fn key_selected_deform(&mut self) -> bool {
        self.record_undo();
        let ok = self.key_deform(|_| {});
        self.finish_deform(ok, "Keyed deform")
    }

    /// Records the active sprite undeformed at the playhead.
    pub fn reset_selected_deform(&mut self) -> bool {
        self.record_undo();
        let ok = self.key_deform(|offsets| offsets.fill(Vec2::ZERO));
        self.finish_deform(ok, "Reset deform offsets")
    }

    fn finish_deform(&mut self, ok: bool, done: &str) -> bool {
        if ok {
            self.set_status(format!("{done} at {:.2}s", self.keyframing.playhead));
        } else {
            self.undo_stack.pop();
        }
        ok
    }

}

#[cfg(test)]
mod tests {
    use origiri_keyframes::{Button, Mode, Modifiers};

    use super::*;

    fn session() -> EditorSession {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/characters/face");
        let mut session = EditorSession::open(root.as_ref()).unwrap();
        session.keyframes_mut().set_size(632.0, 200.0, 20.0);
        let jump = session
            .timeline_snapshot()
            .animations
            .iter()
            .position(|a| a.name == "jump");
        session.select_animation(jump);
        session
    }

    fn times(session: &EditorSession) -> Vec<f64> {
        let editor = session.keyframes();
        let mut all = KeyframeEditor::new();
        let (root, _) = session.active_animation().unwrap();
        all.set_groups(timeline::groups(&session.project, root));
        all.select_all();
        assert_eq!(editor.view().rows.len(), 5);
        all.selected_keys()
            .iter()
            .map(|(_, k)| (k.time * 100.0).round() / 100.0)
            .collect()
    }

    /// 1000 px per second from x = 16; rows: all, torso, y, events, events.
    fn drag_first_middle_key(session: &mut EditorSession, moves: &[f64]) {
        let held = Modifiers::default();
        session
            .keyframes_mut()
            .press(316.0, 50.0, Button::Primary, held);
        for x in moves {
            let request = session.keyframes_mut().drag(*x, 50.0, held);
            assert!(session.apply_key_request(request));
        }
        let request = session.keyframes_mut().release();
        session.apply_key_request(request);
    }

    #[test]
    fn a_drag_changes_the_project_in_one_undo_step() {
        let mut s = session();
        assert_eq!(times(&s), [0.0, 0.3, 0.6, 0.6]);
        drag_first_middle_key(&mut s, &[350.0, 400.0, 416.0]);
        assert_eq!(times(&s), [0.0, 0.4, 0.6, 0.6]);
        s.compile_runtime().unwrap();
        assert!(s.undo());
        assert_eq!(times(&s), [0.0, 0.3, 0.6, 0.6]);
        assert!(!s.undo());
        assert!(s.redo());
        assert_eq!(times(&s), [0.0, 0.4, 0.6, 0.6]);
    }

    #[test]
    fn what_is_edited_is_what_plays() {
        let mut s = session();
        s.keyframes_mut().set_mode(Mode::Curves);
        s.keyframes_mut().select_all();
        assert!(s.set_key_handles(HandleMode::Auto));
        let file = s.compile_runtime().unwrap();
        let mut character = file.instantiate();
        let torso = s.project.find("torso").unwrap().clone();
        for time in [0.0, 0.1, 0.25, 0.37, 0.55] {
            s.set_playhead(time);
            let posed = s.posed("torso", *torso.kind.node().unwrap());
            let (animation, time) = s.active_runtime_animation().unwrap();
            character.evaluate_animation(animation, 0.0);
            let rest = character.positions(0)[0];
            character.evaluate_animation(animation, time);
            let moved = character.positions(0)[0];
            assert!((moved.y - rest.y - posed.y).abs() < 1e-3, "at {time}");
        }
    }

    #[test]
    fn duplicated_keys_follow_the_originals_and_are_selected() {
        let mut s = session();
        s.keyframes_mut().select_all();
        assert!(s.duplicate_keys());
        assert_eq!(times(&s).len(), 8);
        assert_eq!(s.keyframes().selected().unwrap().count, 4);
        assert!(s.delete_selected_keys());
        assert_eq!(times(&s).len(), 4);
    }

    #[test]
    fn ping_pong_playback_turns_around_at_the_ends() {
        let mut s = session();
        assert!(s.set_active_animation_props(1.0, LoopMode::PingPong, 60.0));
        s.toggle_timeline_playing();
        for (dt, at) in [(0.75, 0.75), (0.5, 0.75), (0.75, 0.0), (0.25, 0.25)] {
            assert!(s.step_timeline_playback(dt));
            assert!((s.playhead() - at).abs() < 1e-5, "{}", s.playhead());
        }
        assert!(s.set_active_animation_props(1.0, LoopMode::Once, 60.0));
        s.set_playhead(0.9);
        assert!(s.step_timeline_playback(0.5));
        assert!(!s.is_timeline_playing());
        assert_eq!(s.playhead(), 1.0);
    }
}
