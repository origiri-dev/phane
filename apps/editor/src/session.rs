//! Pure-Rust editor session over [`orie_format::Project`].
//!
//! Owns the editable character tree, undo/redo history (with continuous-edit
//! coalescing), selection by [`NodePath`], rig/mesh/physics/bone/skin
//! authoring operations, file persistence, `.orie` export, and in-memory
//! compilation into an [`orie_runtime::File`].

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use glam::{Affine2, Vec2};
use orie_format::{
    AccessorData, AnimationState, Blend1D, Blend2D, BlendMode, BlendPoint1D, BlendPoint2D, Bone,
    BoneDynamics, ClipMask, Condition, ConditionOp, DirectEntry, EmitEvent, FireTrigger,
    FollowWhen, HitArea, HitShape, Interpolation, Kind, Layer, LayerBlend, LoopMode, Node,
    NodeProps, PointerEvent, PointerFollow, Project, ProjectNode, SetInput, Skin, SkinBone,
    SoftBody, Sprite, Texture, Transition, dir, orie_file,
};
use orie_runtime::File;

use crate::interactions::{self, RefPool};
use crate::timeline::{self, TimelineSnapshot};

const MAX_UNDO_HISTORY: usize = 100;
const UNDO_MERGE_WINDOW: Duration = Duration::from_millis(750);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorMode {
    Edit,
    Preview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditTool {
    /// Click to select sprites/bones; drag to move selected node or rotate/resize bone tip.
    Select,
    /// Drag individual vertices of the selected sprite's mesh.
    Mesh,
    /// Brush-paint `SoftBody` pin weights (`0` free .. `1` pinned) on sprite vertices.
    PinPaint,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum UndoMergeKey {
    Canvas,
    Transform(NodePath),
    BoneLength(NodePath),
    BoneTip(NodePath),
    SpriteProps(NodePath),
    SoftBody(NodePath),
    BoneDynamics(NodePath),
    ClipMask(NodePath),
    VertexEdit(NodePath, usize),
    DeformEdit(usize, NodePath, usize),
    PinPaint(NodePath),
    AnimProps(usize),
    AnimKey(usize, String),
    GenericProps(NodePath),
}

/// Unambiguous address of any node in a [`Project`], even nodes without a string `id`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NodePath {
    /// Child indices from `project.rig` (`[]` is the root `Character`).
    Rig(Vec<usize>),
    /// Split file index plus child indices from `project.files[file].root`.
    Split { file: usize, indices: Vec<usize> },
}

impl NodePath {
    pub fn root() -> Self {
        Self::Rig(Vec::new())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlinerRow {
    pub path: NodePath,
    pub label: String,
    pub kind: String,
    pub depth: usize,
    pub hidden: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CharacterPropsView {
    pub width: f32,
    pub height: f32,
    pub origin_x: f32,
    pub origin_y: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TransformView {
    pub x: f32,
    pub y: f32,
    pub rotation_deg: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    pub opacity: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpriteView {
    pub draw_order: i32,
    pub blend_mode: BlendMode,
    pub vertex_count: u32,
    pub has_soft_body: bool,
    pub has_skin: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BoneView {
    pub length: f32,
    pub has_dynamics: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SoftBodyView {
    pub stiffness: f32,
    pub damping: f32,
    pub iterations: u32,
    pub anchor_stiffness: f32,
    pub gravity_scale: f32,
    pub inertia_scale: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BoneDynamicsView {
    pub chain_length: u32,
    pub stiffness: f32,
    pub damping: f32,
    pub gravity_scale: f32,
    pub inertia_scale: f32,
    pub angle_limit_deg: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClipMaskView {
    pub source_label: String,
    pub invert: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InputNumberView {
    pub default: f32,
    pub min: f32,
    pub max: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LayerView {
    pub blend: LayerBlend,
    pub weight: f32,
    pub entry_label: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnimStateView {
    pub anim_label: String,
    pub speed: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BlendPoint1DView {
    pub anim_label: String,
    pub value: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Blend2DView {
    pub input_x_label: String,
    pub input_y_label: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BlendPoint2DView {
    pub anim_label: String,
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DirectEntryView {
    pub anim_label: String,
    pub weight_input_label: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TransitionView {
    pub to_label: String,
    pub duration: f32,
    pub exit_time: f32,
    pub delay_min: f32,
    pub delay_max: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConditionView {
    pub input_label: String,
    pub op: ConditionOp,
    pub value: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HitAreaView {
    pub shape: HitShape,
    pub mesh_label: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SetInputView {
    pub input_label: String,
    pub value: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PointerFollowView {
    pub origin_label: String,
    pub input_x_label: String,
    pub input_y_label: String,
    pub range_x: f32,
    pub range_y: f32,
    pub smoothing: f32,
    pub active: FollowWhen,
}

/// Snapshot of the currently selected node for the Properties panel.
#[derive(Debug, Clone, PartialEq)]
pub struct SelectedInspector {
    pub id: String,
    pub name: String,
    pub type_name: String,
    pub hidden: bool,
    pub locked: bool,
    pub character: Option<CharacterPropsView>,
    pub transform: Option<TransformView>,
    pub sprite: Option<SpriteView>,
    pub bone: Option<BoneView>,
    pub soft_body: Option<SoftBodyView>,
    pub bone_dynamics: Option<BoneDynamicsView>,
    pub clip_mask: Option<ClipMaskView>,
    pub input_number: Option<InputNumberView>,
    pub input_bool_default: Option<bool>,
    pub event_payload: Option<String>,
    pub is_state_machine: bool,
    pub layer: Option<LayerView>,
    pub anim_state: Option<AnimStateView>,
    pub blend1d_input_label: Option<String>,
    pub blend_point1d: Option<BlendPoint1DView>,
    pub blend2d: Option<Blend2DView>,
    pub blend_point2d: Option<BlendPoint2DView>,
    pub is_direct_blend: bool,
    pub direct_entry: Option<DirectEntryView>,
    pub transition: Option<TransitionView>,
    pub condition: Option<ConditionView>,
    pub hit_area: Option<HitAreaView>,
    pub listener_event: Option<PointerEvent>,
    pub set_input: Option<SetInputView>,
    pub fire_trigger_label: Option<String>,
    pub emit_event_label: Option<String>,
    pub pointer_follow: Option<PointerFollowView>,
    pub can_delete: bool,
    pub can_move_up: bool,
    pub can_move_down: bool,
    pub can_outdent: bool,
    pub can_indent: bool,
}

/// Visual geometry extracted from the current `Project` for Edit-mode overlays.
#[derive(Debug, Clone)]
pub struct EditOverlayData {
    pub canvas: Vec2,
    pub origin: Vec2,
    /// World-space line segments for bones: `(start, tip, selected)`.
    pub bones: Vec<(Vec2, Vec2, bool)>,
    /// World-space triangle wireframe edges of the active sprite, if any.
    pub selected_wireframe: Vec<(Vec2, Vec2)>,
    /// World-space vertices of the active sprite `(world_pos, optional_pin_weight)`.
    pub selected_vertices: Vec<(Vec2, Option<f32>)>,
    /// World-space outline edges of the selected `HitArea` polygon, if any.
    pub hit_area_outline: Vec<(Vec2, Vec2)>,
    /// World-space origin point of the selected node, if transformable.
    pub selected_origin: Option<Vec2>,
    /// World-space tip handle of the selected bone, if a bone is selected.
    pub selected_bone_tip: Option<Vec2>,
    /// World-space AABB `(min, max)` of the active sprite, if any.
    pub selected_bounds: Option<(Vec2, Vec2)>,
}

pub struct EditorSession {
    project: Project,
    project_path: Option<PathBuf>,
    dirty: bool,
    selected: Option<NodePath>,
    mode: EditorMode,
    tool: EditTool,
    pin_brush_radius: f32,
    pin_brush_value: f32,
    active_anim_file: Option<usize>,
    playhead: f32,
    playing: bool,
    play_reverse: bool,
    auto_key: bool,
    deform_mode: bool,
    selected_key: Option<(usize, usize)>,
    undo_stack: Vec<Project>,
    redo_stack: Vec<Project>,
    last_merge: Option<(UndoMergeKey, Instant)>,
    status_text: String,
    status_is_error: bool,
    /// Monotonic counter incremented whenever the compiled runtime file needs rebuilding.
    revision: u64,
}

impl EditorSession {
    pub fn new_blank() -> Self {
        let project = Project::new("Untitled", 512.0, 512.0);
        Self {
            project,
            project_path: None,
            dirty: false,
            selected: Some(NodePath::root()),
            mode: EditorMode::Edit,
            tool: EditTool::Select,
            pin_brush_radius: 32.0,
            pin_brush_value: 1.0,
            active_anim_file: None,
            playhead: 0.0,
            playing: false,
            play_reverse: false,
            auto_key: false,
            deform_mode: false,
            selected_key: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_merge: None,
            status_text: "New character".into(),
            status_is_error: false,
            revision: 1,
        }
    }

    pub fn open(path: &Path) -> Result<Self> {
        let project = dir::load_project(path)
            .with_context(|| format!("loading character directory {}", path.display()))?;
        let name = project.meta.name.clone();
        Ok(Self {
            project,
            project_path: Some(path.to_path_buf()),
            dirty: false,
            selected: Some(NodePath::root()),
            mode: EditorMode::Edit,
            tool: EditTool::Select,
            pin_brush_radius: 32.0,
            pin_brush_value: 1.0,
            active_anim_file: None,
            playhead: 0.0,
            playing: false,
            play_reverse: false,
            auto_key: false,
            deform_mode: false,
            selected_key: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_merge: None,
            status_text: format!("Opened {name}"),
            status_is_error: false,
            revision: 1,
        })
    }

    /// Opens the path passed on the CLI, or falls back to the bundled sample
    /// character when running inside the repository, or a blank character.
    pub fn open_initial(cli_path: Option<&Path>) -> Self {
        if let Some(path) = cli_path {
            match Self::open(path) {
                Ok(session) => return session,
                Err(err) => {
                    let mut blank = Self::new_blank();
                    blank.set_error(format!("{err:#}"));
                    return blank;
                }
            }
        }
        let sample = Path::new("assets/characters/face");
        if sample.join("orie.json").is_file()
            && let Ok(session) = Self::open(sample)
        {
            return session;
        }
        Self::new_blank()
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    pub fn project_path(&self) -> Option<&Path> {
        self.project_path.as_deref()
    }

    pub fn dirty(&self) -> bool {
        self.dirty
    }

    pub fn mode(&self) -> EditorMode {
        self.mode
    }

    pub fn toggle_mode(&mut self) -> EditorMode {
        self.mode = match self.mode {
            EditorMode::Edit => EditorMode::Preview,
            EditorMode::Preview => EditorMode::Edit,
        };
        self.mode
    }

    pub fn tool(&self) -> EditTool {
        self.tool
    }

    pub fn set_tool(&mut self, tool: EditTool) {
        self.tool = tool;
    }

    pub fn pin_brush_radius(&self) -> f32 {
        self.pin_brush_radius
    }

    pub fn pin_brush_value(&self) -> f32 {
        self.pin_brush_value
    }

    pub fn set_pin_brush(&mut self, radius: f32, value: f32) {
        self.pin_brush_radius = radius.clamp(4.0, 256.0);
        self.pin_brush_value = value.clamp(0.0, 1.0);
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn status_text(&self) -> &str {
        &self.status_text
    }

    pub fn status_is_error(&self) -> bool {
        self.status_is_error
    }

    pub fn set_status(&mut self, text: impl Into<String>) {
        self.status_text = text.into();
        self.status_is_error = false;
    }

    pub fn set_error(&mut self, text: impl Into<String>) {
        self.status_text = text.into();
        self.status_is_error = true;
    }

    pub fn window_title(&self) -> String {
        let name = if self.project.meta.name.is_empty() {
            "Untitled"
        } else {
            &self.project.meta.name
        };
        let star = if self.dirty { " *" } else { "" };
        format!("{name}{star} — Orie Editor")
    }

    pub fn canvas_size(&self) -> Vec2 {
        match &self.project.rig.kind {
            Kind::Character(c) => Vec2::new(c.width.max(1.0), c.height.max(1.0)),
            _ => Vec2::splat(512.0),
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    fn record_undo(&mut self) {
        self.last_merge = None;
        self.push_undo_snapshot();
    }

    /// Coalesces rapid continuous edits (such as scrubbing a `NumberInput` or
    /// dragging on the viewport) into a single undo step.
    fn record_undo_mergeable(&mut self, key: UndoMergeKey) {
        let now = Instant::now();
        let should_merge = self
            .last_merge
            .as_ref()
            .is_some_and(|(prev, at)| *prev == key && now.duration_since(*at) <= UNDO_MERGE_WINDOW);
        if should_merge && !self.undo_stack.is_empty() {
            self.last_merge = Some((key, now));
            self.redo_stack.clear();
            return;
        }
        self.push_undo_snapshot();
        self.last_merge = Some((key, now));
    }

    fn push_undo_snapshot(&mut self) {
        self.undo_stack.push(self.project.clone());
        if self.undo_stack.len() > MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    fn mark_mutated(&mut self) {
        self.dirty = true;
        self.revision += 1;
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.last_merge = None;
        self.redo_stack.push(self.project.clone());
        self.project = prev;
        self.clamp_selection();
        self.mark_mutated();
        self.set_status("Undo");
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.last_merge = None;
        self.undo_stack.push(self.project.clone());
        self.project = next;
        self.clamp_selection();
        self.mark_mutated();
        self.set_status("Redo");
        true
    }

    pub fn replace_with_new(&mut self) {
        let next_rev = self.revision + 1;
        *self = Self::new_blank();
        self.revision = next_rev;
    }

    pub fn replace_with_open(&mut self, path: &Path) -> Result<()> {
        let opened = Self::open(path)?;
        let next_rev = self.revision + 1;
        *self = opened;
        self.revision = next_rev;
        Ok(())
    }

    pub fn save(&mut self) -> Result<PathBuf> {
        let Some(path) = self.project_path.clone() else {
            bail!("no project directory set; use Save As");
        };
        self.save_as(&path)?;
        Ok(path)
    }

    pub fn save_as(&mut self, path: &Path) -> Result<()> {
        dir::save(&self.project, path)
            .with_context(|| format!("saving character to {}", path.display()))?;
        self.project_path = Some(path.to_path_buf());
        self.dirty = false;
        self.set_status(format!("Saved to {}", path.display()));
        Ok(())
    }

    pub fn export_orie(&mut self, out_path: &Path) -> Result<usize> {
        let document = self
            .project
            .to_document()
            .context("validating character before export")?;
        let bytes = orie_file::write(&document).context("encoding .orie binary")?;
        std::fs::write(out_path, &bytes)
            .with_context(|| format!("writing {}", out_path.display()))?;
        let len = bytes.len();
        self.set_status(format!(
            "Exported {} ({:.1} KB)",
            out_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("character.orie"),
            len as f64 / 1024.0
        ));
        Ok(len)
    }

    /// Compiles the current editable project into a validated runtime [`File`].
    pub fn compile_runtime(&self) -> Result<Arc<File>> {
        let document = self
            .project
            .to_document()
            .context("compiling project to runtime document")?;
        File::from_document(document).context("building runtime character file")
    }

    pub fn node_at(&self, path: &NodePath) -> Option<&ProjectNode> {
        match path {
            NodePath::Rig(indices) => walk_node(&self.project.rig, indices),
            NodePath::Split { file, indices } => {
                walk_node(&self.project.files.get(*file)?.root, indices)
            }
        }
    }

    pub fn node_at_mut(&mut self, path: &NodePath) -> Option<&mut ProjectNode> {
        match path {
            NodePath::Rig(indices) => walk_node_mut(&mut self.project.rig, indices),
            NodePath::Split { file, indices } => {
                walk_node_mut(&mut self.project.files.get_mut(*file)?.root, indices)
            }
        }
    }

    fn clamp_selection(&mut self) {
        if let Some(sel) = &self.selected
            && self.node_at(sel).is_none()
        {
            self.selected = Some(NodePath::root());
        }
        if let Some(file) = self.active_anim_file
            && !self
                .project
                .files
                .get(file)
                .is_some_and(|f| matches!(f.root.kind, Kind::Animation(_)))
        {
            self.active_anim_file = None;
            self.playing = false;
            self.selected_key = None;
        }
    }

    pub fn outliner_rows(&self) -> Vec<OutlinerRow> {
        let mut rows = Vec::new();
        let mut indices = Vec::new();
        push_outliner_rows(&self.project.rig, None, &mut indices, 0, &mut rows);
        for (file_idx, split) in self.project.files.iter().enumerate() {
            indices.clear();
            push_outliner_rows(&split.root, Some(file_idx), &mut indices, 1, &mut rows);
        }
        rows
    }

    pub fn selected_row_index(&self) -> Option<usize> {
        let sel = self.selected.as_ref()?;
        self.outliner_rows().iter().position(|r| &r.path == sel)
    }

    pub fn select_row(&mut self, row_index: usize) {
        if let Some(row) = self.outliner_rows().into_iter().nth(row_index) {
            self.selected = Some(row.path);
            self.last_merge = None;
        }
    }

    pub fn select_path(&mut self, path: NodePath) {
        if self.node_at(&path).is_some() {
            self.selected = Some(path);
            self.last_merge = None;
        }
    }

    /// Returns the `Rig` path of the active sprite (either the selected node
    /// itself if it is a `Sprite`, or its parent if a `SoftBody`/`Skin`/`ClipMask`
    /// child of a `Sprite` is selected).
    fn active_sprite_rig_path(&self) -> Option<Vec<usize>> {
        let NodePath::Rig(indices) = self.selected.as_ref()? else {
            return None;
        };
        let node = walk_node(&self.project.rig, indices)?;
        if matches!(node.kind, Kind::Sprite(_)) {
            return Some(indices.clone());
        }
        if indices.len() >= 2 {
            let parent = &indices[..indices.len() - 1];
            if walk_node(&self.project.rig, parent)
                .is_some_and(|p| matches!(p.kind, Kind::Sprite(_)))
            {
                return Some(parent.to_vec());
            }
        }
        None
    }

    pub fn selected_inspector(&self) -> Option<SelectedInspector> {
        let path = self.selected.as_ref()?;
        let node = self.node_at(path)?;
        let character = match &node.kind {
            Kind::Character(c) => Some(CharacterPropsView {
                width: c.width,
                height: c.height,
                origin_x: c.origin_x,
                origin_y: c.origin_y,
            }),
            _ => None,
        };
        let anim_node = self
            .active_anim_file
            .and_then(|f| self.project.files.get(f))
            .map(|f| &f.root);
        let transform = node.kind.node().map(|n| {
            let mut p = *n;
            if let Some(anim) = anim_node
                && !node.id.is_empty()
            {
                apply_anim_props(anim, &node.id, self.playhead, &mut p);
            }
            TransformView {
                x: p.x,
                y: p.y,
                rotation_deg: p.rotation.to_degrees(),
                scale_x: p.scale_x,
                scale_y: p.scale_y,
                opacity: p.opacity,
            }
        });
        let sprite = match &node.kind {
            Kind::Sprite(s) => Some(SpriteView {
                draw_order: s.draw_order,
                blend_mode: s.blend_mode,
                vertex_count: node
                    .get_accessor(Sprite::KEY_POSITIONS)
                    .map_or(0, |a| a.count),
                has_soft_body: node
                    .children
                    .iter()
                    .any(|c| matches!(c.kind, Kind::SoftBody(_))),
                has_skin: node.children.iter().any(|c| matches!(c.kind, Kind::Skin(_))),
            }),
            _ => None,
        };
        let bone = match &node.kind {
            Kind::Bone(b) => Some(BoneView {
                length: b.length,
                has_dynamics: node
                    .children
                    .iter()
                    .any(|c| matches!(c.kind, Kind::BoneDynamics(_))),
            }),
            _ => None,
        };
        let soft_body = match &node.kind {
            Kind::SoftBody(b) => Some(SoftBodyView {
                stiffness: b.stiffness,
                damping: b.damping,
                iterations: b.iterations,
                anchor_stiffness: b.anchor_stiffness,
                gravity_scale: b.gravity_scale,
                inertia_scale: b.inertia_scale,
            }),
            _ => None,
        };
        let bone_dynamics = match &node.kind {
            Kind::BoneDynamics(d) => Some(BoneDynamicsView {
                chain_length: d.chain_length,
                stiffness: d.stiffness,
                damping: d.damping,
                gravity_scale: d.gravity_scale,
                inertia_scale: d.inertia_scale,
                angle_limit_deg: d.angle_limit.to_degrees(),
            }),
            _ => None,
        };
        let ref_label = |key: u32| {
            interactions::resolve_label(&self.project, node.get_ref(key).unwrap_or(""))
        };
        let clip_mask = match &node.kind {
            Kind::ClipMask(m) => Some(ClipMaskView {
                source_label: ref_label(ClipMask::KEY_SOURCE),
                invert: m.invert,
            }),
            _ => None,
        };
        let input_number = match &node.kind {
            Kind::InputNumber(n) => Some(InputNumberView {
                default: n.default,
                min: n.min.max(-10000.0),
                max: n.max.min(10000.0),
            }),
            _ => None,
        };
        let input_bool_default = match &node.kind {
            Kind::InputBool(b) => Some(b.default),
            _ => None,
        };
        let event_payload = match &node.kind {
            Kind::Event(e) => Some(e.payload.clone()),
            _ => None,
        };
        let is_state_machine = matches!(node.kind, Kind::StateMachine(_));
        let layer = match &node.kind {
            Kind::Layer(l) => Some(LayerView {
                blend: l.blend,
                weight: l.weight,
                entry_label: ref_label(Layer::KEY_ENTRY),
            }),
            _ => None,
        };
        let anim_state = match &node.kind {
            Kind::AnimationState(s) => Some(AnimStateView {
                anim_label: ref_label(AnimationState::KEY_ANIMATION),
                speed: s.speed,
            }),
            _ => None,
        };
        let blend1d_input_label = matches!(node.kind, Kind::Blend1D(_))
            .then(|| ref_label(Blend1D::KEY_INPUT));
        let blend_point1d = match &node.kind {
            Kind::BlendPoint1D(p) => Some(BlendPoint1DView {
                anim_label: ref_label(BlendPoint1D::KEY_ANIMATION),
                value: p.value,
            }),
            _ => None,
        };
        let blend2d = matches!(node.kind, Kind::Blend2D(_)).then(|| Blend2DView {
            input_x_label: ref_label(Blend2D::KEY_INPUT_X),
            input_y_label: ref_label(Blend2D::KEY_INPUT_Y),
        });
        let blend_point2d = match &node.kind {
            Kind::BlendPoint2D(p) => Some(BlendPoint2DView {
                anim_label: ref_label(BlendPoint2D::KEY_ANIMATION),
                x: p.x,
                y: p.y,
            }),
            _ => None,
        };
        let is_direct_blend = matches!(node.kind, Kind::DirectBlend(_));
        let direct_entry = matches!(node.kind, Kind::DirectEntry(_)).then(|| DirectEntryView {
            anim_label: ref_label(DirectEntry::KEY_ANIMATION),
            weight_input_label: ref_label(DirectEntry::KEY_WEIGHT_INPUT),
        });
        let transition = match &node.kind {
            Kind::Transition(t) => Some(TransitionView {
                to_label: ref_label(Transition::KEY_TO),
                duration: t.duration,
                exit_time: t.exit_time,
                delay_min: t.delay_min,
                delay_max: t.delay_max,
            }),
            _ => None,
        };
        let condition = match &node.kind {
            Kind::Condition(c) => Some(ConditionView {
                input_label: ref_label(Condition::KEY_INPUT),
                op: c.op,
                value: c.value,
            }),
            _ => None,
        };
        let hit_area = match &node.kind {
            Kind::HitArea(h) => Some(HitAreaView {
                shape: h.shape,
                mesh_label: ref_label(HitArea::KEY_MESH),
            }),
            _ => None,
        };
        let listener_event = match &node.kind {
            Kind::Listener(l) => Some(l.event),
            _ => None,
        };
        let set_input = match &node.kind {
            Kind::SetInput(s) => Some(SetInputView {
                input_label: ref_label(SetInput::KEY_INPUT),
                value: s.value,
            }),
            _ => None,
        };
        let fire_trigger_label = matches!(node.kind, Kind::FireTrigger(_))
            .then(|| ref_label(FireTrigger::KEY_INPUT));
        let emit_event_label = matches!(node.kind, Kind::EmitEvent(_))
            .then(|| ref_label(EmitEvent::KEY_EVENT));
        let pointer_follow = match &node.kind {
            Kind::PointerFollow(pf) => Some(PointerFollowView {
                origin_label: ref_label(PointerFollow::KEY_ORIGIN),
                input_x_label: ref_label(PointerFollow::KEY_INPUT_X),
                input_y_label: ref_label(PointerFollow::KEY_INPUT_Y),
                range_x: pf.range_x,
                range_y: pf.range_y,
                smoothing: pf.smoothing,
                active: pf.active,
            }),
            _ => None,
        };

        let can_delete = !matches!(path, NodePath::Rig(v) if v.is_empty());
        let (can_move_up, can_move_down, can_outdent, can_indent) = self.hierarchy_capabilities(path);

        Some(SelectedInspector {
            id: node.id.clone(),
            name: node.name.clone(),
            type_name: node.type_name().to_string(),
            hidden: node.hidden,
            locked: node.locked,
            character,
            transform,
            sprite,
            bone,
            soft_body,
            bone_dynamics,
            clip_mask,
            input_number,
            input_bool_default,
            event_payload,
            is_state_machine,
            layer,
            anim_state,
            blend1d_input_label,
            blend_point1d,
            blend2d,
            blend_point2d,
            is_direct_blend,
            direct_entry,
            transition,
            condition,
            hit_area,
            listener_event,
            set_input,
            fire_trigger_label,
            emit_event_label,
            pointer_follow,
            can_delete,
            can_move_up,
            can_move_down,
            can_outdent,
            can_indent,
        })
    }

    fn hierarchy_capabilities(&self, path: &NodePath) -> (bool, bool, bool, bool) {
        let NodePath::Rig(indices) = path else {
            return (false, false, false, false);
        };
        let Some((&idx, parent_idx)) = indices.split_last() else {
            return (false, false, false, false);
        };
        let Some(parent) = walk_node(&self.project.rig, parent_idx) else {
            return (false, false, false, false);
        };
        let node = &parent.children[idx];
        let is_spatial = matches!(node.kind, Kind::Node(_) | Kind::Sprite(_) | Kind::Bone(_));
        let can_up = idx > 0;
        let can_down = idx + 1 < parent.children.len();
        let can_outdent = is_spatial && !parent_idx.is_empty();
        let can_indent = is_spatial
            && idx > 0
            && is_spatial_container(&parent.children[idx - 1].kind);
        (can_up, can_down, can_outdent, can_indent)
    }

    pub fn set_selected_name(&mut self, name: String) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        if self.node_at(&path).is_none_or(|n| n.name == name) {
            return false;
        }
        self.record_undo();
        if let Some(node) = self.node_at_mut(&path) {
            node.name = name;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_flags(&mut self, hidden: bool, locked: bool) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        if self
            .node_at(&path)
            .is_none_or(|n| n.hidden == hidden && n.locked == locked)
        {
            return false;
        }
        self.record_undo();
        if let Some(node) = self.node_at_mut(&path) {
            node.hidden = hidden;
            node.locked = locked;
        }
        self.mark_mutated();
        true
    }

    pub fn set_character_canvas(
        &mut self,
        width: f32,
        height: f32,
        origin_x: f32,
        origin_y: f32,
    ) -> bool {
        let width = width.clamp(16.0, 8192.0);
        let height = height.clamp(16.0, 8192.0);
        let origin_x = origin_x.clamp(0.0, 1.0);
        let origin_y = origin_y.clamp(0.0, 1.0);
        let unchanged = matches!(
            &self.project.rig.kind,
            Kind::Character(c)
                if (c.width - width).abs() < 1e-4
                    && (c.height - height).abs() < 1e-4
                    && (c.origin_x - origin_x).abs() < 1e-4
                    && (c.origin_y - origin_y).abs() < 1e-4
        );
        if unchanged {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::Canvas);
        if let Kind::Character(c) = &mut self.project.rig.kind {
            c.width = width;
            c.height = height;
            c.origin_x = origin_x;
            c.origin_y = origin_y;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_transform(
        &mut self,
        x: f32,
        y: f32,
        rotation_deg: f32,
        scale_x: f32,
        scale_y: f32,
        opacity: f32,
    ) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        let rotation = rotation_deg.to_radians();
        let opacity = opacity.clamp(0.0, 1.0);
        if self.auto_key && self.active_anim_file.is_some() {
            return self.write_animated_transform(
                &path,
                NodeProps {
                    x,
                    y,
                    rotation,
                    scale_x,
                    scale_y,
                    opacity,
                },
            );
        }
        let unchanged = self
            .node_at(&path)
            .and_then(|n| n.kind.node())
            .is_none_or(|p| {
                (p.x - x).abs() < 1e-4
                    && (p.y - y).abs() < 1e-4
                    && (p.rotation - rotation).abs() < 1e-4
                    && (p.scale_x - scale_x).abs() < 1e-4
                    && (p.scale_y - scale_y).abs() < 1e-4
                    && (p.opacity - opacity).abs() < 1e-4
            });
        if unchanged {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::Transform(path.clone()));
        if let Some(node) = self.node_at_mut(&path)
            && let Some(props) = node_props_mut(&mut node.kind)
        {
            props.x = x;
            props.y = y;
            props.rotation = rotation;
            props.scale_x = scale_x;
            props.scale_y = scale_y;
            props.opacity = opacity;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_sprite_props(&mut self, draw_order: i32, blend_mode: BlendMode) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        let unchanged = self.node_at(&path).is_none_or(|n| match &n.kind {
            Kind::Sprite(s) => s.draw_order == draw_order && s.blend_mode == blend_mode,
            _ => true,
        });
        if unchanged {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::SpriteProps(path.clone()));
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::Sprite(s) = &mut node.kind
        {
            s.draw_order = draw_order;
            s.blend_mode = blend_mode;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_bone_length(&mut self, length: f32) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        let length = length.clamp(1.0, 2000.0);
        let unchanged = self.node_at(&path).is_none_or(|n| match &n.kind {
            Kind::Bone(b) => (b.length - length).abs() < 1e-4,
            _ => true,
        });
        if unchanged {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::BoneLength(path.clone()));
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::Bone(b) = &mut node.kind
        {
            b.length = length;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_soft_body(
        &mut self,
        stiffness: f32,
        damping: f32,
        iterations: u32,
        anchor_stiffness: f32,
        gravity_scale: f32,
        inertia_scale: f32,
    ) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        let iterations = iterations.clamp(1, 64);
        let unchanged = self.node_at(&path).is_none_or(|n| match &n.kind {
            Kind::SoftBody(b) => {
                (b.stiffness - stiffness).abs() < 1e-4
                    && (b.damping - damping).abs() < 1e-4
                    && b.iterations == iterations
                    && (b.anchor_stiffness - anchor_stiffness).abs() < 1e-4
                    && (b.gravity_scale - gravity_scale).abs() < 1e-4
                    && (b.inertia_scale - inertia_scale).abs() < 1e-4
            }
            _ => true,
        });
        if unchanged {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::SoftBody(path.clone()));
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::SoftBody(b) = &mut node.kind
        {
            b.stiffness = stiffness;
            b.damping = damping;
            b.iterations = iterations;
            b.anchor_stiffness = anchor_stiffness;
            b.gravity_scale = gravity_scale;
            b.inertia_scale = inertia_scale;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_bone_dynamics(
        &mut self,
        chain_length: u32,
        stiffness: f32,
        damping: f32,
        gravity_scale: f32,
        inertia_scale: f32,
        angle_limit_deg: f32,
    ) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        let chain_length = chain_length.clamp(1, 64);
        let angle_limit = angle_limit_deg.clamp(0.0, 180.0).to_radians();
        let unchanged = self.node_at(&path).is_none_or(|n| match &n.kind {
            Kind::BoneDynamics(d) => {
                d.chain_length == chain_length
                    && (d.stiffness - stiffness).abs() < 1e-4
                    && (d.damping - damping).abs() < 1e-4
                    && (d.gravity_scale - gravity_scale).abs() < 1e-4
                    && (d.inertia_scale - inertia_scale).abs() < 1e-4
                    && (d.angle_limit - angle_limit).abs() < 1e-4
            }
            _ => true,
        });
        if unchanged {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::BoneDynamics(path.clone()));
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::BoneDynamics(d) = &mut node.kind
        {
            d.chain_length = chain_length;
            d.stiffness = stiffness;
            d.damping = damping;
            d.gravity_scale = gravity_scale;
            d.inertia_scale = inertia_scale;
            d.angle_limit = angle_limit;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_clip_mask_invert(&mut self, invert: bool) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        let unchanged = self.node_at(&path).is_none_or(|n| match &n.kind {
            Kind::ClipMask(m) => m.invert == invert,
            _ => true,
        });
        if unchanged {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::ClipMask(path.clone()));
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::ClipMask(m) = &mut node.kind
        {
            m.invert = invert;
        }
        self.mark_mutated();
        true
    }

    // --- M4: Inputs, Events, StateMachine, Reactions authoring ---

    pub fn set_selected_input_number(&mut self, default: f32, min: f32, max: f32) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        let (min, max) = if min <= max { (min, max) } else { (max, min) };
        let default = default.clamp(min, max);
        let unchanged = self.node_at(&path).is_none_or(|n| match &n.kind {
            Kind::InputNumber(v) => {
                (v.default - default).abs() < 1e-4
                    && (v.min - min).abs() < 1e-4
                    && (v.max - max).abs() < 1e-4
            }
            _ => true,
        });
        if unchanged {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::GenericProps(path.clone()));
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::InputNumber(v) = &mut node.kind
        {
            v.default = default;
            v.min = min;
            v.max = max;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_input_bool(&mut self, default: bool) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        if self.node_at(&path).is_none_or(|n| match &n.kind {
            Kind::InputBool(b) => b.default == default,
            _ => true,
        }) {
            return false;
        }
        self.record_undo();
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::InputBool(b) = &mut node.kind
        {
            b.default = default;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_event_payload(&mut self, payload: String) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        if self.node_at(&path).is_none_or(|n| match &n.kind {
            Kind::Event(e) => e.payload == payload,
            _ => true,
        }) {
            return false;
        }
        self.record_undo();
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::Event(e) = &mut node.kind
        {
            e.payload = payload;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_layer(&mut self, blend: LayerBlend, weight: f32) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        let weight = weight.clamp(0.0, 1.0);
        if self.node_at(&path).is_none_or(|n| match &n.kind {
            Kind::Layer(l) => l.blend == blend && (l.weight - weight).abs() < 1e-4,
            _ => true,
        }) {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::GenericProps(path.clone()));
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::Layer(l) = &mut node.kind
        {
            l.blend = blend;
            l.weight = weight;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_anim_state_speed(&mut self, speed: f32) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        let speed = speed.clamp(-10.0, 10.0);
        if self.node_at(&path).is_none_or(|n| match &n.kind {
            Kind::AnimationState(s) => (s.speed - speed).abs() < 1e-4,
            _ => true,
        }) {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::GenericProps(path.clone()));
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::AnimationState(s) = &mut node.kind
        {
            s.speed = speed;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_blend_point1d(&mut self, value: f32) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        if self.node_at(&path).is_none_or(|n| match &n.kind {
            Kind::BlendPoint1D(p) => (p.value - value).abs() < 1e-4,
            _ => true,
        }) {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::GenericProps(path.clone()));
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::BlendPoint1D(p) = &mut node.kind
        {
            p.value = value;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_blend_point2d(&mut self, x: f32, y: f32) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        if self.node_at(&path).is_none_or(|n| match &n.kind {
            Kind::BlendPoint2D(p) => (p.x - x).abs() < 1e-4 && (p.y - y).abs() < 1e-4,
            _ => true,
        }) {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::GenericProps(path.clone()));
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::BlendPoint2D(p) = &mut node.kind
        {
            p.x = x;
            p.y = y;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_transition(
        &mut self,
        duration: f32,
        exit_time: f32,
        delay_min: f32,
        delay_max: f32,
    ) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        let duration = duration.clamp(0.0, 10.0);
        let exit_time = exit_time.clamp(-1.0, 1.0);
        let delay_min = delay_min.max(0.0);
        let delay_max = delay_max.max(delay_min);
        if self.node_at(&path).is_none_or(|n| match &n.kind {
            Kind::Transition(t) => {
                (t.duration - duration).abs() < 1e-4
                    && (t.exit_time - exit_time).abs() < 1e-4
                    && (t.delay_min - delay_min).abs() < 1e-4
                    && (t.delay_max - delay_max).abs() < 1e-4
            }
            _ => true,
        }) {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::GenericProps(path.clone()));
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::Transition(t) = &mut node.kind
        {
            t.duration = duration;
            t.exit_time = exit_time;
            t.delay_min = delay_min;
            t.delay_max = delay_max;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_condition(&mut self, op: ConditionOp, value: f32) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        let Some(node) = self.node_at(&path) else {
            return false;
        };
        let input_id = node.get_ref(Condition::KEY_INPUT).unwrap_or("");
        let safe_op = interactions::default_op_for_input(&self.project, input_id, op);
        if match &node.kind {
            Kind::Condition(c) => c.op == safe_op && (c.value - value).abs() < 1e-4,
            _ => true,
        } {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::GenericProps(path.clone()));
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::Condition(c) = &mut node.kind
        {
            c.op = safe_op;
            c.value = value;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_hit_area_shape(&mut self, shape: HitShape) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        let Some(node) = self.node_at(&path) else {
            return false;
        };
        if !matches!(&node.kind, Kind::HitArea(h) if h.shape != shape) {
            return false;
        }
        let fallback_sprite = interactions::candidates(&self.project, RefPool::Sprites)
            .into_iter()
            .next()
            .map(|c| c.id);
        self.record_undo();
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::HitArea(h) = &mut node.kind
        {
            h.shape = shape;
            match shape {
                HitShape::Polygon => {
                    if node.get_accessor(HitArea::KEY_POLYGON).is_none() {
                        let pts = [
                            Vec2::new(-50.0, -50.0),
                            Vec2::new(50.0, -50.0),
                            Vec2::new(50.0, 50.0),
                            Vec2::new(-50.0, 50.0),
                        ];
                        node.set_accessor(
                            HitArea::KEY_POLYGON,
                            AccessorData::from_vec2("meshes/hitareas.bin", &pts),
                        );
                    }
                    node.refs.remove(&HitArea::KEY_MESH);
                }
                HitShape::Mesh => {
                    if node.get_ref(HitArea::KEY_MESH).is_none()
                        && let Some(sid) = fallback_sprite
                    {
                        node.set_ref(HitArea::KEY_MESH, sid);
                    }
                    node.accessors.remove(&HitArea::KEY_POLYGON);
                }
            }
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_listener_event(&mut self, event: PointerEvent) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        if self.node_at(&path).is_none_or(|n| match &n.kind {
            Kind::Listener(l) => l.event == event,
            _ => true,
        }) {
            return false;
        }
        self.record_undo();
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::Listener(l) = &mut node.kind
        {
            l.event = event;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_set_input_value(&mut self, value: f32) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        if self.node_at(&path).is_none_or(|n| match &n.kind {
            Kind::SetInput(s) => (s.value - value).abs() < 1e-4,
            _ => true,
        }) {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::GenericProps(path.clone()));
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::SetInput(s) = &mut node.kind
        {
            s.value = value;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_pointer_follow(
        &mut self,
        range_x: f32,
        range_y: f32,
        smoothing: f32,
        active: FollowWhen,
    ) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        let range_x = range_x.clamp(1.0, 4000.0);
        let range_y = range_y.clamp(1.0, 4000.0);
        let smoothing = smoothing.clamp(0.0, 5.0);
        if self.node_at(&path).is_none_or(|n| match &n.kind {
            Kind::PointerFollow(pf) => {
                (pf.range_x - range_x).abs() < 1e-4
                    && (pf.range_y - range_y).abs() < 1e-4
                    && (pf.smoothing - smoothing).abs() < 1e-4
                    && pf.active == active
            }
            _ => true,
        }) {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::GenericProps(path.clone()));
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::PointerFollow(pf) = &mut node.kind
        {
            pf.range_x = range_x;
            pf.range_y = range_y;
            pf.smoothing = smoothing;
            pf.active = active;
        }
        self.mark_mutated();
        true
    }

    /// Cycles a reference field on the currently selected component through all
    /// valid schema candidates in the project.
    pub fn cycle_selected_ref(&mut self, slot: &str, step: isize) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        let Some(node) = self.node_at(&path) else {
            return false;
        };

        let (key, list, fix_condition_op) = match (slot, &node.kind) {
            ("clip_source", Kind::ClipMask(_)) => {
                let parent_id = match &path {
                    NodePath::Rig(v) if v.len() >= 2 => walk_node(&self.project.rig, &v[..v.len() - 1])
                        .map(|p| p.id.as_str())
                        .unwrap_or(""),
                    _ => "",
                };
                let mut list = interactions::candidates(&self.project, RefPool::Sprites);
                list.retain(|c| c.id != parent_id);
                (ClipMask::KEY_SOURCE, list, false)
            }
            ("entry", Kind::Layer(_)) => (
                Layer::KEY_ENTRY,
                interactions::layer_state_candidates(node),
                false,
            ),
            ("animation", Kind::AnimationState(_)) => (
                AnimationState::KEY_ANIMATION,
                interactions::candidates(&self.project, RefPool::Animations),
                false,
            ),
            ("animation", Kind::BlendPoint1D(_)) => (
                BlendPoint1D::KEY_ANIMATION,
                interactions::candidates(&self.project, RefPool::Animations),
                false,
            ),
            ("animation", Kind::BlendPoint2D(_)) => (
                BlendPoint2D::KEY_ANIMATION,
                interactions::candidates(&self.project, RefPool::Animations),
                false,
            ),
            ("animation", Kind::DirectEntry(_)) => (
                DirectEntry::KEY_ANIMATION,
                interactions::candidates(&self.project, RefPool::Animations),
                false,
            ),
            ("input", Kind::Blend1D(_)) => (
                Blend1D::KEY_INPUT,
                interactions::candidates(&self.project, RefPool::InputsNumber),
                false,
            ),
            ("input_x", Kind::Blend2D(_)) => (
                Blend2D::KEY_INPUT_X,
                interactions::candidates(&self.project, RefPool::InputsNumber),
                false,
            ),
            ("input_y", Kind::Blend2D(_)) => (
                Blend2D::KEY_INPUT_Y,
                interactions::candidates(&self.project, RefPool::InputsNumber),
                false,
            ),
            ("weight_input", Kind::DirectEntry(_)) => (
                DirectEntry::KEY_WEIGHT_INPUT,
                interactions::candidates(&self.project, RefPool::InputsNumber),
                false,
            ),
            ("to", Kind::Transition(_)) => {
                let Some(layer_node) = self.enclosing_layer(&path) else {
                    return false;
                };
                (
                    Transition::KEY_TO,
                    interactions::layer_state_candidates(layer_node),
                    false,
                )
            }
            ("input", Kind::Condition(_)) => (
                Condition::KEY_INPUT,
                interactions::candidates(&self.project, RefPool::InputsAll),
                true,
            ),
            ("mesh", Kind::HitArea(_)) => (
                HitArea::KEY_MESH,
                interactions::candidates(&self.project, RefPool::Sprites),
                false,
            ),
            ("input", Kind::SetInput(_)) => (
                SetInput::KEY_INPUT,
                interactions::candidates(&self.project, RefPool::InputsNumberOrBool),
                false,
            ),
            ("input", Kind::FireTrigger(_)) => (
                FireTrigger::KEY_INPUT,
                interactions::candidates(&self.project, RefPool::InputsTrigger),
                false,
            ),
            ("event", Kind::EmitEvent(_)) => (
                EmitEvent::KEY_EVENT,
                interactions::candidates(&self.project, RefPool::Events),
                false,
            ),
            ("origin", Kind::PointerFollow(_)) => (
                PointerFollow::KEY_ORIGIN,
                interactions::candidates(&self.project, RefPool::SpatialNodes),
                false,
            ),
            ("input_x", Kind::PointerFollow(_)) => (
                PointerFollow::KEY_INPUT_X,
                interactions::candidates(&self.project, RefPool::InputsNumber),
                false,
            ),
            ("input_y", Kind::PointerFollow(_)) => (
                PointerFollow::KEY_INPUT_Y,
                interactions::candidates(&self.project, RefPool::InputsNumber),
                false,
            ),
            _ => return false,
        };

        let current = node.get_ref(key).unwrap_or("");
        let Some(next_id) = interactions::cycle_candidate(&list, current, step) else {
            self.set_error(format!("No valid targets for `{slot}`"));
            return false;
        };
        if next_id == current {
            return false;
        }
        let next_op = fix_condition_op.then(|| {
            let cur_op = match &node.kind {
                Kind::Condition(c) => c.op,
                _ => ConditionOp::Eq,
            };
            interactions::default_op_for_input(&self.project, &next_id, cur_op)
        });

        self.record_undo();
        if let Some(node_mut) = self.node_at_mut(&path) {
            node_mut.set_ref(key, &next_id);
            if let (Some(op), Kind::Condition(c)) = (next_op, &mut node_mut.kind) {
                c.op = op;
            }
        }
        self.mark_mutated();
        true
    }

    fn enclosing_layer(&self, path: &NodePath) -> Option<&ProjectNode> {
        let NodePath::Split { file, indices } = path else {
            return None;
        };
        let root = &self.project.files.get(*file)?.root;
        for len in (0..indices.len()).rev() {
            if let Some(ancestor) = walk_node(root, &indices[..len])
                && matches!(ancestor.kind, Kind::Layer(_))
            {
                return Some(ancestor);
            }
        }
        None
    }

    /// Runs a context-aware component authoring action from the UI.
    pub fn run_authoring_action(&mut self, action: &str) -> bool {
        match action {
            "add_input_number" => {
                self.record_undo();
                let node = interactions::make_input_number(&self.project, "param");
                let idx = self.project.rig.children.len();
                let name = node.name.clone();
                self.project.rig.children.push(node);
                self.selected = Some(NodePath::Rig(vec![idx]));
                self.mark_mutated();
                self.set_status(format!("Added InputNumber `{name}`"));
                true
            }
            "add_input_bool" => {
                self.record_undo();
                let node = interactions::make_input_bool(&self.project, "flag");
                let idx = self.project.rig.children.len();
                let name = node.name.clone();
                self.project.rig.children.push(node);
                self.selected = Some(NodePath::Rig(vec![idx]));
                self.mark_mutated();
                self.set_status(format!("Added InputBool `{name}`"));
                true
            }
            "add_input_trigger" => {
                self.record_undo();
                let node = interactions::make_input_trigger(&self.project, "trigger");
                let idx = self.project.rig.children.len();
                let name = node.name.clone();
                self.project.rig.children.push(node);
                self.selected = Some(NodePath::Rig(vec![idx]));
                self.mark_mutated();
                self.set_status(format!("Added InputTrigger `{name}`"));
                true
            }
            "add_event" => {
                self.record_undo();
                let node = interactions::make_event(&self.project, "event");
                let idx = self.project.rig.children.len();
                let name = node.name.clone();
                self.project.rig.children.push(node);
                self.selected = Some(NodePath::Rig(vec![idx]));
                self.mark_mutated();
                self.set_status(format!("Added Event `{name}`"));
                true
            }
            "add_state_machine" => {
                self.record_undo();
                let split = interactions::make_state_machine_file(&self.project);
                let file_idx = self.project.files.len();
                self.project.files.push(split);
                self.selected = Some(NodePath::Split {
                    file: file_idx,
                    indices: Vec::new(),
                });
                self.mark_mutated();
                self.set_status("Added StateMachine");
                true
            }
            "add_pointer_follow" => {
                let mut origins = interactions::candidates(&self.project, RefPool::SpatialNodes);
                if origins.is_empty() {
                    self.set_error("Add a Node, Bone, or Sprite first for PointerFollow origin");
                    return false;
                }
                let origin_id = origins.remove(0).id;
                self.record_undo();
                // Auto-create look_x / look_y number inputs if fewer than 2 exist.
                let mut nums = interactions::candidates(&self.project, RefPool::InputsNumber);
                if nums.is_empty() {
                    let nx = interactions::make_input_number(&self.project, "look_x");
                    let id = nx.id.clone();
                    self.project.rig.children.push(nx);
                    nums.push(interactions::RefCandidate {
                        id: id.clone(),
                        label: id,
                    });
                }
                if nums.len() < 2 {
                    let ny = interactions::make_input_number(&self.project, "look_y");
                    let id = ny.id.clone();
                    self.project.rig.children.push(ny);
                    nums.push(interactions::RefCandidate {
                        id: id.clone(),
                        label: id,
                    });
                }
                let pf = interactions::make_pointer_follow(
                    &self.project,
                    &origin_id,
                    &nums[0].id,
                    &nums[1].id,
                );
                let idx = self.project.rig.children.len();
                self.project.rig.children.push(pf);
                self.selected = Some(NodePath::Rig(vec![idx]));
                self.mark_mutated();
                self.set_status("Added PointerFollow");
                true
            }
            "add_hit_area" => {
                let Some(NodePath::Rig(mut indices)) = self.selected.clone() else {
                    return false;
                };
                let Some(parent) = walk_node(&self.project.rig, &indices) else {
                    return false;
                };
                if !matches!(parent.kind, Kind::Node(_) | Kind::Bone(_) | Kind::Sprite(_)) {
                    self.set_error("Select a Node, Bone, or Sprite to attach a HitArea");
                    return false;
                }
                let is_sprite = matches!(parent.kind, Kind::Sprite(_));
                self.record_undo();
                let hit = if is_sprite {
                    let sid = self.ensure_rig_node_id(&indices, "sprite");
                    interactions::make_hit_area_mesh(&self.project, &sid)
                } else {
                    interactions::make_hit_area_polygon(&self.project, 60.0)
                };
                let parent_mut = walk_node_mut(&mut self.project.rig, &indices).expect("valid");
                let idx = parent_mut.children.len();
                parent_mut.children.push(hit);
                indices.push(idx);
                self.selected = Some(NodePath::Rig(indices));
                self.mark_mutated();
                self.set_status("Added HitArea");
                true
            }
            "add_listener" => {
                let Some(path) = self.selected.clone() else {
                    return false;
                };
                if !self
                    .node_at(&path)
                    .is_some_and(|n| matches!(n.kind, Kind::HitArea(_)))
                {
                    return false;
                }
                self.record_undo();
                let listener = interactions::make_listener(PointerEvent::Click);
                let new_path = self.push_child_and_path(&path, listener);
                self.selected = Some(new_path);
                self.mark_mutated();
                self.set_status("Added Listener");
                true
            }
            "add_set_input" => {
                let Some(path) = self.selected.clone() else {
                    return false;
                };
                let Some(first) =
                    interactions::candidates(&self.project, RefPool::InputsNumberOrBool)
                        .into_iter()
                        .next()
                else {
                    self.set_error("Add a Number or Bool input first");
                    return false;
                };
                self.record_undo();
                let act = interactions::make_set_input(&first.id, 1.0);
                let new_path = self.push_child_and_path(&path, act);
                self.selected = Some(new_path);
                self.mark_mutated();
                self.set_status("Added SetInput action");
                true
            }
            "add_fire_trigger" => {
                let Some(path) = self.selected.clone() else {
                    return false;
                };
                let Some(first) = interactions::candidates(&self.project, RefPool::InputsTrigger)
                    .into_iter()
                    .next()
                else {
                    self.set_error("Add a Trigger input first");
                    return false;
                };
                self.record_undo();
                let act = interactions::make_fire_trigger(&first.id);
                let new_path = self.push_child_and_path(&path, act);
                self.selected = Some(new_path);
                self.mark_mutated();
                self.set_status("Added FireTrigger action");
                true
            }
            "add_emit_event" => {
                let Some(path) = self.selected.clone() else {
                    return false;
                };
                let Some(first) = interactions::candidates(&self.project, RefPool::Events)
                    .into_iter()
                    .next()
                else {
                    self.set_error("Add an Event first");
                    return false;
                };
                self.record_undo();
                let act = interactions::make_emit_event(&first.id);
                let new_path = self.push_child_and_path(&path, act);
                self.selected = Some(new_path);
                self.mark_mutated();
                self.set_status("Added EmitEvent action");
                true
            }
            "add_layer" => {
                let Some(path) = self.selected.clone() else {
                    return false;
                };
                let Some(first_anim) = interactions::candidates(&self.project, RefPool::Animations)
                    .into_iter()
                    .next()
                else {
                    self.set_error("Create an Animation in the Timeline first");
                    return false;
                };
                self.record_undo();
                let layer = interactions::make_layer(&self.project, &first_anim.id);
                let new_path = self.push_child_and_path(&path, layer);
                self.selected = Some(new_path);
                self.mark_mutated();
                self.set_status("Added StateMachine Layer");
                true
            }
            "add_anim_state" => {
                let Some(path) = self.selected.clone() else {
                    return false;
                };
                let Some(first_anim) = interactions::candidates(&self.project, RefPool::Animations)
                    .into_iter()
                    .next()
                else {
                    self.set_error("Create an Animation first");
                    return false;
                };
                self.record_undo();
                let st = interactions::make_anim_state(&self.project, &first_anim.id);
                let new_path = self.push_child_and_path(&path, st);
                self.selected = Some(new_path);
                self.mark_mutated();
                self.set_status("Added AnimationState");
                true
            }
            "add_blend1d" => {
                let Some(path) = self.selected.clone() else {
                    return false;
                };
                let Some(anim) = interactions::candidates(&self.project, RefPool::Animations)
                    .into_iter()
                    .next()
                else {
                    self.set_error("Create an Animation first");
                    return false;
                };
                let Some(inp) = interactions::candidates(&self.project, RefPool::InputsNumber)
                    .into_iter()
                    .next()
                else {
                    self.set_error("Add a Number input first");
                    return false;
                };
                self.record_undo();
                let node = interactions::make_blend1d(&self.project, &inp.id, &anim.id);
                let new_path = self.push_child_and_path(&path, node);
                self.selected = Some(new_path);
                self.mark_mutated();
                self.set_status("Added Blend1D state");
                true
            }
            "add_blend2d" => {
                let Some(path) = self.selected.clone() else {
                    return false;
                };
                let Some(anim) = interactions::candidates(&self.project, RefPool::Animations)
                    .into_iter()
                    .next()
                else {
                    self.set_error("Create an Animation first");
                    return false;
                };
                let nums = interactions::candidates(&self.project, RefPool::InputsNumber);
                if nums.is_empty() {
                    self.set_error("Add at least one Number input first");
                    return false;
                }
                let ix = nums[0].id.clone();
                let iy = nums.get(1).unwrap_or(&nums[0]).id.clone();
                self.record_undo();
                let node = interactions::make_blend2d(&self.project, &ix, &iy, &anim.id);
                let new_path = self.push_child_and_path(&path, node);
                self.selected = Some(new_path);
                self.mark_mutated();
                self.set_status("Added Blend2D state");
                true
            }
            "add_direct_blend" => {
                let Some(path) = self.selected.clone() else {
                    return false;
                };
                let Some(anim) = interactions::candidates(&self.project, RefPool::Animations)
                    .into_iter()
                    .next()
                else {
                    self.set_error("Create an Animation first");
                    return false;
                };
                let Some(inp) = interactions::candidates(&self.project, RefPool::InputsNumber)
                    .into_iter()
                    .next()
                else {
                    self.set_error("Add a Number input first");
                    return false;
                };
                self.record_undo();
                let node = interactions::make_direct_blend(&self.project, &inp.id, &anim.id);
                let new_path = self.push_child_and_path(&path, node);
                self.selected = Some(new_path);
                self.mark_mutated();
                self.set_status("Added DirectBlend state");
                true
            }
            "add_blend_point1d" => {
                let Some(path) = self.selected.clone() else {
                    return false;
                };
                let Some(anim) = interactions::candidates(&self.project, RefPool::Animations)
                    .into_iter()
                    .next()
                else {
                    return false;
                };
                self.record_undo();
                let mut pt = ProjectNode::new("", "", Kind::BlendPoint1D(BlendPoint1D::default()));
                pt.set_ref(BlendPoint1D::KEY_ANIMATION, &anim.id);
                let new_path = self.push_child_and_path(&path, pt);
                self.selected = Some(new_path);
                self.mark_mutated();
                self.set_status("Added BlendPoint1D");
                true
            }
            "add_blend_point2d" => {
                let Some(path) = self.selected.clone() else {
                    return false;
                };
                let Some(anim) = interactions::candidates(&self.project, RefPool::Animations)
                    .into_iter()
                    .next()
                else {
                    return false;
                };
                self.record_undo();
                let mut pt = ProjectNode::new("", "", Kind::BlendPoint2D(BlendPoint2D::default()));
                pt.set_ref(BlendPoint2D::KEY_ANIMATION, &anim.id);
                let new_path = self.push_child_and_path(&path, pt);
                self.selected = Some(new_path);
                self.mark_mutated();
                self.set_status("Added BlendPoint2D");
                true
            }
            "add_direct_entry" => {
                let Some(path) = self.selected.clone() else {
                    return false;
                };
                let Some(anim) = interactions::candidates(&self.project, RefPool::Animations)
                    .into_iter()
                    .next()
                else {
                    return false;
                };
                let Some(inp) = interactions::candidates(&self.project, RefPool::InputsNumber)
                    .into_iter()
                    .next()
                else {
                    return false;
                };
                self.record_undo();
                let mut entry = ProjectNode::new("", "", Kind::DirectEntry(DirectEntry::default()));
                entry.set_ref(DirectEntry::KEY_ANIMATION, &anim.id);
                entry.set_ref(DirectEntry::KEY_WEIGHT_INPUT, &inp.id);
                let new_path = self.push_child_and_path(&path, entry);
                self.selected = Some(new_path);
                self.mark_mutated();
                self.set_status("Added DirectEntry");
                true
            }
            "add_transition" => {
                let Some(path) = self.selected.clone() else {
                    return false;
                };
                let layer_node = if self
                    .node_at(&path)
                    .is_some_and(|n| matches!(n.kind, Kind::Layer(_)))
                {
                    self.node_at(&path)
                } else {
                    self.enclosing_layer(&path)
                };
                let Some(layer_node) = layer_node else {
                    return false;
                };
                let states = interactions::layer_state_candidates(layer_node);
                let self_id = self.node_at(&path).map(|n| n.id.as_str()).unwrap_or("");
                let target = states
                    .iter()
                    .find(|s| s.id != self_id)
                    .or_else(|| states.first())
                    .map(|s| s.id.clone());
                let Some(to_id) = target else {
                    self.set_error("Layer needs at least one state");
                    return false;
                };
                self.record_undo();
                let tr = interactions::make_transition(&to_id);
                let new_path = self.push_child_and_path(&path, tr);
                self.selected = Some(new_path);
                self.mark_mutated();
                self.set_status("Added Transition");
                true
            }
            "add_condition" => {
                let Some(path) = self.selected.clone() else {
                    return false;
                };
                let Some(inp) = interactions::candidates(&self.project, RefPool::InputsAll)
                    .into_iter()
                    .next()
                else {
                    self.set_error("Add an Input on the Character first");
                    return false;
                };
                self.record_undo();
                let cond = interactions::make_condition(&self.project, &inp.id);
                let new_path = self.push_child_and_path(&path, cond);
                self.selected = Some(new_path);
                self.mark_mutated();
                self.set_status("Added Condition");
                true
            }
            _ => false,
        }
    }

    fn push_child_and_path(&mut self, parent: &NodePath, child: ProjectNode) -> NodePath {
        let idx = self
            .node_at(parent)
            .map(|n| n.children.len())
            .unwrap_or(0);
        if let Some(p) = self.node_at_mut(parent) {
            p.children.push(child);
        }
        match parent {
            NodePath::Rig(v) => {
                let mut next = v.clone();
                next.push(idx);
                NodePath::Rig(next)
            }
            NodePath::Split { file, indices } => {
                let mut next = indices.clone();
                next.push(idx);
                NodePath::Split {
                    file: *file,
                    indices: next,
                }
            }
        }
    }

    fn spatial_parent_rig_indices(&self) -> Vec<usize> {
        match &self.selected {
            Some(NodePath::Rig(indices))
                if walk_node(&self.project.rig, indices)
                    .is_some_and(|n| is_spatial_container(&n.kind)) =>
            {
                indices.clone()
            }
            _ => Vec::new(),
        }
    }

    /// Adds a new `Node` under the selected spatial container (or root `Character`).
    pub fn add_node(&mut self) -> NodePath {
        self.record_undo();
        let mut indices = self.spatial_parent_rig_indices();
        let id = self.project.generate_id("node");
        let child = ProjectNode::new(&id, &id, Kind::Node(Node::default()));
        let parent = walk_node_mut(&mut self.project.rig, &indices).expect("valid rig parent");
        let new_index = parent.children.len();
        parent.children.push(child);
        indices.push(new_index);
        let new_path = NodePath::Rig(indices);
        self.selected = Some(new_path.clone());
        self.mark_mutated();
        self.set_status(format!("Added node `{id}`"));
        new_path
    }

    /// Adds a new `Bone` under the selected spatial container (starting at the
    /// parent bone's tip when nested under a `Bone`, or at canvas center under root).
    pub fn add_bone(&mut self) -> NodePath {
        self.record_undo();
        let mut indices = self.spatial_parent_rig_indices();
        let id = self.project.generate_id("bone");
        let (x, y, rotation) = match walk_node(&self.project.rig, &indices).map(|n| &n.kind) {
            Some(Kind::Bone(parent_bone)) => (parent_bone.length, 0.0, 0.0),
            Some(Kind::Character(c)) => (c.width * 0.5, c.height * 0.5, -std::f32::consts::FRAC_PI_2),
            _ => (0.0, 0.0, 0.0),
        };
        let bone = ProjectNode::new(
            &id,
            &id,
            Kind::Bone(Bone {
                node: NodeProps {
                    x,
                    y,
                    rotation,
                    ..NodeProps::default()
                },
                length: 60.0,
            }),
        );
        let parent = walk_node_mut(&mut self.project.rig, &indices).expect("valid rig parent");
        let new_index = parent.children.len();
        parent.children.push(bone);
        indices.push(new_index);
        let new_path = NodePath::Rig(indices);
        self.selected = Some(new_path.clone());
        self.mark_mutated();
        self.set_status(format!("Added bone `{id}`"));
        new_path
    }

    /// Imports an image file (PNG/JPEG) into the project as a `Texture` + textured
    /// `Sprite` with a quad mesh centered at the canvas (or local origin).
    pub fn import_image_sprite(&mut self, image_path: &Path) -> Result<NodePath> {
        let raw = std::fs::read(image_path)
            .with_context(|| format!("reading {}", image_path.display()))?;
        let decoded = image::load_from_memory(&raw)
            .with_context(|| format!("decoding image {}", image_path.display()))?;
        let (w, h) = (decoded.width() as f32, decoded.height() as f32);

        // Keep PNG bytes verbatim; re-encode other image formats (e.g. JPEG) as PNG.
        let png_bytes = if raw.starts_with(b"\x89PNG\r\n\x1a\n") {
            raw
        } else {
            let mut buf = Vec::new();
            decoded
                .to_rgba8()
                .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
                .context("encoding imported image as PNG")?;
            buf
        };

        let stem = image_path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(sanitize_slug)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "part".into());

        self.record_undo();
        let tex_id = self.project.generate_id(&format!("tex-{stem}"));
        let sprite_id = self.project.generate_id(&stem);
        let tex_rel = unique_texture_path(&self.project, &stem);
        let bin_rel = format!("meshes/{sprite_id}.bin");

        self.project.textures.insert(tex_rel.clone(), png_bytes);
        let tex_node = ProjectNode::new(
            &tex_id,
            &stem,
            Kind::Texture(Texture { source: tex_rel }),
        );
        // Place textures near the top of the Character's children.
        let tex_insert_pos = self
            .project
            .rig
            .children
            .iter()
            .take_while(|c| matches!(c.kind, Kind::Texture(_)))
            .count();

        let mut parent_indices = self.spatial_parent_rig_indices();
        // Account for the Texture insertion shifting top-level rig indices at/after tex_insert_pos.
        if let Some(first) = parent_indices.first_mut()
            && *first >= tex_insert_pos
        {
            *first += 1;
        }
        self.project.rig.children.insert(tex_insert_pos, tex_node);

        let (x, y) = if parent_indices.is_empty() {
            let c = self.canvas_size();
            (c.x * 0.5, c.y * 0.5)
        } else {
            (0.0, 0.0)
        };
        let (positions, uvs, triangles) = build_grid_mesh(Vec2::new(-w * 0.5, -h * 0.5), Vec2::new(w, h), 1, 1);

        let mut sprite = ProjectNode::new(
            &sprite_id,
            &stem,
            Kind::Sprite(Sprite {
                node: NodeProps {
                    x,
                    y,
                    ..NodeProps::default()
                },
                ..Sprite::default()
            }),
        );
        sprite.set_ref(Sprite::KEY_TEXTURE, &tex_id);
        sprite.set_accessor(Sprite::KEY_POSITIONS, AccessorData::from_vec2(&bin_rel, &positions));
        sprite.set_accessor(Sprite::KEY_UVS, AccessorData::from_vec2(&bin_rel, &uvs));
        sprite.set_accessor(Sprite::KEY_TRIANGLES, AccessorData::from_u16(&bin_rel, &triangles));

        let parent = walk_node_mut(&mut self.project.rig, &parent_indices).expect("valid parent");
        let new_index = parent.children.len();
        parent.children.push(sprite);
        parent_indices.push(new_index);
        let new_path = NodePath::Rig(parent_indices);
        self.selected = Some(new_path.clone());
        self.mark_mutated();
        self.set_status(format!("Imported `{stem}` ({w:.0}x{h:.0})"));
        Ok(new_path)
    }

    /// Subdivides the active sprite's mesh into a `cols x rows` regular grid,
    /// updating any attached `SoftBody` pin weights and `Skin` bone weights.
    pub fn subdivide_selected_sprite(&mut self, cols: u32, rows: u32) -> bool {
        let Some(sprite_path) = self.active_sprite_rig_path() else {
            return false;
        };
        let cols = cols.clamp(1, 32);
        let rows = rows.clamp(1, 32);
        let Some(sprite) = walk_node(&self.project.rig, &sprite_path) else {
            return false;
        };
        let Some(pos_acc) = sprite.get_accessor(Sprite::KEY_POSITIONS) else {
            return false;
        };
        let old_pts = pos_acc.as_vec2();
        let Some(&first) = old_pts.first() else {
            return false;
        };
        let (mut min_p, mut max_p) = (first, first);
        for &p in &old_pts[1..] {
            min_p = min_p.min(p);
            max_p = max_p.max(p);
        }
        let size = (max_p - min_p).max(Vec2::splat(1.0));
        let bin_file = pos_acc.file.clone();
        let sprite_id = sprite.id.clone();
        let has_skin = sprite.children.iter().any(|c| matches!(c.kind, Kind::Skin(_)));

        let (positions, uvs, triangles) = build_grid_mesh(min_p, size, cols, rows);
        let pins: Vec<f32> = uvs.iter().map(|uv| uv.y.powf(1.5).max(0.1)).collect();

        self.record_undo();
        if let Some(sprite) = walk_node_mut(&mut self.project.rig, &sprite_path) {
            sprite.set_accessor(
                Sprite::KEY_POSITIONS,
                AccessorData::from_vec2(&bin_file, &positions),
            );
            sprite.set_accessor(Sprite::KEY_UVS, AccessorData::from_vec2(&bin_file, &uvs));
            sprite.set_accessor(
                Sprite::KEY_TRIANGLES,
                AccessorData::from_u16(&bin_file, &triangles),
            );
            for child in &mut sprite.children {
                if matches!(child.kind, Kind::SoftBody(_)) {
                    child.set_accessor(
                        SoftBody::KEY_PIN_WEIGHTS,
                        AccessorData::from_f32(&bin_file, &pins),
                    );
                }
            }
        }
        timeline::resize_deform_tracks(&mut self.project, &sprite_id, positions.len());
        if has_skin {
            let _ = self.recompute_skin_for_sprite(&sprite_path);
        }
        self.mark_mutated();
        self.set_status(format!(
            "Subdivided mesh to {cols}x{rows} ({} vertices)",
            positions.len()
        ));
        true
    }

    /// Attaches a `SoftBody` to the selected `Sprite` (if it doesn't already have one).
    pub fn add_soft_body_to_selected(&mut self) -> Option<NodePath> {
        let sprite_path = self.active_sprite_rig_path()?;
        let sprite = walk_node(&self.project.rig, &sprite_path)?;
        if sprite.children.iter().any(|c| matches!(c.kind, Kind::SoftBody(_))) {
            self.set_error("Sprite already has a SoftBody");
            return None;
        }
        let uv_acc = sprite.get_accessor(Sprite::KEY_UVS)?;
        let pins: Vec<f32> = uv_acc
            .as_vec2()
            .iter()
            .map(|uv| uv.y.powf(1.5).max(0.1))
            .collect();
        let bin_file = uv_acc.file.clone();

        self.record_undo();
        let id = self.project.generate_id("softbody");
        let mut sb = ProjectNode::new(
            &id,
            "sway",
            Kind::SoftBody(SoftBody {
                stiffness: 0.6,
                damping: 0.985,
                iterations: 6,
                anchor_stiffness: 16.0,
                gravity_scale: 0.0,
                inertia_scale: 1.0,
                ..SoftBody::default()
            }),
        );
        sb.set_accessor(
            SoftBody::KEY_PIN_WEIGHTS,
            AccessorData::from_f32(&bin_file, &pins),
        );

        let mut child_path = sprite_path;
        let parent = walk_node_mut(&mut self.project.rig, &child_path)?;
        let idx = parent.children.len();
        parent.children.push(sb);
        child_path.push(idx);
        let path = NodePath::Rig(child_path);
        self.selected = Some(path.clone());
        self.mark_mutated();
        self.set_status("Added SoftBody (use Pin Paint tool to adjust weights)");
        Some(path)
    }

    /// Attaches a `BoneDynamics` spring chain to the selected `Bone`.
    pub fn add_bone_dynamics_to_selected(&mut self) -> Option<NodePath> {
        let Some(NodePath::Rig(mut bone_path)) = self.selected.clone() else {
            return None;
        };
        let bone = walk_node(&self.project.rig, &bone_path)?;
        if !matches!(bone.kind, Kind::Bone(_)) {
            return None;
        }
        if bone
            .children
            .iter()
            .any(|c| matches!(c.kind, Kind::BoneDynamics(_)))
        {
            self.set_error("Bone already has BoneDynamics");
            return None;
        }
        // Count contiguous child bone chain starting from this bone.
        let mut chain_len = 1u32;
        let mut cursor = bone;
        while let Some(next_bone) = cursor.children.iter().find(|c| matches!(c.kind, Kind::Bone(_))) {
            chain_len += 1;
            cursor = next_bone;
        }

        self.record_undo();
        let id = self.project.generate_id("dynamics");
        let bd = ProjectNode::new(
            &id,
            "sway",
            Kind::BoneDynamics(BoneDynamics {
                chain_length: chain_len,
                ..BoneDynamics::default()
            }),
        );
        let parent = walk_node_mut(&mut self.project.rig, &bone_path)?;
        let idx = parent.children.len();
        parent.children.push(bd);
        bone_path.push(idx);
        let path = NodePath::Rig(bone_path);
        self.selected = Some(path.clone());
        self.mark_mutated();
        self.set_status(format!("Added BoneDynamics (chain length {chain_len})"));
        Some(path)
    }

    /// Auto-binds the active `Sprite` to all `Bone`s in the rig using smooth
    /// inverse-distance weights (up to 4 nearest bones per vertex).
    pub fn auto_bind_skin_to_selected(&mut self) -> Result<NodePath> {
        let Some(sprite_path) = self.active_sprite_rig_path() else {
            bail!("select a Sprite first");
        };
        let bones = self.collect_rig_bones();
        if bones.is_empty() {
            bail!("add at least one Bone before binding a Skin");
        }
        self.record_undo();
        let skin_path = self.recompute_skin_for_sprite(&sprite_path)?;
        self.selected = Some(skin_path.clone());
        self.mark_mutated();
        self.set_status(format!("Bound Skin to {} bone(s)", bones.len()));
        Ok(skin_path)
    }

    fn recompute_skin_for_sprite(&mut self, sprite_path: &[usize]) -> Result<NodePath> {
        // Ensure every bone has a non-empty stable ID so SkinBone can reference it.
        let mut bone_paths_needing_id = Vec::new();
        collect_bones_missing_id(&self.project.rig, &mut Vec::new(), &mut bone_paths_needing_id);
        for bpath in bone_paths_needing_id {
            let new_id = self.project.generate_id("bone");
            if let Some(b) = walk_node_mut(&mut self.project.rig, &bpath) {
                b.id = new_id;
            }
        }

        let bones = self.collect_rig_bones();
        if bones.is_empty() {
            bail!("no bones in rig");
        }
        let sprite_world = self.world_transform_of_rig_path(sprite_path);
        let sprite = walk_node(&self.project.rig, sprite_path).context("sprite missing")?;
        let pos_acc = sprite
            .get_accessor(Sprite::KEY_POSITIONS)
            .context("sprite has no positions")?;
        let bin_file = pos_acc.file.clone();
        let local_pts = pos_acc.as_vec2();

        let mut bone_indices = Vec::with_capacity(local_pts.len());
        let mut weights = Vec::with_capacity(local_pts.len());

        for pt in local_pts {
            let wp = sprite_world.transform_point2(pt);
            let mut scored: Vec<(usize, f32)> = bones
                .iter()
                .enumerate()
                .map(|(idx, (_, start, tip))| {
                    let d = point_to_segment_distance(wp, *start, *tip);
                    (idx, 1.0 / (d * d + 16.0))
                })
                .collect();
            scored.sort_by(|a, b| b.1.total_cmp(&a.1));
            scored.truncate(4);
            let sum: f32 = scored.iter().map(|(_, w)| *w).sum();
            let mut idx4 = [0u8; 4];
            let mut w4 = [0u8; 4];
            let mut assigned = 0u16;
            for (slot, &(b_idx, raw_w)) in scored.iter().enumerate() {
                idx4[slot] = b_idx.min(255) as u8;
                let norm = if sum > 0.0 { raw_w / sum } else { 0.0 };
                let q = (norm * 255.0).round() as u16;
                w4[slot] = q.min(255) as u8;
                assigned += u16::from(w4[slot]);
            }
            // Adjust primary bone so weights sum to 255 cleanly.
            if assigned != 255 && !scored.is_empty() {
                let diff = 255i32 - i32::from(assigned);
                w4[0] = (i32::from(w4[0]) + diff).clamp(0, 255) as u8;
            }
            bone_indices.push(idx4);
            weights.push(w4);
        }

        let mut skin_node = ProjectNode::new("", "skin", Kind::Skin(Skin::default()));
        skin_node.set_accessor(
            Skin::KEY_BONE_INDICES,
            AccessorData::from_u8x4(&bin_file, &bone_indices, false),
        );
        skin_node.set_accessor(
            Skin::KEY_WEIGHTS,
            AccessorData::from_u8x4(&bin_file, &weights, true),
        );
        for (bone_id, _, _) in &bones {
            let mut sb = ProjectNode::new("", "", Kind::SkinBone(SkinBone::default()));
            sb.set_ref(SkinBone::KEY_BONE, bone_id);
            skin_node.children.push(sb);
        }

        let sprite_mut = walk_node_mut(&mut self.project.rig, sprite_path).context("sprite missing")?;
        let mut skin_rig_path = sprite_path.to_vec();
        if let Some(existing) = sprite_mut
            .children
            .iter()
            .position(|c| matches!(c.kind, Kind::Skin(_)))
        {
            sprite_mut.children[existing] = skin_node;
            skin_rig_path.push(existing);
        } else {
            let idx = sprite_mut.children.len();
            sprite_mut.children.push(skin_node);
            skin_rig_path.push(idx);
        }
        Ok(NodePath::Rig(skin_rig_path))
    }

    /// Attaches a `ClipMask` referencing the first other `Sprite` in the rig.
    pub fn add_clip_mask_to_selected(&mut self) -> Option<NodePath> {
        let sprite_path = self.active_sprite_rig_path()?;
        let self_id = walk_node(&self.project.rig, &sprite_path)?.id.clone();
        let mut other_sprite_id = None;
        find_first_other_sprite(&self.project.rig, &self_id, &mut other_sprite_id);
        let Some(source_id) = other_sprite_id else {
            self.set_error("Need another Sprite with an ID to use as a ClipMask");
            return None;
        };
        self.record_undo();
        let mut mask = ProjectNode::new("", "clip", Kind::ClipMask(ClipMask::default()));
        mask.set_ref(ClipMask::KEY_SOURCE, &source_id);
        let mut child_path = sprite_path;
        let parent = walk_node_mut(&mut self.project.rig, &child_path)?;
        let idx = parent.children.len();
        parent.children.push(mask);
        child_path.push(idx);
        let path = NodePath::Rig(child_path);
        self.selected = Some(path.clone());
        self.mark_mutated();
        self.set_status(format!("Added ClipMask from `{source_id}`"));
        Some(path)
    }

    /// Moves the selected rig node up (`-1`) or down (`+1`) among its siblings.
    pub fn move_selected_sibling(&mut self, delta: isize) -> bool {
        let Some(NodePath::Rig(mut indices)) = self.selected.clone() else {
            return false;
        };
        let Some((&idx, parent_idx)) = indices.split_last() else {
            return false;
        };
        let target = idx as isize + delta;
        let Some(parent) = walk_node(&self.project.rig, parent_idx) else {
            return false;
        };
        if target < 0 || (target as usize) >= parent.children.len() {
            return false;
        }
        let target = target as usize;
        self.record_undo();
        let parent_mut = walk_node_mut(&mut self.project.rig, parent_idx).expect("parent exists");
        parent_mut.children.swap(idx, target);
        *indices.last_mut().unwrap() = target;
        self.selected = Some(NodePath::Rig(indices));
        self.mark_mutated();
        true
    }

    /// Reparents the selected spatial node into its immediately preceding sibling
    /// (`indent = true`) or up one level to its grandparent (`indent = false`),
    /// preserving its world transform so it stays stationary on canvas.
    pub fn reparent_selected_step(&mut self, indent: bool) -> bool {
        let Some(NodePath::Rig(indices)) = self.selected.clone() else {
            return false;
        };
        let Some((&idx, parent_idx)) = indices.split_last() else {
            return false;
        };
        let Some(node) = walk_node(&self.project.rig, &indices) else {
            return false;
        };
        if !matches!(node.kind, Kind::Node(_) | Kind::Sprite(_) | Kind::Bone(_)) {
            return false;
        }

        let target_parent_path: Vec<usize> = if indent {
            if idx == 0 {
                return false;
            }
            let mut p = parent_idx.to_vec();
            p.push(idx - 1);
            if !walk_node(&self.project.rig, &p)
                .is_some_and(|n| is_spatial_container(&n.kind))
            {
                return false;
            }
            p
        } else {
            if parent_idx.is_empty() {
                return false;
            }
            parent_idx[..parent_idx.len() - 1].to_vec()
        };

        let old_world = self.world_transform_of_rig_path(&indices);
        let new_parent_world = self.world_transform_of_rig_path(&target_parent_path);

        self.record_undo();
        let mut removed = walk_node_mut(&mut self.project.rig, parent_idx)
            .expect("parent exists")
            .children
            .remove(idx);

        // Preserve world position/rotation/scale in the new parent's local space.
        let rel = new_parent_world.inverse() * old_world;
        if let Some(props) = node_props_mut(&mut removed.kind) {
            let (scale, angle, translation) = decompose_affine2(rel);
            props.x = translation.x;
            props.y = translation.y;
            props.rotation = angle;
            props.scale_x = scale.x;
            props.scale_y = scale.y;
        }

        let new_parent =
            walk_node_mut(&mut self.project.rig, &target_parent_path).expect("target parent");
        let new_idx = new_parent.children.len();
        new_parent.children.push(removed);
        let mut new_path = target_parent_path;
        new_path.push(new_idx);
        self.selected = Some(NodePath::Rig(new_path));
        self.mark_mutated();
        self.set_status(if indent { "Nested under sibling" } else { "Moved up one level" });
        true
    }

    /// Deletes the currently selected node (unless it is the root `Character`).
    pub fn delete_selected(&mut self) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        match path {
            NodePath::Rig(indices) => {
                let Some((&last, parent_indices)) = indices.split_last() else {
                    return false;
                };
                self.record_undo();
                let parent =
                    walk_node_mut(&mut self.project.rig, parent_indices).expect("parent exists");
                let removed = parent.children.remove(last);
                self.selected = Some(NodePath::Rig(parent_indices.to_vec()));
                self.mark_mutated();
                self.set_status(format!("Deleted {}", display_label(&removed)));
                true
            }
            NodePath::Split { file, indices } => {
                if indices.is_empty() {
                    if file >= self.project.files.len() {
                        return false;
                    }
                    self.record_undo();
                    let removed = self.project.files.remove(file);
                    self.selected = Some(NodePath::root());
                    self.mark_mutated();
                    self.set_status(format!("Removed {}", removed.path));
                    true
                } else {
                    let Some((&last, parent_indices)) = indices.split_last() else {
                        return false;
                    };
                    self.record_undo();
                    let parent =
                        walk_node_mut(&mut self.project.files[file].root, parent_indices)
                            .expect("parent exists");
                    let removed = parent.children.remove(last);
                    self.selected = Some(NodePath::Split {
                        file,
                        indices: parent_indices.to_vec(),
                    });
                    self.mark_mutated();
                    self.set_status(format!("Deleted {}", display_label(&removed)));
                    true
                }
            }
        }
    }

    /// Picks the topmost selectable Bone or Sprite under `char_pos`.
    pub fn pick_at(&self, char_pos: Vec2, zoom: f32) -> Option<NodePath> {
        let bone_radius = 10.0 / zoom.max(0.1);
        let mut best_bone: Option<(f32, Vec<usize>)> = None;
        let mut sprites: Vec<(i32, usize, Vec<usize>, Affine2)> = Vec::new();
        let mut order_counter = 0usize;
        collect_pickables(
            &self.project.rig,
            Affine2::IDENTITY,
            &mut Vec::new(),
            char_pos,
            bone_radius,
            &mut best_bone,
            &mut sprites,
            &mut order_counter,
        );
        if let Some((_, bpath)) = best_bone {
            return Some(NodePath::Rig(bpath));
        }
        // Check sprites front-to-back (higher draw_order first, then later in tree).
        sprites.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        for (_, _, spath, world) in sprites {
            let Some(node) = walk_node(&self.project.rig, &spath) else {
                continue;
            };
            if let (Some(pos_acc), Some(tri_acc)) = (
                node.get_accessor(Sprite::KEY_POSITIONS),
                node.get_accessor(Sprite::KEY_TRIANGLES),
            ) {
                let pts: Vec<Vec2> = pos_acc
                    .as_vec2()
                    .into_iter()
                    .map(|p| world.transform_point2(p))
                    .collect();
                for tri in tri_acc.as_indices().as_chunks::<3>().0 {
                    let [a, b, c] = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
                    if a < pts.len()
                        && b < pts.len()
                        && c < pts.len()
                        && point_in_triangle(char_pos, pts[a], pts[b], pts[c])
                    {
                        return Some(NodePath::Rig(spath));
                    }
                }
            }
        }
        None
    }

    /// Returns whether `char_pos` is over the selected bone's tip handle.
    pub fn hit_selected_bone_tip(&self, char_pos: Vec2, zoom: f32) -> bool {
        let Some(tip) = self.edit_overlay().selected_bone_tip else {
            return false;
        };
        char_pos.distance(tip) <= 12.0 / zoom.max(0.1)
    }

    /// Translates the selected spatial node by `delta_world` in character pixels.
    pub fn translate_selected_by_world_delta(&mut self, delta_world: Vec2) -> bool {
        let Some(NodePath::Rig(indices)) = self.selected.clone() else {
            return false;
        };
        if indices.is_empty() {
            return false;
        }
        let Some(node) = walk_node(&self.project.rig, &indices) else {
            return false;
        };
        if node.locked || node.kind.node().is_none() {
            return false;
        }
        let parent_world = self.world_transform_of_rig_path(&indices[..indices.len() - 1]);
        let local_delta = parent_world.inverse().transform_vector2(delta_world);
        if local_delta.length_squared() < 1e-8 {
            return false;
        }
        if self.auto_key && self.active_anim_file.is_some() {
            let mut props = *node.kind.node().expect("checked above");
            if let Some(anim) = self.active_anim_file.and_then(|f| self.project.files.get(f))
                && !node.id.is_empty()
            {
                apply_anim_props(&anim.root, &node.id, self.playhead, &mut props);
            }
            props.x += local_delta.x;
            props.y += local_delta.y;
            return self.write_animated_transform(&NodePath::Rig(indices), props);
        }
        self.record_undo_mergeable(UndoMergeKey::Transform(NodePath::Rig(indices.clone())));
        if let Some(node) = walk_node_mut(&mut self.project.rig, &indices)
            && let Some(props) = node_props_mut(&mut node.kind)
        {
            props.x += local_delta.x;
            props.y += local_delta.y;
        }
        self.mark_mutated();
        true
    }

    /// Rotates and resizes the selected `Bone` so its tip lands at `char_pos`.
    pub fn drag_selected_bone_tip(&mut self, char_pos: Vec2) -> bool {
        let Some(NodePath::Rig(indices)) = self.selected.clone() else {
            return false;
        };
        if indices.is_empty() {
            return false;
        }
        let Some(node) = walk_node(&self.project.rig, &indices) else {
            return false;
        };
        if node.locked || !matches!(node.kind, Kind::Bone(_)) {
            return false;
        }
        let parent_world = self.world_transform_of_rig_path(&indices[..indices.len() - 1]);
        let tip_in_parent = parent_world.inverse().transform_point2(char_pos);
        let Some(setup_props) = node.kind.node() else {
            return false;
        };
        let mut props = *setup_props;
        if let Some(anim) = self.active_anim_file.and_then(|f| self.project.files.get(f))
            && !node.id.is_empty()
        {
            apply_anim_props(&anim.root, &node.id, self.playhead, &mut props);
        }
        let vec = tip_in_parent - Vec2::new(props.x, props.y);
        let len = vec.length().clamp(2.0, 2000.0);
        let angle = vec.y.atan2(vec.x);

        if self.auto_key && self.active_anim_file.is_some() {
            props.rotation = angle;
            return self.write_animated_transform(&NodePath::Rig(indices), props);
        }
        self.record_undo_mergeable(UndoMergeKey::BoneTip(NodePath::Rig(indices.clone())));
        if let Some(node) = walk_node_mut(&mut self.project.rig, &indices)
            && let Kind::Bone(b) = &mut node.kind
        {
            b.node.rotation = angle;
            b.length = len;
        }
        self.mark_mutated();
        true
    }

    /// Picks the nearest vertex of the active sprite within screen grab radius.
    pub fn pick_active_sprite_vertex(&self, char_pos: Vec2, zoom: f32) -> Option<usize> {
        let max_dist = 12.0 / zoom.max(0.1);
        let overlay = self.edit_overlay();
        overlay
            .selected_vertices
            .iter()
            .enumerate()
            .filter_map(|(i, &(p, _))| {
                let d = p.distance(char_pos);
                (d <= max_dist).then_some((i, d))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    /// Moves a single vertex of the active sprite so it lands at `char_pos`.
    /// When `deform_mode` is on with an active animation, records a `KeyDeform`
    /// vertex offset at the playhead instead of modifying the rest mesh.
    pub fn move_active_sprite_vertex(&mut self, vertex_idx: usize, char_pos: Vec2) -> bool {
        let Some(sprite_path) = self.active_sprite_rig_path() else {
            return false;
        };
        let world = self.world_transform_of_rig_path(&sprite_path);
        let local = world.inverse().transform_point2(char_pos);
        let Some(sprite) = walk_node(&self.project.rig, &sprite_path) else {
            return false;
        };
        if sprite.locked {
            return false;
        }
        let Some(acc) = sprite.get_accessor(Sprite::KEY_POSITIONS) else {
            return false;
        };
        let mut pts = acc.as_vec2();
        if vertex_idx >= pts.len() {
            return false;
        }

        if self.deform_mode
            && let Some(anim_file) = self.active_anim_file
        {
            let rest = pts[vertex_idx];
            let vertex_count = pts.len();
            let sprite_id = self.ensure_rig_node_id(&sprite_path, "sprite");
            let bin_file = {
                let sp = walk_node(&self.project.rig, &sprite_path).expect("sprite exists");
                timeline::sprite_bin_file(sp)
            };
            let mut offsets = timeline::sample_deform_offsets(
                &self.project.files[anim_file].root,
                &sprite_id,
                vertex_count,
                self.playhead,
            );
            offsets[vertex_idx] = local - rest;

            self.record_undo_mergeable(UndoMergeKey::DeformEdit(
                anim_file,
                NodePath::Rig(sprite_path),
                vertex_idx,
            ));
            let (t_idx, k_idx) = timeline::upsert_deform_key(
                &mut self.project.files[anim_file].root,
                &sprite_id,
                &bin_file,
                self.playhead,
                &offsets,
            );
            self.selected_key = Some((t_idx, k_idx));
            self.mark_mutated();
            return true;
        }

        let bin_file = acc.file.clone();
        pts[vertex_idx] = local;

        self.record_undo_mergeable(UndoMergeKey::VertexEdit(
            NodePath::Rig(sprite_path.clone()),
            vertex_idx,
        ));
        if let Some(sprite) = walk_node_mut(&mut self.project.rig, &sprite_path) {
            sprite.set_accessor(
                Sprite::KEY_POSITIONS,
                AccessorData::from_vec2(&bin_file, &pts),
            );
        }
        self.mark_mutated();
        true
    }

    /// Paints `SoftBody.pin_weights` for vertices of the active sprite within
    /// `radius` (in character pixels) of `char_pos`.
    pub fn paint_pin_weight_at(
        &mut self,
        char_pos: Vec2,
        radius: f32,
        target_weight: f32,
        strength: f32,
    ) -> bool {
        let Some(sprite_path) = self.active_sprite_rig_path() else {
            return false;
        };
        let world = self.world_transform_of_rig_path(&sprite_path);
        let Some(sprite) = walk_node(&self.project.rig, &sprite_path) else {
            return false;
        };
        if sprite.locked {
            return false;
        }
        let Some(pos_acc) = sprite.get_accessor(Sprite::KEY_POSITIONS) else {
            return false;
        };
        let Some(sb_idx) = sprite
            .children
            .iter()
            .position(|c| matches!(c.kind, Kind::SoftBody(_)))
        else {
            return false;
        };
        let Some(pin_acc) = sprite.children[sb_idx].get_accessor(SoftBody::KEY_PIN_WEIGHTS) else {
            return false;
        };
        let pts = pos_acc.as_vec2();
        let mut pins = pin_acc.as_f32();
        if pts.len() != pins.len() {
            return false;
        }
        let bin_file = pin_acc.file.clone();
        let radius = radius.max(1.0);
        let target = target_weight.clamp(0.0, 1.0);
        let mut changed = false;

        for (pt, pin) in pts.iter().zip(&mut pins) {
            let d = world.transform_point2(*pt).distance(char_pos);
            if d <= radius {
                let falloff = 1.0 - (d / radius);
                let blend = (strength * falloff).clamp(0.0, 1.0);
                let next = (*pin + (target - *pin) * blend).clamp(0.0, 1.0);
                if (next - *pin).abs() > 1e-4 {
                    *pin = next;
                    changed = true;
                }
            }
        }
        if !changed {
            return false;
        }

        self.record_undo_mergeable(UndoMergeKey::PinPaint(NodePath::Rig(sprite_path.clone())));
        if let Some(sprite) = walk_node_mut(&mut self.project.rig, &sprite_path) {
            sprite.children[sb_idx].set_accessor(
                SoftBody::KEY_PIN_WEIGHTS,
                AccessorData::from_f32(&bin_file, &pins),
            );
        }
        self.mark_mutated();
        true
    }

    // --- Timeline & Animation Authoring ---

    pub fn timeline_snapshot(&self) -> TimelineSnapshot {
        let animations = timeline::list_animations(&self.project);
        let active_index = self
            .active_anim_file
            .and_then(|f| animations.iter().position(|a| a.file_index == f));
        let active_entry = active_index.map(|i| &animations[i]);
        let active_runtime_index = active_entry.map(|e| e.runtime_index);
        let (duration, loop_mode, fps, tracks, selected_key) = match active_entry {
            Some(entry) => {
                let anim_node = &self.project.files[entry.file_index].root;
                let tracks = timeline::track_rows(anim_node, entry.duration);
                let sel = self
                    .selected_key
                    .and_then(|(t, k)| timeline::selected_key_info(anim_node, t, k));
                (entry.duration, entry.loop_mode, entry.fps, tracks, sel)
            }
            None => (0.0, LoopMode::Loop, 60.0, Vec::new(), None),
        };
        TimelineSnapshot {
            animations,
            active_index,
            active_runtime_index,
            duration,
            loop_mode,
            fps,
            playhead: self.playhead,
            playing: self.playing,
            auto_key: self.auto_key,
            deform_mode: self.deform_mode,
            tracks,
            selected_key,
        }
    }

    pub fn active_runtime_animation(&self) -> Option<(usize, f32)> {
        let anim_file = self.active_anim_file?;
        let animations = timeline::list_animations(&self.project);
        let entry = animations.iter().find(|a| a.file_index == anim_file)?;
        Some((entry.runtime_index, self.playhead))
    }

    pub fn is_timeline_playing(&self) -> bool {
        self.playing && self.active_anim_file.is_some()
    }

    pub fn create_animation(&mut self) -> usize {
        self.record_undo();
        let split = timeline::make_new_animation(&self.project, "anim");
        let name = split.root.name.clone();
        let file_idx = self.project.files.len();
        self.project.files.push(split);
        self.active_anim_file = Some(file_idx);
        self.playhead = 0.0;
        self.playing = false;
        self.play_reverse = false;
        self.selected_key = None;
        self.mark_mutated();
        self.set_status(format!("Created animation `{name}`"));
        file_idx
    }

    pub fn select_animation(&mut self, list_index: Option<usize>) {
        let animations = timeline::list_animations(&self.project);
        match list_index.and_then(|i| animations.get(i)) {
            Some(entry) => {
                self.active_anim_file = Some(entry.file_index);
                self.playhead = self.playhead.clamp(0.0, entry.duration.max(0.0));
                self.playing = false;
                self.play_reverse = false;
                self.selected_key = None;
            }
            None => {
                self.active_anim_file = None;
                self.playhead = 0.0;
                self.playing = false;
                self.play_reverse = false;
                self.selected_key = None;
            }
        }
    }

    pub fn set_active_animation_props(
        &mut self,
        duration: f32,
        loop_mode: LoopMode,
        fps: f32,
    ) -> bool {
        let Some(file_idx) = self.active_anim_file else {
            return false;
        };
        let duration = duration.clamp(0.0, 300.0);
        let fps = fps.clamp(1.0, 240.0);
        let unchanged = match &self.project.files[file_idx].root.kind {
            Kind::Animation(a) => {
                (a.duration - duration).abs() < 1e-4
                    && a.loop_mode == loop_mode
                    && (a.fps - fps).abs() < 1e-4
            }
            _ => true,
        };
        if unchanged {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::AnimProps(file_idx));
        if let Kind::Animation(a) = &mut self.project.files[file_idx].root.kind {
            a.duration = duration;
            a.loop_mode = loop_mode;
            a.fps = fps;
        }
        self.playhead = self.playhead.clamp(0.0, duration.max(0.0));
        self.mark_mutated();
        true
    }

    pub fn set_playhead(&mut self, time: f32) {
        let max_t = self
            .active_anim_file
            .and_then(|f| self.project.files.get(f))
            .and_then(|f| match &f.root.kind {
                Kind::Animation(a) => Some(a.duration.max(0.0)),
                _ => None,
            })
            .unwrap_or(0.0);
        self.playhead = time.clamp(0.0, max_t);
    }

    pub fn toggle_timeline_playing(&mut self) -> bool {
        if self.active_anim_file.is_none() {
            self.playing = false;
            return false;
        }
        self.playing = !self.playing;
        self.playing
    }

    pub fn step_timeline_playback(&mut self, dt: f32) -> bool {
        if !self.playing {
            return false;
        }
        let Some(file_idx) = self.active_anim_file else {
            self.playing = false;
            return false;
        };
        let Kind::Animation(anim) = &self.project.files[file_idx].root.kind else {
            self.playing = false;
            return false;
        };
        let duration = anim.duration;
        if duration <= 1e-5 {
            self.playhead = 0.0;
            self.playing = false;
            return false;
        }
        match anim.loop_mode {
            LoopMode::Once => {
                self.playhead += dt;
                if self.playhead >= duration {
                    self.playhead = duration;
                    self.playing = false;
                }
            }
            LoopMode::Loop => {
                self.playhead = (self.playhead + dt) % duration;
            }
            LoopMode::PingPong => {
                if self.play_reverse {
                    self.playhead -= dt;
                    if self.playhead <= 0.0 {
                        self.playhead = (-self.playhead).min(duration);
                        self.play_reverse = false;
                    }
                } else {
                    self.playhead += dt;
                    if self.playhead >= duration {
                        self.playhead = (duration - (self.playhead - duration)).max(0.0);
                        self.play_reverse = true;
                    }
                }
            }
        }
        true
    }

    pub fn set_auto_key(&mut self, on: bool) {
        self.auto_key = on;
    }

    pub fn set_deform_mode(&mut self, on: bool) {
        self.deform_mode = on;
    }

    fn ensure_rig_node_id(&mut self, path: &[usize], prefix: &str) -> String {
        if let Some(node) = walk_node(&self.project.rig, path)
            && !node.id.is_empty()
        {
            return node.id.clone();
        }
        let new_id = self.project.generate_id(prefix);
        if let Some(node) = walk_node_mut(&mut self.project.rig, path) {
            node.id = new_id.clone();
        }
        new_id
    }

    fn write_animated_transform(&mut self, path: &NodePath, props: NodeProps) -> bool {
        let Some(anim_file) = self.active_anim_file else {
            return false;
        };
        let NodePath::Rig(indices) = path else {
            return false;
        };
        if walk_node(&self.project.rig, indices).is_none_or(|n| n.kind.node().is_none()) {
            return false;
        }
        let target_id = self.ensure_rig_node_id(indices, "node");
        self.record_undo_mergeable(UndoMergeKey::AnimKey(anim_file, target_id.clone()));
        let anim_root = &mut self.project.files[anim_file].root;
        let t = self.playhead;
        let mut last = None;
        for (name, val) in [
            ("x", props.x),
            ("y", props.y),
            ("rotation", props.rotation),
            ("scale_x", props.scale_x),
            ("scale_y", props.scale_y),
            ("opacity", props.opacity),
        ] {
            last = Some(timeline::upsert_float_key(anim_root, &target_id, name, t, val));
        }
        self.selected_key = last;
        self.mark_mutated();
        true
    }

    /// Records `KeyFloat` keyframes for the selected node's current transform/opacity
    /// into the active animation at the playhead.
    pub fn key_selected_transform(&mut self) -> bool {
        if self.active_anim_file.is_none() {
            self.set_error("Select or create an animation first");
            return false;
        }
        let Some(path) = self.selected.clone() else {
            self.set_error("Select a Node, Sprite, or Bone first");
            return false;
        };
        let Some(insp) = self.selected_inspector() else {
            return false;
        };
        let Some(tr) = insp.transform else {
            self.set_error("Selected component has no Transform to key");
            return false;
        };
        let ok = self.write_animated_transform(
            &path,
            NodeProps {
                x: tr.x,
                y: tr.y,
                rotation: tr.rotation_deg.to_radians(),
                scale_x: tr.scale_x,
                scale_y: tr.scale_y,
                opacity: tr.opacity,
            },
        );
        if ok {
            self.set_status(format!("Keyed transform at {:.2}s", self.playhead));
        }
        ok
    }

    /// Records a `KeyDeform` snapshot for the active sprite at the playhead.
    pub fn key_selected_deform(&mut self) -> bool {
        let Some(anim_file) = self.active_anim_file else {
            self.set_error("Select or create an animation first");
            return false;
        };
        let Some(sprite_path) = self.active_sprite_rig_path() else {
            self.set_error("Select a Sprite first");
            return false;
        };
        let Some(vcount) = walk_node(&self.project.rig, &sprite_path)
            .and_then(|s| s.get_accessor(Sprite::KEY_POSITIONS))
            .map(|a| a.count as usize)
        else {
            return false;
        };
        self.record_undo();
        let sprite_id = self.ensure_rig_node_id(&sprite_path, "sprite");
        let bin_file = {
            let sp = walk_node(&self.project.rig, &sprite_path).expect("sprite exists");
            timeline::sprite_bin_file(sp)
        };
        let offsets = timeline::sample_deform_offsets(
            &self.project.files[anim_file].root,
            &sprite_id,
            vcount,
            self.playhead,
        );
        let (t_idx, k_idx) = timeline::upsert_deform_key(
            &mut self.project.files[anim_file].root,
            &sprite_id,
            &bin_file,
            self.playhead,
            &offsets,
        );
        self.selected_key = Some((t_idx, k_idx));
        self.mark_mutated();
        self.set_status(format!("Keyed deform at {:.2}s", self.playhead));
        true
    }

    /// Resets the active sprite's `KeyDeform` offsets at the playhead to zero.
    pub fn reset_selected_deform(&mut self) -> bool {
        let Some(anim_file) = self.active_anim_file else {
            return false;
        };
        let Some(sprite_path) = self.active_sprite_rig_path() else {
            return false;
        };
        let Some(vcount) = walk_node(&self.project.rig, &sprite_path)
            .and_then(|s| s.get_accessor(Sprite::KEY_POSITIONS))
            .map(|a| a.count as usize)
        else {
            return false;
        };
        self.record_undo();
        let sprite_id = self.ensure_rig_node_id(&sprite_path, "sprite");
        let bin_file = {
            let sp = walk_node(&self.project.rig, &sprite_path).expect("sprite exists");
            timeline::sprite_bin_file(sp)
        };
        let zeros = vec![Vec2::ZERO; vcount];
        let (t_idx, k_idx) = timeline::upsert_deform_key(
            &mut self.project.files[anim_file].root,
            &sprite_id,
            &bin_file,
            self.playhead,
            &zeros,
        );
        self.selected_key = Some((t_idx, k_idx));
        self.mark_mutated();
        self.set_status(format!("Reset deform offsets at {:.2}s", self.playhead));
        true
    }

    pub fn select_timeline_key(&mut self, track_index: usize, key_index: usize) {
        let Some(file_idx) = self.active_anim_file else {
            return;
        };
        if let Some(info) =
            timeline::selected_key_info(&self.project.files[file_idx].root, track_index, key_index)
        {
            self.playhead = info.time;
            self.playing = false;
            self.selected_key = Some((track_index, key_index));
        }
    }

    pub fn set_selected_key_interpolation(&mut self, interp: Interpolation) -> bool {
        let Some(file_idx) = self.active_anim_file else {
            return false;
        };
        let Some((t_idx, k_idx)) = self.selected_key else {
            return false;
        };
        self.record_undo();
        if timeline::set_key_interpolation(
            &mut self.project.files[file_idx].root,
            t_idx,
            k_idx,
            interp,
        ) {
            self.mark_mutated();
            self.set_status(format!("Set interpolation to {interp:?}"));
            return true;
        }
        false
    }

    pub fn delete_selected_key(&mut self) -> bool {
        let Some(file_idx) = self.active_anim_file else {
            return false;
        };
        let Some((t_idx, k_idx)) = self.selected_key else {
            return false;
        };
        self.record_undo();
        if timeline::delete_key(&mut self.project.files[file_idx].root, t_idx, k_idx) {
            self.selected_key = None;
            self.mark_mutated();
            self.set_status("Deleted keyframe");
            return true;
        }
        false
    }

    fn world_transform_of_rig_path(&self, indices: &[usize]) -> Affine2 {
        let anim_node = self
            .active_anim_file
            .and_then(|f| self.project.files.get(f))
            .map(|f| &f.root);
        let mut world = Affine2::IDENTITY;
        let mut cur = &self.project.rig;
        for &i in indices {
            let Some(next) = cur.children.get(i) else {
                break;
            };
            cur = next;
            if let Some(setup) = cur.kind.node() {
                let mut p = *setup;
                if let Some(anim) = anim_node
                    && !cur.id.is_empty()
                {
                    apply_anim_props(anim, &cur.id, self.playhead, &mut p);
                }
                world *= Affine2::from_scale_angle_translation(
                    Vec2::new(p.scale_x, p.scale_y),
                    p.rotation,
                    Vec2::new(p.x, p.y),
                );
            }
        }
        world
    }

    fn collect_rig_bones(&self) -> Vec<(String, Vec2, Vec2)> {
        let mut out = Vec::new();
        collect_bones(&self.project.rig, Affine2::IDENTITY, &mut out);
        out
    }

    /// Computes Edit-mode overlay geometry at the current setup or animated pose.
    pub fn edit_overlay(&self) -> EditOverlayData {
        let (canvas, origin) = match &self.project.rig.kind {
            Kind::Character(c) => (
                Vec2::new(c.width.max(1.0), c.height.max(1.0)),
                Vec2::new(c.origin_x, c.origin_y),
            ),
            _ => (Vec2::splat(512.0), Vec2::new(0.5, 1.0)),
        };

        let active_sprite = self.active_sprite_rig_path();
        let anim_node = self
            .active_anim_file
            .and_then(|f| self.project.files.get(f))
            .map(|f| &f.root);
        let mut data = EditOverlayData {
            canvas,
            origin,
            bones: Vec::new(),
            selected_wireframe: Vec::new(),
            selected_vertices: Vec::new(),
            hit_area_outline: Vec::new(),
            selected_origin: None,
            selected_bone_tip: None,
            selected_bounds: None,
        };
        let mut path = Vec::new();
        collect_overlay(
            &self.project.rig,
            Affine2::IDENTITY,
            &mut path,
            self.selected.as_ref(),
            active_sprite.as_deref(),
            anim_node,
            self.playhead,
            &mut data,
        );
        data
    }
}

fn apply_anim_props(anim: &ProjectNode, target_id: &str, time: f32, p: &mut NodeProps) {
    if let Some(v) = timeline::sample_float_track(anim, target_id, "x", time) {
        p.x = v;
    }
    if let Some(v) = timeline::sample_float_track(anim, target_id, "y", time) {
        p.y = v;
    }
    if let Some(v) = timeline::sample_float_track(anim, target_id, "rotation", time) {
        p.rotation = v;
    }
    if let Some(v) = timeline::sample_float_track(anim, target_id, "scale_x", time) {
        p.scale_x = v;
    }
    if let Some(v) = timeline::sample_float_track(anim, target_id, "scale_y", time) {
        p.scale_y = v;
    }
    if let Some(v) = timeline::sample_float_track(anim, target_id, "opacity", time) {
        p.opacity = v;
    }
}

fn build_grid_mesh(origin: Vec2, size: Vec2, cols: u32, rows: u32) -> (Vec<Vec2>, Vec<Vec2>, Vec<u16>) {
    let mut positions = Vec::with_capacity(((cols + 1) * (rows + 1)) as usize);
    let mut uvs = Vec::with_capacity(((cols + 1) * (rows + 1)) as usize);
    for r in 0..=rows {
        for c in 0..=cols {
            let u = c as f32 / cols as f32;
            let v = r as f32 / rows as f32;
            positions.push(origin + Vec2::new(u * size.x, v * size.y));
            uvs.push(Vec2::new(u, v));
        }
    }
    let mut triangles = Vec::with_capacity((cols * rows * 6) as usize);
    let stride = (cols + 1) as u16;
    for r in 0..rows as u16 {
        for c in 0..cols as u16 {
            let i = r * stride + c;
            triangles.extend([i, i + 1, i + stride, i + 1, i + stride + 1, i + stride]);
        }
    }
    (positions, uvs, triangles)
}

fn sanitize_slug(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

fn unique_texture_path(project: &Project, stem: &str) -> String {
    let base = format!("textures/{stem}.png");
    if !project.textures.contains_key(&base) {
        return base;
    }
    let mut n = 1u64;
    loop {
        let candidate = format!("textures/{stem}-{n}.png");
        if !project.textures.contains_key(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

fn is_spatial_container(kind: &Kind) -> bool {
    matches!(
        kind,
        Kind::Character(_) | Kind::Node(_) | Kind::Sprite(_) | Kind::Bone(_)
    )
}

fn decompose_affine2(m: Affine2) -> (Vec2, f32, Vec2) {
    let sx = m.matrix2.x_axis.length();
    let sy_mag = m.matrix2.y_axis.length();
    let det = m.matrix2.determinant();
    let sy = if det < 0.0 { -sy_mag } else { sy_mag };
    let angle = m.matrix2.x_axis.y.atan2(m.matrix2.x_axis.x);
    (Vec2::new(sx, sy), angle, m.translation)
}

fn point_to_segment_distance(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let len_sq = ab.length_squared();
    if len_sq < 1e-6 {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

fn point_in_triangle(p: Vec2, a: Vec2, b: Vec2, c: Vec2) -> bool {
    let s1 = (b - a).perp_dot(p - a);
    let s2 = (c - b).perp_dot(p - b);
    let s3 = (a - c).perp_dot(p - c);
    let has_neg = s1 < 0.0 || s2 < 0.0 || s3 < 0.0;
    let has_pos = s1 > 0.0 || s2 > 0.0 || s3 > 0.0;
    !(has_neg && has_pos)
}

fn collect_bones(node: &ProjectNode, parent_world: Affine2, out: &mut Vec<(String, Vec2, Vec2)>) {
    let world = match node.kind.node() {
        Some(p) => {
            parent_world
                * Affine2::from_scale_angle_translation(
                    Vec2::new(p.scale_x, p.scale_y),
                    p.rotation,
                    Vec2::new(p.x, p.y),
                )
        }
        None => parent_world,
    };
    if let Kind::Bone(bone) = &node.kind {
        let start = world.translation;
        let tip = world.transform_point2(Vec2::new(bone.length, 0.0));
        out.push((node.id.clone(), start, tip));
    }
    for child in &node.children {
        collect_bones(child, world, out);
    }
}

fn collect_bones_missing_id(node: &ProjectNode, path: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
    if matches!(node.kind, Kind::Bone(_)) && node.id.is_empty() {
        out.push(path.clone());
    }
    for (i, child) in node.children.iter().enumerate() {
        path.push(i);
        collect_bones_missing_id(child, path, out);
        path.pop();
    }
}

fn find_first_other_sprite(node: &ProjectNode, exclude_id: &str, out: &mut Option<String>) {
    if out.is_some() {
        return;
    }
    if matches!(node.kind, Kind::Sprite(_)) && !node.id.is_empty() && node.id != exclude_id {
        *out = Some(node.id.clone());
        return;
    }
    for child in &node.children {
        find_first_other_sprite(child, exclude_id, out);
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_pickables(
    node: &ProjectNode,
    parent_world: Affine2,
    path: &mut Vec<usize>,
    char_pos: Vec2,
    bone_radius: f32,
    best_bone: &mut Option<(f32, Vec<usize>)>,
    sprites: &mut Vec<(i32, usize, Vec<usize>, Affine2)>,
    order_counter: &mut usize,
) {
    if node.hidden {
        return;
    }
    let world = match node.kind.node() {
        Some(p) => {
            parent_world
                * Affine2::from_scale_angle_translation(
                    Vec2::new(p.scale_x, p.scale_y),
                    p.rotation,
                    Vec2::new(p.x, p.y),
                )
        }
        None => parent_world,
    };

    if !node.locked {
        match &node.kind {
            Kind::Bone(bone) => {
                let start = world.translation;
                let tip = world.transform_point2(Vec2::new(bone.length, 0.0));
                let dist = point_to_segment_distance(char_pos, start, tip);
                if dist <= bone_radius && best_bone.as_ref().is_none_or(|(d, _)| dist < *d) {
                    *best_bone = Some((dist, path.clone()));
                }
            }
            Kind::Sprite(sprite) => {
                *order_counter += 1;
                sprites.push((sprite.draw_order, *order_counter, path.clone(), world));
            }
            _ => {}
        }
    }

    for (i, child) in node.children.iter().enumerate() {
        path.push(i);
        collect_pickables(
            child,
            world,
            path,
            char_pos,
            bone_radius,
            best_bone,
            sprites,
            order_counter,
        );
        path.pop();
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_overlay(
    node: &ProjectNode,
    parent_world: Affine2,
    path: &mut Vec<usize>,
    selected: Option<&NodePath>,
    active_sprite: Option<&[usize]>,
    anim_node: Option<&ProjectNode>,
    playhead: f32,
    out: &mut EditOverlayData,
) {
    let world = match node.kind.node() {
        Some(setup) => {
            let mut p = *setup;
            if let Some(anim) = anim_node
                && !node.id.is_empty()
            {
                apply_anim_props(anim, &node.id, playhead, &mut p);
            }
            parent_world
                * Affine2::from_scale_angle_translation(
                    Vec2::new(p.scale_x, p.scale_y),
                    p.rotation,
                    Vec2::new(p.x, p.y),
                )
        }
        None => parent_world,
    };

    let is_selected = matches!(selected, Some(NodePath::Rig(sel)) if sel == path);
    if is_selected && node.kind.node().is_some() {
        out.selected_origin = Some(world.translation);
    }

    match &node.kind {
        Kind::Bone(bone) => {
            let start = world.translation;
            let tip = world.transform_point2(Vec2::new(bone.length, 0.0));
            out.bones.push((start, tip, is_selected));
            if is_selected {
                out.selected_bone_tip = Some(tip);
            }
        }
        Kind::Sprite(_) if active_sprite == Some(path.as_slice()) => {
            let pin_weights = node.children.iter().find_map(|c| {
                matches!(c.kind, Kind::SoftBody(_))
                    .then(|| c.get_accessor(SoftBody::KEY_PIN_WEIGHTS).map(|a| a.as_f32()))
                    .flatten()
            });
            if let (Some(pos_acc), Some(tri_acc)) = (
                node.get_accessor(Sprite::KEY_POSITIONS),
                node.get_accessor(Sprite::KEY_TRIANGLES),
            ) {
                let raw = pos_acc.as_vec2();
                let deform = anim_node
                    .filter(|_| !node.id.is_empty())
                    .map(|anim| timeline::sample_deform_offsets(anim, &node.id, raw.len(), playhead));
                let pts: Vec<Vec2> = raw
                    .into_iter()
                    .enumerate()
                    .map(|(i, p)| {
                        let off = deform.as_ref().map_or(Vec2::ZERO, |d| d[i]);
                        world.transform_point2(p + off)
                    })
                    .collect();
                for (i, &p) in pts.iter().enumerate() {
                    let pin = pin_weights.as_ref().and_then(|w| w.get(i).copied());
                    out.selected_vertices.push((p, pin));
                }
                if let Some(&first) = pts.first() {
                    let (mut min_p, mut max_p) = (first, first);
                    for &p in &pts[1..] {
                        min_p = min_p.min(p);
                        max_p = max_p.max(p);
                    }
                    out.selected_bounds = Some((min_p, max_p));
                }
                for tri in tri_acc.as_indices().as_chunks::<3>().0 {
                    let [a, b, c] = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
                    if a < pts.len() && b < pts.len() && c < pts.len() {
                        out.selected_wireframe.push((pts[a], pts[b]));
                        out.selected_wireframe.push((pts[b], pts[c]));
                        out.selected_wireframe.push((pts[c], pts[a]));
                    }
                }
            }
        }
        Kind::HitArea(area) if is_selected => {
            if area.shape == HitShape::Polygon
                && let Some(poly) = node.get_accessor(HitArea::KEY_POLYGON)
            {
                let pts: Vec<Vec2> = poly
                    .as_vec2()
                    .into_iter()
                    .map(|p| world.transform_point2(p))
                    .collect();
                for i in 0..pts.len() {
                    let next = (i + 1) % pts.len();
                    out.hit_area_outline.push((pts[i], pts[next]));
                }
            }
        }
        _ => {}
    }

    for (i, child) in node.children.iter().enumerate() {
        path.push(i);
        collect_overlay(
            child,
            world,
            path,
            selected,
            active_sprite,
            anim_node,
            playhead,
            out,
        );
        path.pop();
    }
}

fn node_props_mut(kind: &mut Kind) -> Option<&mut NodeProps> {
    match kind {
        Kind::Node(n) => Some(&mut n.node),
        Kind::Bone(b) => Some(&mut b.node),
        Kind::Sprite(s) => Some(&mut s.node),
        _ => None,
    }
}

fn walk_node<'a>(mut node: &'a ProjectNode, indices: &[usize]) -> Option<&'a ProjectNode> {
    for &i in indices {
        node = node.children.get(i)?;
    }
    Some(node)
}

fn walk_node_mut<'a>(
    mut node: &'a mut ProjectNode,
    indices: &[usize],
) -> Option<&'a mut ProjectNode> {
    for &i in indices {
        node = node.children.get_mut(i)?;
    }
    Some(node)
}

fn display_label(node: &ProjectNode) -> String {
    if !node.name.is_empty() {
        node.name.clone()
    } else if !node.id.is_empty() {
        node.id.clone()
    } else {
        node.type_name().to_string()
    }
}

fn push_outliner_rows(
    node: &ProjectNode,
    split_file: Option<usize>,
    indices: &mut Vec<usize>,
    depth: usize,
    out: &mut Vec<OutlinerRow>,
) {
    let path = match split_file {
        None => NodePath::Rig(indices.clone()),
        Some(file) => NodePath::Split {
            file,
            indices: indices.clone(),
        },
    };
    out.push(OutlinerRow {
        path,
        label: display_label(node),
        kind: node.type_name().to_string(),
        depth,
        hidden: node.hidden,
        locked: node.locked,
    });
    for (i, child) in node.children.iter().enumerate() {
        indices.push(i);
        push_outliner_rows(child, split_file, indices, depth + 1, out);
        indices.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_dir(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/characters")
            .join(name)
    }

    #[test]
    fn open_face_edit_undo_redo_save_and_export() {
        let mut session = EditorSession::open(&sample_dir("face")).unwrap();
        assert!(!session.dirty());
        assert!(session.compile_runtime().is_ok());

        let rows = session.outliner_rows();
        assert!(rows.len() > 20, "face has a rich hierarchy");
        assert_eq!(rows[0].kind, "Character");

        let body_row = rows
            .iter()
            .position(|r| r.kind == "Sprite" && r.label == "body")
            .expect("body sprite in outliner");
        session.select_row(body_row);
        let before = session.selected_inspector().unwrap();
        assert!(before.transform.is_some());
        assert!(session.edit_overlay().selected_wireframe.len() > 10);

        assert!(session.set_selected_transform(12.0, -8.0, 15.0, 1.1, 0.9, 0.8));
        assert!(session.dirty());
        assert!(session.can_undo());
        let after = session.selected_inspector().unwrap();
        assert!((after.transform.unwrap().x - 12.0).abs() < 1e-4);

        assert!(session.undo());
        assert!(session.can_redo());
        assert_eq!(
            session.selected_inspector().unwrap().transform.unwrap().x,
            before.transform.unwrap().x
        );

        assert!(session.redo());
        assert!((session.selected_inspector().unwrap().transform.unwrap().x - 12.0).abs() < 1e-4);

        let tmp = std::env::temp_dir().join("orie-editor-session-face");
        let _ = std::fs::remove_dir_all(&tmp);
        session.save_as(&tmp).unwrap();
        assert!(!session.dirty());

        let orie_out = tmp.join("face.orie");
        let bytes = session.export_orie(&orie_out).unwrap();
        assert!(bytes > 1024);
        assert!(orie_runtime::File::load(&std::fs::read(&orie_out).unwrap()).is_ok());
    }

    #[test]
    fn add_and_delete_node_with_undo() {
        let mut session = EditorSession::new_blank();
        let initial_count = session.outliner_rows().len();
        session.add_node();
        assert_eq!(session.outliner_rows().len(), initial_count + 1);
        assert!(session.delete_selected());
        assert_eq!(session.outliner_rows().len(), initial_count);
        assert!(session.undo());
        assert_eq!(session.outliner_rows().len(), initial_count + 1);
    }

    #[test]
    fn continuous_transform_edits_coalesce_into_one_undo_step() {
        let mut session = EditorSession::new_blank();
        session.add_node();
        for step in 1..=20 {
            assert!(session.set_selected_transform(step as f32, 0.0, 0.0, 1.0, 1.0, 1.0));
        }
        assert_eq!(session.selected_inspector().unwrap().transform.unwrap().x, 20.0);
        assert!(session.undo());
        assert_eq!(session.selected_inspector().unwrap().transform.unwrap().x, 0.0);
        assert!(session.redo());
        assert_eq!(session.selected_inspector().unwrap().transform.unwrap().x, 20.0);
    }

    #[test]
    fn import_png_subdivide_bind_skin_and_physics_compiles_cleanly() {
        let png = sample_dir("robot").join("textures/robot.png");
        let mut session = EditorSession::new_blank();

        // Import PNG sprite.
        let sprite_path = session.import_image_sprite(&png).unwrap();
        assert!(session.compile_runtime().is_ok());
        assert_eq!(session.selected_inspector().unwrap().sprite.unwrap().vertex_count, 4);

        // Subdivide into 4x4 grid (25 vertices) and attach SoftBody + paint pin weights.
        assert!(session.subdivide_selected_sprite(4, 4));
        assert_eq!(session.selected_inspector().unwrap().sprite.unwrap().vertex_count, 25);
        assert!(session.add_soft_body_to_selected().is_some());
        let first_vert = session.edit_overlay().selected_vertices[0].0;
        assert!(session.paint_pin_weight_at(first_vert, 40.0, 1.0, 1.0));

        // Add a 2-bone chain with BoneDynamics, then auto-bind Skin on the sprite.
        session.select_path(NodePath::root());
        let bone1 = session.add_bone();
        let _bone2 = session.add_bone();
        session.select_path(bone1);
        assert!(session.add_bone_dynamics_to_selected().is_some());
        assert_eq!(
            session.selected_inspector().unwrap().bone_dynamics.unwrap().chain_length,
            2
        );

        session.select_path(sprite_path);
        assert!(session.auto_bind_skin_to_selected().is_ok());

        // Everything compiles and steps in the runtime without error!
        let file = session.compile_runtime().unwrap();
        let mut ch = file.instantiate();
        ch.set_host_position(Vec2::new(40.0, 0.0));
        assert!(ch.advance(1.0 / 60.0));
    }

    #[test]
    fn pick_translate_drag_bone_tip_and_reparent_preserve_world_pos() {
        let png = sample_dir("robot").join("textures/robot.png");
        let mut session = EditorSession::new_blank();

        let bone_path = session.add_bone();
        assert!(session.drag_selected_bone_tip(Vec2::new(356.0, 256.0)));
        assert!((session.selected_inspector().unwrap().bone.unwrap().length - 100.0).abs() < 1e-3);

        // Import sprite under root, translate it, then reparent under the bone.
        session.select_path(NodePath::root());
        let sprite_path = session.import_image_sprite(&png).unwrap();
        assert!(session.translate_selected_by_world_delta(Vec2::new(30.0, -20.0)));
        let world_before = session.edit_overlay().selected_origin.unwrap();

        // Pick finds the sprite at its center.
        let picked = session.pick_at(world_before, 1.0);
        assert_eq!(picked, Some(sprite_path));

        // Move sprite next to bone if needed, then indent under bone -> world pos stays equal!
        let _ = bone_path;
        assert!(session.reparent_selected_step(true));
        let world_after = session.edit_overlay().selected_origin.unwrap();
        assert!(
            (world_after - world_before).length() < 1e-2,
            "world pos shifted on reparent: {world_before:?} -> {world_after:?}"
        );
    }

    #[test]
    fn animation_keyfloat_and_keydeform_authoring_round_trips_into_runtime() {
        let png = sample_dir("robot").join("textures/robot.png");
        let mut session = EditorSession::new_blank();
        let sprite_path = session.import_image_sprite(&png).unwrap();
        session.select_path(sprite_path);

        // Create a new animation and key transform at t=0 and t=1 via Auto-Key.
        session.create_animation();
        session.set_auto_key(true);
        session.set_playhead(0.0);
        assert!(session.key_selected_transform());

        session.set_playhead(1.0);
        assert!(session.set_selected_transform(300.0, 200.0, 45.0, 1.0, 1.0, 1.0));
        let snap = session.timeline_snapshot();
        assert_eq!(snap.animations.len(), 1);
        assert!(snap.tracks.len() >= 6);

        // Change interpolation on selected key to Bezier.
        assert!(session.set_selected_key_interpolation(Interpolation::Bezier));

        // Record a KeyDeform vertex offset at t=1.0 in Deform mode.
        session.set_deform_mode(true);
        let before_v0 = session.edit_overlay().selected_vertices[0].0;
        assert!(session.move_active_sprite_vertex(0, before_v0 + Vec2::new(15.0, -10.0)));

        // Evaluate in runtime at t=1.0 and verify deformation took effect.
        let file = session.compile_runtime().unwrap();
        let mut ch = file.instantiate();
        let (anim_idx, _) = session.active_runtime_animation().unwrap();
        ch.evaluate_animation(anim_idx, 0.0);
        let at_zero = ch.draw_list().items[0].positions[0];
        ch.evaluate_animation(anim_idx, 1.0);
        let at_one = ch.draw_list().items[0].positions[0];
        assert!(at_zero.distance(at_one) > 10.0, "animation must move/deform sprite");
    }

    #[test]
    fn full_character_authored_from_scratch_exports_and_reacts_in_runtime() {
        let png = sample_dir("robot").join("textures/robot.png");
        let mut session = EditorSession::new_blank();

        // 1. Import part image, subdivide, attach SoftBody.
        let sprite_path = session.import_image_sprite(&png).unwrap();
        assert!(session.subdivide_selected_sprite(4, 4));
        assert!(session.add_soft_body_to_selected().is_some());

        // 2. Add a 2-bone chain with BoneDynamics and auto-bind Skin.
        session.select_path(NodePath::root());
        let bone1 = session.add_bone();
        let _bone2 = session.add_bone();
        session.select_path(bone1);
        assert!(session.add_bone_dynamics_to_selected().is_some());
        session.select_path(sprite_path.clone());
        assert!(session.auto_bind_skin_to_selected().is_ok());

        // 3. Author two animations (idle & react) with KeyFloat + KeyDeform.
        session.create_animation();
        session.select_path(sprite_path.clone());
        session.set_playhead(0.0);
        assert!(session.key_selected_transform());
        session.create_animation();
        session.set_deform_mode(true);
        let v0 = session.edit_overlay().selected_vertices[0].0;
        assert!(session.move_active_sprite_vertex(0, v0 + Vec2::new(8.0, 0.0)));

        // 4. Add Inputs, Event, and PointerFollow (auto-creates look_x / look_y).
        session.select_path(NodePath::root());
        assert!(session.run_authoring_action("add_input_trigger"));
        session.select_path(NodePath::root());
        assert!(session.run_authoring_action("add_event"));
        assert!(session.set_selected_name("poked".into()));
        assert!(session.set_selected_event_payload("hello".into()));
        session.select_path(NodePath::root());
        assert!(session.run_authoring_action("add_pointer_follow"));

        // 5. Add StateMachine -> Layer -> second AnimationState -> Transition + Condition.
        session.select_path(NodePath::root());
        assert!(session.run_authoring_action("add_state_machine"));
        assert!(session.run_authoring_action("add_layer"));
        assert!(session.run_authoring_action("add_anim_state"));
        assert!(session.cycle_selected_ref("animation", 1));
        assert!(session.run_authoring_action("add_transition"));
        assert!(session.run_authoring_action("add_condition"));

        // 6. Add HitArea on the sprite -> Click Listener -> FireTrigger + EmitEvent.
        session.select_path(sprite_path);
        assert!(session.run_authoring_action("add_hit_area"));
        assert!(session.run_authoring_action("add_listener"));
        let listener_path = session.selected.clone().unwrap();
        assert!(session.run_authoring_action("add_fire_trigger"));
        session.select_path(listener_path);
        assert!(session.run_authoring_action("add_emit_event"));

        // 7. Save, reload, export `.orie`, and exercise in `orie-runtime`.
        let tmp = std::env::temp_dir().join("orie-editor-e2e-scratch");
        let _ = std::fs::remove_dir_all(&tmp);
        session.save_as(&tmp).unwrap();
        let mut reloaded = EditorSession::open(&tmp).unwrap();
        let orie_path = tmp.join("scratch.orie");
        let len = reloaded.export_orie(&orie_path).unwrap();
        assert!(len > 512);

        let file = orie_runtime::File::load(&std::fs::read(&orie_path).unwrap()).unwrap();
        let mut ch = file.instantiate();
        ch.advance(1.0 / 60.0);

        // Clicking center of canvas hits the mesh HitArea and emits `poked`.
        let center = file.canvas() * 0.5;
        assert!(ch.hit_test(center).is_some());
        ch.pointer_down(center);
        ch.pointer_up(center);
        let events = ch.drain_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].name.as_ref(), "poked");
        assert_eq!(events[0].payload.as_ref(), "hello");

        // Moving pointer deflects PointerFollow's `look_x` input.
        ch.pointer_move(center + Vec2::new(120.0, 0.0));
        ch.advance(0.1);
        assert!(ch.number("look_x").unwrap() > 0.1);

        // Dragging host position triggers physics sway.
        ch.set_host_position(Vec2::new(40.0, 0.0));
        assert!(ch.advance(1.0 / 60.0));
    }
}
