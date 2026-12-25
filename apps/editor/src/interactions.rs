//! Schema-safe helpers for authoring Inputs, Events, StateMachines, Layers,
//! States, Blends, Transitions, Conditions, HitAreas, Listeners, Actions, and
//! PointerFollow components.
//!
//! Every reference property (animation, input, state, event, origin, mesh,
//! clip source) uses candidate lists + cycling so users never have to type raw
//! IDs by hand and references stay valid by construction.

use glam::Vec2;
use phane_format::{
    AccessorData, AnimationState, Blend1D, Blend2D, BlendPoint1D, BlendPoint2D, Condition,
    ConditionOp, DirectBlend, DirectEntry, EmitEvent, Event, FireTrigger, FollowWhen, HitArea,
    HitShape, InputBool, InputNumber, InputTrigger, Kind, Layer, Listener, PointerEvent,
    PointerFollow, Project, ProjectNode, SetInput, SplitFile, StateMachine, Transition,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefCandidate {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefPool {
    Animations,
    InputsAll,
    InputsNumber,
    InputsNumberOrBool,
    InputsTrigger,
    Events,
    SpatialNodes,
    Drawn,
}

/// Collects valid reference candidates from `project` for a given pool.
pub fn candidates(project: &Project, pool: RefPool) -> Vec<RefCandidate> {
    let mut out = Vec::new();
    collect_from_tree(&project.rig, pool, &mut out);
    for split in &project.files {
        collect_from_tree(&split.root, pool, &mut out);
    }
    out
}

/// Collects all sibling states inside a `Layer` node.
pub fn layer_state_candidates(layer: &ProjectNode) -> Vec<RefCandidate> {
    layer
        .children
        .iter()
        .filter(|c| !c.id.is_empty() && is_state_kind(&c.kind))
        .map(node_candidate)
        .collect()
}

pub fn is_state_kind(kind: &Kind) -> bool {
    matches!(
        kind,
        Kind::AnimationState(_) | Kind::Blend1D(_) | Kind::Blend2D(_) | Kind::DirectBlend(_)
    )
}

/// Cycles to the next (or previous) candidate ID in `list`.
pub fn cycle_candidate(list: &[RefCandidate], current: &str, step: isize) -> Option<String> {
    if list.is_empty() {
        return None;
    }
    let idx = list.iter().position(|c| c.id == current);
    let next = match idx {
        Some(i) => ((i as isize + step).rem_euclid(list.len() as isize)) as usize,
        None => 0,
    };
    Some(list[next].id.clone())
}

/// Resolves a human-friendly display label for a referenced ID.
pub fn resolve_label(project: &Project, id: &str) -> String {
    if id.is_empty() {
        return "(none)".into();
    }
    if let Some(node) = project.find(id) {
        if !node.name.is_empty() && node.name != node.id {
            return format!("{} ({})", node.name, node.id);
        }
        return node.id.clone();
    }
    format!("{id} (missing)")
}

/// Returns the compatible default `ConditionOp` when a `Condition`'s input changes.
pub fn default_op_for_input(project: &Project, input_id: &str, current: ConditionOp) -> ConditionOp {
    match project.find(input_id).map(|n| &n.kind) {
        Some(Kind::InputTrigger(_)) => ConditionOp::Triggered,
        Some(Kind::InputBool(_)) => {
            if matches!(current, ConditionOp::Eq | ConditionOp::Ne) {
                current
            } else {
                ConditionOp::Eq
            }
        }
        _ => {
            if current == ConditionOp::Triggered {
                ConditionOp::Gt
            } else {
                current
            }
        }
    }
}

/// Builds a fresh `StateMachine` split file at `state-machines/main.json` (or unique slug).
pub fn make_state_machine_file(project: &Project) -> SplitFile {
    let id = project.generate_id("main");
    let mut path = "state-machines/main.json".to_string();
    let mut n = 1u64;
    while project.files.iter().any(|f| f.path == path) {
        path = format!("state-machines/machine-{n}.json");
        n += 1;
    }
    SplitFile {
        path,
        root: ProjectNode::new(&id, &id, Kind::StateMachine(StateMachine {})),
    }
}

/// Builds a valid `Layer` containing one initial `AnimationState` referencing `anim_id`.
pub fn make_layer(project: &Project, anim_id: &str) -> ProjectNode {
    let layer_id = project.generate_id("layer");
    let state_id = project.generate_id("state");
    let mut state = ProjectNode::new(&state_id, "idle", Kind::AnimationState(AnimationState::default()));
    state.set_ref(AnimationState::KEY_ANIMATION, anim_id);
    let mut layer = ProjectNode::new(&layer_id, &layer_id, Kind::Layer(Layer::default()));
    layer.set_ref(Layer::KEY_ENTRY, &state_id);
    layer.children.push(state);
    layer
}

pub fn make_anim_state(project: &Project, anim_id: &str) -> ProjectNode {
    let id = project.generate_id("state");
    let mut node = ProjectNode::new(&id, &id, Kind::AnimationState(AnimationState::default()));
    node.set_ref(AnimationState::KEY_ANIMATION, anim_id);
    node
}

pub fn make_blend1d(project: &Project, input_id: &str, anim_id: &str) -> ProjectNode {
    let id = project.generate_id("blend1d");
    let mut node = ProjectNode::new(&id, &id, Kind::Blend1D(Blend1D::default()));
    node.set_ref(Blend1D::KEY_INPUT, input_id);
    let mut pt = ProjectNode::new("", "", Kind::BlendPoint1D(BlendPoint1D::default()));
    pt.set_ref(BlendPoint1D::KEY_ANIMATION, anim_id);
    node.children.push(pt);
    node
}

pub fn make_blend2d(
    project: &Project,
    input_x_id: &str,
    input_y_id: &str,
    anim_id: &str,
) -> ProjectNode {
    let id = project.generate_id("blend2d");
    let mut node = ProjectNode::new(&id, &id, Kind::Blend2D(Blend2D::default()));
    node.set_ref(Blend2D::KEY_INPUT_X, input_x_id);
    node.set_ref(Blend2D::KEY_INPUT_Y, input_y_id);
    let mut pt = ProjectNode::new("", "", Kind::BlendPoint2D(BlendPoint2D::default()));
    pt.set_ref(BlendPoint2D::KEY_ANIMATION, anim_id);
    node.children.push(pt);
    node
}

pub fn make_direct_blend(project: &Project, input_id: &str, anim_id: &str) -> ProjectNode {
    let id = project.generate_id("direct");
    let mut node = ProjectNode::new(&id, &id, Kind::DirectBlend(DirectBlend {}));
    let mut entry = ProjectNode::new("", "", Kind::DirectEntry(DirectEntry::default()));
    entry.set_ref(DirectEntry::KEY_ANIMATION, anim_id);
    entry.set_ref(DirectEntry::KEY_WEIGHT_INPUT, input_id);
    node.children.push(entry);
    node
}

pub fn make_transition(to_state_id: &str) -> ProjectNode {
    let mut node = ProjectNode::new(
        "",
        "",
        Kind::Transition(Transition {
            duration: 0.2,
            ..Transition::default()
        }),
    );
    node.set_ref(Transition::KEY_TO, to_state_id);
    node
}

pub fn make_condition(project: &Project, input_id: &str) -> ProjectNode {
    let op = default_op_for_input(project, input_id, ConditionOp::Eq);
    let value = match project.find(input_id).map(|n| &n.kind) {
        Some(Kind::InputBool(_)) => 1.0,
        _ => 0.0,
    };
    let mut node = ProjectNode::new(
        "",
        "",
        Kind::Condition(Condition {
            op,
            value,
            ..Condition::default()
        }),
    );
    node.set_ref(Condition::KEY_INPUT, input_id);
    node
}

pub fn make_input_number(project: &Project, base: &str) -> ProjectNode {
    let id = project.generate_id(&format!("input-{base}"));
    let name = base.to_string();
    ProjectNode::new(
        &id,
        name,
        Kind::InputNumber(InputNumber {
            default: 0.0,
            min: -1.0,
            max: 1.0,
        }),
    )
}

pub fn make_input_bool(project: &Project, base: &str) -> ProjectNode {
    let id = project.generate_id(&format!("input-{base}"));
    ProjectNode::new(&id, base, Kind::InputBool(InputBool { default: false }))
}

pub fn make_input_trigger(project: &Project, base: &str) -> ProjectNode {
    let id = project.generate_id(&format!("input-{base}"));
    ProjectNode::new(&id, base, Kind::InputTrigger(InputTrigger {}))
}

pub fn make_event(project: &Project, base: &str) -> ProjectNode {
    let id = project.generate_id(base);
    ProjectNode::new(
        &id,
        &id,
        Kind::Event(Event {
            payload: String::new(),
        }),
    )
}

pub fn make_hit_area_mesh(project: &Project, sprite_id: &str) -> ProjectNode {
    let id = project.generate_id("hit");
    let mut node = ProjectNode::new(
        &id,
        &id,
        Kind::HitArea(HitArea {
            shape: HitShape::Mesh,
            ..HitArea::default()
        }),
    );
    node.set_ref(HitArea::KEY_MESH, sprite_id);
    node
}

pub fn make_hit_area_polygon(project: &Project, half_size: f32) -> ProjectNode {
    let id = project.generate_id("hit");
    let mut node = ProjectNode::new(
        &id,
        &id,
        Kind::HitArea(HitArea {
            shape: HitShape::Polygon,
            ..HitArea::default()
        }),
    );
    let pts = [
        Vec2::new(-half_size, -half_size),
        Vec2::new(half_size, -half_size),
        Vec2::new(half_size, half_size),
        Vec2::new(-half_size, half_size),
    ];
    node.set_accessor(
        HitArea::KEY_POLYGON,
        AccessorData::from_vec2("meshes/hitareas.bin", &pts),
    );
    node
}

pub fn make_listener(event: PointerEvent) -> ProjectNode {
    ProjectNode::new("", "", Kind::Listener(Listener { event }))
}

pub fn make_set_input(input_id: &str, value: f32) -> ProjectNode {
    let mut node = ProjectNode::new(
        "",
        "",
        Kind::SetInput(SetInput {
            value,
            ..SetInput::default()
        }),
    );
    node.set_ref(SetInput::KEY_INPUT, input_id);
    node
}

pub fn make_fire_trigger(input_id: &str) -> ProjectNode {
    let mut node = ProjectNode::new("", "", Kind::FireTrigger(FireTrigger::default()));
    node.set_ref(FireTrigger::KEY_INPUT, input_id);
    node
}

pub fn make_emit_event(event_id: &str) -> ProjectNode {
    let mut node = ProjectNode::new("", "", Kind::EmitEvent(EmitEvent::default()));
    node.set_ref(EmitEvent::KEY_EVENT, event_id);
    node
}

pub fn make_pointer_follow(
    project: &Project,
    origin_id: &str,
    input_x_id: &str,
    input_y_id: &str,
) -> ProjectNode {
    let id = project.generate_id("follow");
    let mut node = ProjectNode::new(
        &id,
        "gaze",
        Kind::PointerFollow(PointerFollow {
            range_x: 150.0,
            range_y: 150.0,
            smoothing: 0.12,
            active: FollowWhen::Always,
            ..PointerFollow::default()
        }),
    );
    node.set_ref(PointerFollow::KEY_ORIGIN, origin_id);
    node.set_ref(PointerFollow::KEY_INPUT_X, input_x_id);
    node.set_ref(PointerFollow::KEY_INPUT_Y, input_y_id);
    node
}

fn node_candidate(node: &ProjectNode) -> RefCandidate {
    let label = if !node.name.is_empty() && node.name != node.id {
        format!("{} ({})", node.name, node.id)
    } else {
        node.id.clone()
    };
    RefCandidate {
        id: node.id.clone(),
        label,
    }
}

fn collect_from_tree(node: &ProjectNode, pool: RefPool, out: &mut Vec<RefCandidate>) {
    if !node.id.is_empty() {
        let matches = match pool {
            RefPool::Animations => matches!(node.kind, Kind::Animation(_)),
            RefPool::InputsAll => matches!(
                node.kind,
                Kind::InputNumber(_) | Kind::InputBool(_) | Kind::InputTrigger(_)
            ),
            RefPool::InputsNumber => matches!(node.kind, Kind::InputNumber(_)),
            RefPool::InputsNumberOrBool => {
                matches!(node.kind, Kind::InputNumber(_) | Kind::InputBool(_))
            }
            RefPool::InputsTrigger => matches!(node.kind, Kind::InputTrigger(_)),
            RefPool::Events => matches!(node.kind, Kind::Event(_)),
            RefPool::SpatialNodes => {
                matches!(
                    node.kind,
                    Kind::Node(_) | Kind::Bone(_) | Kind::Sprite(_) | Kind::Shape(_)
                )
            }
            RefPool::Drawn => node.kind.draw().is_some(),
        };
        if matches {
            out.push(node_candidate(node));
        }
    }
    for child in &node.children {
        collect_from_tree(child, pool, out);
    }
}
