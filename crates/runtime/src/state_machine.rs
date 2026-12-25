//! State machines: layers of states, transitions between them, inputs.
//!
//! Each layer is in one state at a time and crossfades to the next when a
//! transition fires. A state plays one animation or blends several by inputs
//! (1D, 2D, direct). A layer contributes, per animated property, a delta from
//! a base: the value below it for an override layer, the setup value for an
//! additive one. During a crossfade the two states' deltas are mixed, so a
//! property only the old state animated fades out instead of jumping.
//!
//! Transitions are checked after the layer's time advanced (so the state
//! being left plays, and reports its events, up to the moment it is left):
//! any-state first (those on the layer), then those of the current state, in
//! order; the first that is ready fires. One with a
//! delay starts a random timer when its conditions first hold and fires when
//! it runs out, if they still hold. Triggers are seen by one advance, then
//! cleared.

use glam::Vec2;
use phane_format::{ConditionOp, Document, Kind, LayerBlend, ObjectIndex};

/// An input of the host contract.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InputKind {
    Number { default: f32, min: f32, max: f32 },
    Bool { default: bool },
    Trigger,
}

#[derive(Debug)]
pub(crate) struct InputDef {
    pub name: String,
    pub kind: InputKind,
}

#[derive(Debug)]
pub(crate) enum StateKind {
    Animation(usize),
    Blend1D {
        input: usize,
        points: Vec<(f32, usize)>,
    },
    Blend2D {
        x: usize,
        y: usize,
        points: Vec<(Vec2, usize)>,
    },
    Direct(Vec<(usize, usize)>),
}

#[derive(Debug)]
pub(crate) struct ConditionDef {
    input: usize,
    op: ConditionOp,
    value: f32,
}

#[derive(Debug)]
pub(crate) struct TransitionDef {
    to: usize,
    duration: f32,
    exit_time: Option<f32>,
    delay: Option<(f32, f32)>,
    conditions: Vec<ConditionDef>,
}

#[derive(Debug)]
pub(crate) struct StateDef {
    pub kind: StateKind,
    pub speed: f32,
    transitions: Vec<TransitionDef>,
}

#[derive(Debug)]
pub(crate) struct LayerDef {
    pub blend: LayerBlend,
    pub weight: f32,
    entry: usize,
    pub states: Vec<StateDef>,
    any_state: Vec<TransitionDef>,
}

/// Builds the inputs (in object order) and the first state machine's layers.
pub(crate) fn build(
    document: &Document,
    animation_slot: &[Option<usize>],
) -> (Vec<InputDef>, Vec<LayerDef>, Vec<Option<usize>>) {
    let mut input_slot = vec![None; document.objects.len()];
    let mut inputs = Vec::new();
    for (index, object) in document.objects.iter().enumerate() {
        let kind = match &object.kind {
            Kind::InputNumber(n) => InputKind::Number {
                default: n.default.clamp(n.min, n.max),
                min: n.min,
                max: n.max,
            },
            Kind::InputBool(b) => InputKind::Bool { default: b.default },
            Kind::InputTrigger(_) => InputKind::Trigger,
            _ => continue,
        };
        input_slot[index] = Some(inputs.len());
        inputs.push(InputDef {
            name: object.name.clone(),
            kind,
        });
    }

    let children = |parent: usize| {
        document
            .objects
            .iter()
            .enumerate()
            .filter(move |(_, o)| o.parent == Some(parent as ObjectIndex))
    };
    let anim = |object: u32| animation_slot[object as usize].expect("validated animation");
    let input = |object: u32| input_slot[object as usize].expect("validated input");

    let Some(machine) = document
        .objects
        .iter()
        .position(|o| matches!(o.kind, Kind::StateMachine(_)))
    else {
        return (inputs, Vec::new(), input_slot);
    };

    let transitions = |parent: usize, state_slot: &[Option<usize>]| -> Vec<TransitionDef> {
        children(parent)
            .filter_map(|(index, o)| match &o.kind {
                Kind::Transition(t) => Some(TransitionDef {
                    to: state_slot[t.to as usize].expect("validated: a state of this layer"),
                    duration: t.duration.max(0.0),
                    exit_time: (t.exit_time >= 0.0).then_some(t.exit_time),
                    delay: (t.delay_max > 0.0)
                        .then_some((t.delay_min.max(0.0), t.delay_max.max(t.delay_min))),
                    conditions: children(index)
                        .filter_map(|(_, c)| match &c.kind {
                            Kind::Condition(c) => Some(ConditionDef {
                                input: input(c.input),
                                op: c.op,
                                value: c.value,
                            }),
                            _ => None,
                        })
                        .collect(),
                }),
                _ => None,
            })
            .collect()
    };

    let mut layers = Vec::new();
    for (layer_index, layer_object) in children(machine) {
        let Kind::Layer(layer) = &layer_object.kind else {
            continue;
        };
        let mut state_slot = vec![None; document.objects.len()];
        let mut state_objects = Vec::new();
        for (index, o) in children(layer_index) {
            if matches!(
                o.kind,
                Kind::AnimationState(_)
                    | Kind::Blend1D(_)
                    | Kind::Blend2D(_)
                    | Kind::DirectBlend(_)
            ) {
                state_slot[index] = Some(state_objects.len());
                state_objects.push(index);
            }
        }
        let states = state_objects
            .iter()
            .map(|&index| {
                let (kind, speed) = match &document.objects[index].kind {
                    Kind::AnimationState(s) => (StateKind::Animation(anim(s.animation)), s.speed),
                    Kind::Blend1D(b) => {
                        let mut points: Vec<(f32, usize)> = children(index)
                            .filter_map(|(_, p)| match &p.kind {
                                Kind::BlendPoint1D(p) => Some((p.value, anim(p.animation))),
                                _ => None,
                            })
                            .collect();
                        points.sort_by(|a, b| a.0.total_cmp(&b.0));
                        (
                            StateKind::Blend1D {
                                input: input(b.input),
                                points,
                            },
                            1.0,
                        )
                    }
                    Kind::Blend2D(b) => (
                        StateKind::Blend2D {
                            x: input(b.input_x),
                            y: input(b.input_y),
                            points: children(index)
                                .filter_map(|(_, p)| match &p.kind {
                                    Kind::BlendPoint2D(p) => {
                                        Some((Vec2::new(p.x, p.y), anim(p.animation)))
                                    }
                                    _ => None,
                                })
                                .collect(),
                        },
                        1.0,
                    ),
                    Kind::DirectBlend(_) => (
                        StateKind::Direct(
                            children(index)
                                .filter_map(|(_, e)| match &e.kind {
                                    Kind::DirectEntry(e) => {
                                        Some((anim(e.animation), input(e.weight_input)))
                                    }
                                    _ => None,
                                })
                                .collect(),
                        ),
                        1.0,
                    ),
                    _ => unreachable!("only states were collected"),
                };
                StateDef {
                    kind,
                    speed,
                    transitions: transitions(index, &state_slot),
                }
            })
            .collect();
        layers.push(LayerDef {
            blend: layer.blend,
            weight: layer.weight,
            entry: state_slot[layer.entry as usize]
                .expect("validated: entry is a state of this layer"),
            states,
            any_state: transitions(layer_index, &state_slot),
        });
    }
    (inputs, layers, input_slot)
}

impl StateKind {
    /// The animations this state plays and their weights for the current inputs.
    pub fn weights(&self, inputs: &[f32], out: &mut Vec<(usize, f32)>) {
        out.clear();
        match self {
            Self::Animation(a) => out.push((*a, 1.0)),
            Self::Blend1D { input, points } => {
                let v = inputs[*input];
                let Some(first) = points.first() else { return };
                let last = points.last().expect("non-empty");
                if v <= first.0 {
                    out.push((first.1, 1.0));
                } else if v >= last.0 {
                    out.push((last.1, 1.0));
                } else {
                    let i = points.partition_point(|p| p.0 <= v);
                    let (a, b) = (points[i - 1], points[i]);
                    let f = (v - a.0) / (b.0 - a.0).max(f32::EPSILON);
                    out.extend([(a.1, 1.0 - f), (b.1, f)]);
                }
            }
            Self::Blend2D { x, y, points } => {
                // Gradient band interpolation (Unity's "freeform cartesian"):
                // a point's influence is how far `at` is from passing it on
                // the way to every other point; normalized over all points.
                let at = Vec2::new(inputs[*x], inputs[*y]);
                let start = out.len();
                let mut total = 0.0;
                for (i, (p, animation)) in points.iter().enumerate() {
                    let influence = points
                        .iter()
                        .enumerate()
                        .filter(|(j, _)| *j != i)
                        .map(|(_, (q, _))| {
                            let edge = *q - *p;
                            let len = edge.length_squared();
                            if len <= f32::EPSILON {
                                1.0
                            } else {
                                1.0 - (at - *p).dot(edge) / len
                            }
                        })
                        .fold(1.0f32, f32::min)
                        .max(0.0);
                    total += influence;
                    out.push((*animation, influence));
                }
                if total > 0.0 {
                    for (_, w) in &mut out[start..] {
                        *w /= total;
                    }
                }
            }
            Self::Direct(entries) => {
                out.extend(
                    entries
                        .iter()
                        .map(|(a, input)| (*a, inputs[*input].clamp(0.0, 1.0))),
                );
            }
        }
    }
}

/// A layer's runtime state.
#[derive(Debug, Clone)]
pub(crate) struct LayerState {
    pub state: usize,
    /// Seconds in the current state (scaled by its speed).
    pub time: f32,
    pub previous_time: f32,
    /// The state being faded out: (state, its time), fade elapsed, fade duration.
    pub fading: Option<(usize, f32, f32, f32)>,
    /// A delayed transition counting down: (any-state?, index, seconds left).
    pending: Option<(bool, usize, f32)>,
}

impl LayerState {
    pub fn new(layer: &LayerDef) -> Self {
        Self {
            state: layer.entry,
            time: 0.0,
            previous_time: -1.0,
            fading: None,
            pending: None,
        }
    }

    /// Advances the current state's (and any fading state's) time. Returns
    /// whether a crossfade is in progress.
    pub fn tick(&mut self, layer: &LayerDef, dt: f32) -> bool {
        self.previous_time = self.time;
        self.time += dt * layer.states[self.state].speed;
        if let Some((_, from_time, elapsed, _)) = &mut self.fading {
            *from_time += dt;
            *elapsed += dt;
        }
        if let Some((_, _, elapsed, duration)) = self.fading
            && elapsed >= duration
        {
            self.fading = None;
        }
        self.fading.is_some()
    }

    /// Fires at most one ready transition (after [`tick`](Self::tick), so the
    /// state being left has already played up to now). Returns whether it fired.
    pub fn transition(
        &mut self,
        layer: &LayerDef,
        state_duration: impl Fn(usize) -> f32,
        inputs: &[f32],
        triggered: &[bool],
        dt: f32,
        random: &mut impl FnMut() -> f32,
    ) -> bool {
        let ready = |t: &TransitionDef, state: usize, time: f32| {
            let exit_ok = t.exit_time.is_none_or(|exit| {
                let d = state_duration(state);
                d <= 0.0 || time / d >= exit
            });
            exit_ok && t.conditions.iter().all(|c| holds(c, inputs, triggered))
        };

        if let Some((any, index, left)) = &mut self.pending {
            *left -= dt;
            let transition = if *any {
                &layer.any_state[*index]
            } else {
                &layer.states[self.state].transitions[*index]
            };
            if !ready(transition, self.state, self.time) {
                self.pending = None;
                return false;
            }
            if *left > 0.0 {
                return false;
            }
            let (to, duration) = (transition.to, transition.duration);
            self.pending = None;
            self.fire(to, duration);
            return true;
        }

        let candidates = layer
            .any_state
            .iter()
            .enumerate()
            .map(|(i, t)| (true, i, t))
            .chain(
                layer.states[self.state]
                    .transitions
                    .iter()
                    .enumerate()
                    .map(|(i, t)| (false, i, t)),
            );
        for (any, index, transition) in candidates {
            // An any-state transition does not restart the state it leads to.
            if any && transition.to == self.state {
                continue;
            }
            if !ready(transition, self.state, self.time) {
                continue;
            }
            match transition.delay {
                Some((min, max)) => {
                    self.pending = Some((any, index, min + (max - min) * random()));
                    return false;
                }
                None => {
                    self.fire(transition.to, transition.duration);
                    return true;
                }
            }
        }
        false
    }

    fn fire(&mut self, to: usize, duration: f32) {
        self.fading = (duration > 0.0).then_some((self.state, self.time, 0.0, duration));
        self.state = to;
        self.time = 0.0;
        self.previous_time = -1.0;
    }
}

fn holds(c: &ConditionDef, inputs: &[f32], triggered: &[bool]) -> bool {
    let v = inputs[c.input];
    match c.op {
        ConditionOp::Eq => v == c.value,
        ConditionOp::Ne => v != c.value,
        ConditionOp::Lt => v < c.value,
        ConditionOp::Le => v <= c.value,
        ConditionOp::Gt => v > c.value,
        ConditionOp::Ge => v >= c.value,
        ConditionOp::Triggered => triggered[c.input],
    }
}
