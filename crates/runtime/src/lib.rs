//! `phane-runtime`: plays phane characters.
//!
//! A [`File`] is a loaded, validated `.phane`, preprocessed once and shared by
//! every [`Character`] instantiated from it. A character advances in time
//! (state-machine layers mix their animations into node properties, nodes are
//! transformed down the hierarchy, sprite meshes follow, soft bodies are
//! simulated) and yields what to draw, in order ([`Character::items`]), for
//! `laminis-render` or `laminis-render-wgpu`; nothing here touches a GPU.
//!
//! The host drives a character through its inputs ([`Character::set_number`],
//! [`Character::set_bool`], [`Character::fire`]) and hears back through events
//! ([`Character::drain_events`]); both are named in the file, the character's
//! contract with whatever hosts it.
//!
//! Space: character pixels, y down, the canvas spanning `(0,0)..file.canvas()`.

mod animation;
pub mod curve;
mod physics;
mod reactions;
mod shape;
mod state_machine;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use glam::{Affine2, Vec2};
use laminis_render::{self as render, Image, Item, Mesh, Paint, Style};
use phane_format::schema::Schema;
use phane_format::{
    BlendMode, BlendSpace, Document, FollowWhen, FormatError, Kind, LayerBlend, NodeProps, ObjectIndex,
    PointerEvent,
};

use curve::{DeformCurve, FloatCurve};
use animation::{AnimationDef, DeformTrack, TrackDef};
use physics::{BoneChainLink, BoneDynamics, BoneDynamicsDef, BoneDynamicsParams, SoftBody, SoftBodyDef};
use reactions::{Action, FollowDef, HitAreaDef, ListenerDef, Shape};
use shape::{ShapeDef, ShapeState};
use state_machine::{InputDef, LayerDef, LayerState};

pub use state_machine::InputKind;

pub use phane_format;

/// A loaded character file, shared by its instances.
#[derive(Debug)]
pub struct File {
    meta: phane_format::Meta,
    canvas: Vec2,
    origin: Vec2,
    blend_space: BlendSpace,
    nodes: Vec<NodeDef>,
    bone_dynamics: Vec<BoneDynamicsDef>,
    sprites: Vec<SpriteDef>,
    animation_names: Vec<String>,
    animations: Vec<AnimationDef>,
    inputs: Vec<InputDef>,
    layers: Vec<LayerDef>,
    events: Vec<FiredEvent>,
    hit_areas: Vec<HitAreaDef>,
    follows: Vec<FollowDef>,
    textures: Vec<Arc<Image>>,
}

#[derive(Debug)]
struct NodeDef {
    parent: Option<usize>,
    setup: NodeProps,
}

/// Something drawn: a textured mesh or a vector shape.
#[derive(Debug)]
pub struct SpriteDef {
    pub name: String,
    pub blend_mode: BlendMode,
    look: Look,
    node: usize,
    draw_order: i32,
    /// A mesh's vertices or a path's points, in the node's space.
    rest: Vec<Vec2>,
    soft_body: Option<SoftBodyDef>,
    skin: Option<SkinDef>,
    /// Clipped to where these sprites are drawn.
    pub clip: Option<Clip>,
}

#[derive(Debug)]
enum Look {
    /// The texture is an index into [`File::textures`].
    Image { texture: usize, mesh: Arc<Mesh> },
    Shape(ShapeDef),
}

/// What a sprite is clipped to: the union of its mask sprites' alpha, or
/// what lies outside it when `invert`.
#[derive(Debug, PartialEq)]
pub struct Clip {
    /// Sprite indices (into [`File::sprites`]).
    pub masks: Vec<usize>,
    pub invert: bool,
}

/// A sprite skinned to bones. The bind pose is the setup pose, so each bone's
/// bind transform maps the mesh (in the sprite's setup space) through the
/// inverse of the bone's setup world transform.
#[derive(Debug)]
struct SkinDef {
    /// Node slots of the skin's bones, by bone index.
    bones: Vec<usize>,
    /// Per bone: inverse setup world of the bone, times the sprite's setup world.
    bind: Vec<Affine2>,
    /// Per vertex: up to four (bone index, weight) pairs, weights summing to 1.
    influences: Vec<[(u8, f32); 4]>,
}

/// An event the character reported to its host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiredEvent {
    pub name: Arc<str>,
    pub payload: Arc<str>,
}

/// Why an input could not be set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputError {
    /// The character has no input of this name.
    Unknown(String),
    /// The input exists but is of another kind.
    WrongKind(String),
}

impl std::fmt::Display for InputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown(name) => write!(f, "no input named `{name}`"),
            Self::WrongKind(name) => write!(f, "input `{name}` is of another kind"),
        }
    }
}

impl std::error::Error for InputError {}

impl File {
    /// Reads and validates a `.phane` file.
    pub fn load(bytes: &[u8]) -> Result<Arc<Self>, FormatError> {
        Self::from_document(phane_format::phane_file::read(bytes)?)
    }

    /// Prepares a document (the editor's path, which loads the directory form
    /// without going through `.phane`). Validates it first.
    pub fn from_document(document: Document) -> Result<Arc<Self>, FormatError> {
        document.validate()?;
        let Kind::Character(character) = &document.objects[0].kind else {
            unreachable!("validate() guarantees the Character comes first");
        };
        let blend_space = character.blend_space;
        let canvas = Vec2::new(character.width, character.height);
        let origin = Vec2::new(character.origin_x, character.origin_y);

        // Node slots for every Node and Sprite, parents before children.
        let mut slot_of = vec![None; document.objects.len()];
        let mut nodes = Vec::new();
        for (index, object) in document.objects.iter().enumerate() {
            if let Some(props) = object.kind.node() {
                let parent = nearest_node(&document, object.parent, &slot_of);
                slot_of[index] = Some(nodes.len());
                nodes.push(NodeDef {
                    parent,
                    setup: *props,
                });
            }
        }

        let setup: Vec<NodeProps> = nodes.iter().map(|n| n.setup).collect();
        let mut setup_world = vec![Affine2::IDENTITY; nodes.len()];
        let mut setup_opacity = vec![1.0; nodes.len()];
        world_transforms(&nodes, &setup, &mut setup_world, &mut setup_opacity);

        // Precompute BoneDynamics chains (first bone -> first child bone -> ...) and descendants.
        let mut bone_dynamics = Vec::new();
        for object in &document.objects {
            let Kind::BoneDynamics(d) = &object.kind else {
                continue;
            };
            let first_obj = object.parent.expect("validated BoneDynamics parent") as usize;
            let mut links = Vec::new();
            let mut cur_obj = Some(first_obj);
            for _ in 0..d.chain_length {
                let Some(obj_idx) = cur_obj else {
                    break;
                };
                let Kind::Bone(bone) = &document.objects[obj_idx].kind else {
                    break;
                };
                let Some(node_slot) = slot_of[obj_idx] else {
                    break;
                };
                let next_obj = document
                    .objects
                    .iter()
                    .enumerate()
                    .find(|(_, o)| {
                        o.parent == Some(obj_idx as ObjectIndex) && matches!(o.kind, Kind::Bone(_))
                    })
                    .map(|(i, _)| i);
                let length = if bone.length > 1e-4 {
                    bone.length
                } else if let Some(next_slot) = next_obj.and_then(|i| slot_of[i]) {
                    let p = nodes[next_slot].setup;
                    Vec2::new(p.x, p.y).length().max(1.0)
                } else {
                    1.0
                };
                let descendants = node_descendants(&nodes, node_slot);
                links.push(BoneChainLink {
                    node: node_slot,
                    length,
                    descendants,
                });
                cur_obj = next_obj;
            }
            if !links.is_empty() {
                bone_dynamics.push(BoneDynamicsDef {
                    links,
                    params: BoneDynamicsParams {
                        stiffness: d.stiffness,
                        damping: d.damping,
                        gravity_scale: d.gravity_scale,
                        inertia_scale: d.inertia_scale,
                        angle_limit: d.angle_limit,
                    },
                });
            }
        }

        let mut sprites = Vec::new();
        for (index, object) in document.objects.iter().enumerate() {
            let (Some(draw), Some(points)) = (object.kind.draw(), object.kind.moved_points()) else {
                continue;
            };
            let node = slot_of[index].expect("what is drawn is a node");
            let skin = document
                .objects
                .iter()
                .enumerate()
                .find_map(|(skin_index, child)| match &child.kind {
                    Kind::Skin(skin) if child.parent == Some(index as ObjectIndex) => {
                        let bones: Vec<usize> = document
                            .objects
                            .iter()
                            .filter(|b| b.parent == Some(skin_index as ObjectIndex))
                            .filter_map(|b| match &b.kind {
                                Kind::SkinBone(b) => slot_of[b.bone as usize],
                                _ => None,
                            })
                            .collect();
                        let bind = bones
                            .iter()
                            .map(|&bone| setup_world[bone].inverse() * setup_world[node])
                            .collect();
                        let indices = document.accessor_bytes(skin.bone_indices);
                        let weights = document.accessor_bytes(skin.weights);
                        let influences = indices
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .zip(weights.as_chunks::<4>().0)
                            .map(|(i, w)| {
                                let total: f32 = w.iter().map(|&w| f32::from(w)).sum();
                                let mut out = [(0u8, 0.0f32); 4];
                                for k in 0..4 {
                                    out[k] = (
                                        i[k],
                                        if total > 0.0 {
                                            f32::from(w[k]) / total
                                        } else {
                                            0.0
                                        },
                                    );
                                }
                                out
                            })
                            .collect();
                        Some(SkinDef {
                            bones,
                            bind,
                            influences,
                        })
                    }
                    _ => None,
                });
            let rest = document.read_vec2(points);
            let look = match &object.kind {
                Kind::Sprite(sprite) => Look::Image {
                    texture: document.texture_slot(sprite.texture),
                    mesh: Arc::new(Mesh {
                        uvs: document.read_vec2(sprite.uvs),
                        indices: document.read_indices(sprite.triangles),
                    }),
                },
                Kind::Shape(shape) => Look::Shape(ShapeDef::new(
                    shape,
                    document.path(shape).expect("validated path"),
                    setup_world[node],
                )),
                _ => unreachable!("only sprites and shapes are drawn"),
            };
            let indices: &[u32] = match &look {
                Look::Image { mesh, .. } => &mesh.indices,
                Look::Shape(_) => &[],
            };
            let soft_body = document.objects.iter().find_map(|child| match &child.kind {
                Kind::SoftBody(body) if child.parent == Some(index as ObjectIndex) => {
                    Some(SoftBodyDef::new(
                        document.read_f32(body.pin_weights),
                        indices,
                        physics::Params {
                            stiffness: body.stiffness,
                            damping: body.damping,
                            iterations: body.iterations.min(64),
                            anchor_stiffness: body.anchor_stiffness,
                            gravity_scale: body.gravity_scale,
                            inertia_scale: body.inertia_scale,
                        },
                    ))
                }
                _ => None,
            });
            sprites.push(SpriteDef {
                name: object.name.clone(),
                blend_mode: draw.blend_mode,
                look,
                node,
                draw_order: draw.draw_order,
                rest,
                soft_body,
                skin,
                clip: None,
            });
        }

        let sprite_objects: Vec<usize> = document
            .objects
            .iter()
            .enumerate()
            .filter(|(_, o)| o.kind.draw().is_some())
            .map(|(i, _)| i)
            .collect();
        for (slot, &object) in sprite_objects.iter().enumerate() {
            let masks: Vec<(usize, bool)> = document
                .objects
                .iter()
                .filter(|o| o.parent == Some(object as ObjectIndex))
                .filter_map(|o| match &o.kind {
                    Kind::ClipMask(mask) => Some((
                        sprite_objects
                            .iter()
                            .position(|&s| s == mask.source as usize)
                            .expect("validated sprite"),
                        mask.invert,
                    )),
                    _ => None,
                })
                .collect();
            if let Some(&(_, invert)) = masks.first() {
                sprites[slot].clip = Some(Clip {
                    masks: masks.into_iter().map(|(m, _)| m).collect(),
                    invert,
                });
            }
        }

        let mut animation_slot = vec![None; document.objects.len()];
        let mut animation_names = Vec::new();
        let mut animations = Vec::new();
        for (index, object) in document.objects.iter().enumerate() {
            if let Kind::Animation(animation) = &object.kind {
                animation_slot[index] = Some(animations.len());
                animation_names.push(object.name.clone());
                animations.push(AnimationDef::new(animation.duration, animation.loop_mode));
            }
        }
        let sprite_slot = |object: u32| {
            document.objects[..object as usize]
                .iter()
                .filter(|o| o.kind.draw().is_some())
                .count()
        };
        for (index, object) in document.objects.iter().enumerate() {
            let Kind::Track(track) = &object.kind else {
                continue;
            };
            let animation = object
                .parent
                .and_then(|p| animation_slot[p as usize])
                .expect("validate() guarantees a track sits in an animation");
            if track.property == phane_format::keys::prop::VERTEX_OFFSETS {
                let keys = document
                    .objects
                    .iter()
                    .filter(|k| k.parent == Some(index as ObjectIndex))
                    .filter_map(|k| match &k.kind {
                        Kind::KeyDeform(key) => {
                            Some((key.clone(), document.read_vec2(key.offsets)))
                        }
                        _ => None,
                    });
                animations[animation].deforms.push(DeformTrack {
                    sprite: sprite_slot(track.target),
                    curve: DeformCurve::new(keys),
                });
                continue;
            }
            let keys = document
                .objects
                .iter()
                .filter(|k| k.parent == Some(index as ObjectIndex))
                .filter_map(|k| match &k.kind {
                    Kind::KeyFloat(key) => Some(*key),
                    _ => None,
                });
            animations[animation].tracks.push(TrackDef {
                node: slot_of[track.target as usize].expect("validate() guarantees a node target"),
                property: track.property,
                curve: FloatCurve::new(keys),
            });
        }

        let mut event_slot = vec![None; document.objects.len()];
        let mut events = Vec::new();
        for (index, object) in document.objects.iter().enumerate() {
            if let Kind::Event(event) = &object.kind {
                event_slot[index] = Some(events.len());
                events.push(FiredEvent {
                    name: object.name.as_str().into(),
                    payload: event.payload.as_str().into(),
                });
            }
        }
        for object in &document.objects {
            let Kind::KeyEvent(key) = &object.kind else {
                continue;
            };
            let track = object.parent.expect("validated parent") as usize;
            let animation = document.objects[track]
                .parent
                .and_then(|a| animation_slot[a as usize])
                .expect("validated: an event track sits in an animation");
            animations[animation].events.push((
                key.key.time,
                event_slot[key.event as usize].expect("validated event"),
            ));
        }
        for animation in &mut animations {
            animation.events.sort_by(|a, b| a.0.total_cmp(&b.0));
        }

        // The first state machine drives the character.
        let (inputs, layers, input_slot) = state_machine::build(&document, &animation_slot);

        // Reactions to the pointer.
        let children_of = |parent: usize| {
            document
                .objects
                .iter()
                .enumerate()
                .filter(move |(_, o)| o.parent == Some(parent as ObjectIndex))
        };
        let mut hit_areas = Vec::new();
        for (index, object) in document.objects.iter().enumerate() {
            let Kind::HitArea(area) = &object.kind else {
                continue;
            };
            let node = slot_of[object.parent.expect("validated parent") as usize]
                .expect("a hit area sits on a node");
            let listeners = children_of(index)
                .filter_map(|(listener_index, l)| match &l.kind {
                    Kind::Listener(listener) => Some(ListenerDef {
                        event: listener.event,
                        actions: children_of(listener_index)
                            .filter_map(|(_, a)| match &a.kind {
                                Kind::SetInput(set) => Some(Action::SetInput {
                                    input: input_slot[set.input as usize].expect("validated input"),
                                    value: set.value,
                                }),
                                Kind::FireTrigger(fire) => Some(Action::Fire(
                                    input_slot[fire.input as usize].expect("validated input"),
                                )),
                                Kind::EmitEvent(emit) => Some(Action::Emit(
                                    event_slot[emit.event as usize].expect("validated event"),
                                )),
                                _ => None,
                            })
                            .collect(),
                    }),
                    _ => None,
                })
                .collect();
            hit_areas.push(HitAreaDef {
                name: object.name.clone(),
                node,
                shape: Shape::from_format(
                    area.shape,
                    (area.polygon != u32::MAX).then(|| document.read_vec2(area.polygon)),
                    (area.mesh != u32::MAX).then(|| sprite_slot(area.mesh)),
                ),
                listeners,
            });
        }
        let follows = document
            .objects
            .iter()
            .filter_map(|o| match &o.kind {
                Kind::PointerFollow(f) => Some(FollowDef {
                    origin: slot_of[f.origin as usize].expect("validated node"),
                    input_x: input_slot[f.input_x as usize].expect("validated input"),
                    input_y: input_slot[f.input_y as usize].expect("validated input"),
                    range: Vec2::new(f.range_x, f.range_y).max(Vec2::splat(f32::EPSILON)),
                    smoothing: f.smoothing.max(0.0),
                    active: f.active,
                }),
                _ => None,
            })
            .collect();

        Ok(Arc::new(Self {
            meta: document.meta,
            canvas,
            origin,
            blend_space,
            nodes,
            bone_dynamics,
            sprites,
            animation_names,
            animations,
            inputs,
            layers,
            events,
            hit_areas,
            follows,
            textures: document.textures,
        }))
    }

    pub fn meta(&self) -> &phane_format::Meta {
        &self.meta
    }

    /// The canvas size in character pixels.
    pub fn canvas(&self) -> Vec2 {
        self.canvas
    }

    /// The space the character's colors are mixed in: that of the target it is
    /// drawn to.
    pub fn blend_space(&self) -> BlendSpace {
        self.blend_space
    }

    /// The character's anchor point on the canvas, as fractions of its size.
    pub fn origin(&self) -> Vec2 {
        self.origin
    }

    pub fn sprites(&self) -> &[SpriteDef] {
        &self.sprites
    }

    /// Premultiplied sRGB RGBA8 textures with their mip chains.
    pub fn textures(&self) -> &[Arc<Image>] {
        &self.textures
    }

    /// The inputs a host can set, in file order.
    pub fn inputs(&self) -> impl Iterator<Item = (&str, InputKind)> {
        self.inputs.iter().map(|i| (i.name.as_str(), i.kind))
    }

    /// The events a character of this file may report.
    pub fn events(&self) -> &[FiredEvent] {
        &self.events
    }

    /// Names of animations in file order (for editor timeline selection).
    pub fn animation_names(&self) -> &[String] {
        &self.animation_names
    }

    /// The longest animation a state plays (for exit times).
    fn state_duration(&self, layer: &LayerDef, state: usize) -> f32 {
        let mut weights = Vec::new();
        let all = vec![1.0; self.inputs.len()];
        layer.states[state].kind.weights(&all, &mut weights);
        match &layer.states[state].kind {
            state_machine::StateKind::Animation(a) => self.animations[*a].duration(),
            _ => weights
                .iter()
                .map(|(a, _)| self.animations[*a].duration())
                .fold(0.0, f32::max),
        }
    }

    /// A new instance in its setup pose.
    pub fn instantiate(self: &Arc<Self>) -> Character {
        Character::new(self.clone())
    }
}

fn nearest_node(
    document: &Document,
    mut parent: Option<ObjectIndex>,
    slot_of: &[Option<usize>],
) -> Option<usize> {
    while let Some(p) = parent {
        if let Some(slot) = slot_of[p as usize] {
            return Some(slot);
        }
        parent = document.objects[p as usize].parent;
    }
    None
}

fn node_descendants(nodes: &[NodeDef], ancestor: usize) -> Vec<usize> {
    let mut is_desc = vec![false; nodes.len()];
    let mut out = Vec::new();
    for (slot, node) in nodes.iter().enumerate().skip(ancestor + 1) {
        if let Some(p) = node.parent
            && (p == ancestor || is_desc[p])
        {
            is_desc[slot] = true;
            out.push(slot);
        }
    }
    out
}

/// World transforms (and opacities) of every node from their local properties;
/// parents come before children.
fn world_transforms(
    nodes: &[NodeDef],
    local: &[NodeProps],
    world: &mut [Affine2],
    opacity: &mut [f32],
) {
    for (slot, node) in nodes.iter().enumerate() {
        let p = &local[slot];
        let transform = Affine2::from_scale_angle_translation(
            Vec2::new(p.scale_x, p.scale_y),
            p.rotation,
            Vec2::new(p.x, p.y),
        );
        (world[slot], opacity[slot]) = match node.parent {
            Some(parent) => (world[parent] * transform, opacity[parent] * p.opacity),
            None => (transform, p.opacity),
        };
    }
}

/// One instance of a character: its own time, inputs, pose and physics.
#[derive(Debug)]
pub struct Character {
    file: Arc<File>,
    local: Vec<NodeProps>,
    world: Vec<Affine2>,
    world_opacity: Vec<f32>,
    inputs: Vec<f32>,
    triggered: Vec<bool>,
    inputs_changed: bool,
    layers: Vec<LayerState>,
    events: Vec<FiredEvent>,
    positions: Vec<Vec<Vec2>>,
    /// Per sprite: this frame's vertex offsets (blend shapes), in its own space.
    offsets: Vec<Vec<Vec2>>,
    bodies: Vec<Option<SoftBody>>,
    /// Per sprite: the outlines of a shape as it is now.
    shapes: Vec<Option<ShapeState>>,
    /// Target pixels per character pixel the outlines are fine enough for.
    detail: f32,
    bone_chains: Vec<BoneDynamics>,
    host_position: Vec2,
    order: Vec<usize>,
    drawn_once: bool,
    random: u64,
    scratch_weights: Vec<(usize, f32)>,
    scratch_delta: HashMap<(usize, u32), f32>,
    scratch_events: Vec<usize>,
    scratch_deform: HashMap<usize, Vec<Vec2>>,
    scratch_bones: Vec<Affine2>,
    /// Where the pointer is, in character pixels, while over the host.
    pointer: Option<Vec2>,
    pressed: bool,
    /// Per hit area: whether the pointer is over it, and whether a press began on it.
    hovered: Vec<bool>,
    pressed_on: Vec<bool>,
}

static SEED: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);

/// xorshift64*: a uniform value in 0..1.
fn xorshift(state: &mut u64) -> f32 {
    *state ^= *state >> 12;
    *state ^= *state << 25;
    *state ^= *state >> 27;
    (state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32 / (1u64 << 24) as f32
}

impl Character {
    fn new(file: Arc<File>) -> Self {
        let mut order: Vec<usize> = (0..file.sprites.len()).collect();
        order.sort_by_key(|&i| file.sprites[i].draw_order);
        let inputs = file
            .inputs
            .iter()
            .map(|i| match i.kind {
                InputKind::Number { default, .. } => default,
                InputKind::Bool { default } => f32::from(u8::from(default)),
                InputKind::Trigger => 0.0,
            })
            .collect();
        let mut character = Self {
            local: file.nodes.iter().map(|n| n.setup).collect(),
            world: vec![Affine2::IDENTITY; file.nodes.len()],
            world_opacity: vec![1.0; file.nodes.len()],
            inputs,
            triggered: vec![false; file.inputs.len()],
            inputs_changed: false,
            layers: file.layers.iter().map(LayerState::new).collect(),
            events: Vec::new(),
            positions: file.sprites.iter().map(|s| s.rest.clone()).collect(),
            offsets: file
                .sprites
                .iter()
                .map(|s| vec![Vec2::ZERO; s.rest.len()])
                .collect(),
            bodies: file
                .sprites
                .iter()
                .map(|s| s.soft_body.as_ref().map(|_| SoftBody::default()))
                .collect(),
            shapes: file
                .sprites
                .iter()
                .map(|s| matches!(s.look, Look::Shape(_)).then(ShapeState::default))
                .collect(),
            detail: 1.0,
            bone_chains: (0..file.bone_dynamics.len())
                .map(|_| BoneDynamics::default())
                .collect(),
            host_position: Vec2::ZERO,
            order,
            drawn_once: false,
            random: SEED.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed) | 1,
            scratch_weights: Vec::new(),
            scratch_delta: HashMap::new(),
            scratch_events: Vec::new(),
            scratch_deform: HashMap::new(),
            scratch_bones: Vec::new(),
            pointer: None,
            pressed: false,
            hovered: vec![false; file.hit_areas.len()],
            pressed_on: vec![false; file.hit_areas.len()],
            file,
        };
        character.pose(0.0);
        character
    }

    pub fn file(&self) -> &Arc<File> {
        &self.file
    }

    /// Where the host shows the character, in screen pixels. Moving it is felt
    /// by soft bodies as inertia, scaled by their `inertia_scale`.
    pub fn set_host_position(&mut self, position: Vec2) {
        self.host_position = position;
    }

    /// How large the character is shown: target pixels per character pixel.
    /// Vector shapes are cut finely enough for it, anew only when the size has
    /// doubled or halved. Returns whether they were.
    pub fn set_scale(&mut self, scale: f32) -> bool {
        let detail = scale.clamp(1.0 / 64.0, 1024.0).log2().ceil().exp2();
        let finer = detail != self.detail;
        if finer {
            self.detail = detail;
            for shape in self.shapes.iter_mut().flatten() {
                *shape = ShapeState::default();
            }
            self.outline_shapes();
        }
        finer
    }

    fn outline_shapes(&mut self) {
        for (index, sprite) in self.file.sprites.iter().enumerate() {
            if let (Look::Shape(def), Some(state)) = (&sprite.look, &mut self.shapes[index]) {
                state.follow(def, &self.positions[index], self.world[sprite.node], self.detail);
            }
        }
    }

    /// Seeds the random source (transition delays), for reproducible runs.
    pub fn set_seed(&mut self, seed: u64) {
        self.random = seed | 1;
    }

    fn input_index(&self, name: &str, ok: fn(&InputKind) -> bool) -> Result<usize, InputError> {
        let index = self
            .file
            .inputs
            .iter()
            .position(|i| i.name == name)
            .ok_or_else(|| InputError::Unknown(name.to_string()))?;
        if ok(&self.file.inputs[index].kind) {
            Ok(index)
        } else {
            Err(InputError::WrongKind(name.to_string()))
        }
    }

    /// Sets a number input, clamped to its range.
    pub fn set_number(&mut self, name: &str, value: f32) -> Result<(), InputError> {
        let index = self.input_index(name, |k| matches!(k, InputKind::Number { .. }))?;
        let InputKind::Number { min, max, .. } = self.file.inputs[index].kind else {
            unreachable!("checked above");
        };
        let value = value.clamp(min, max);
        if self.inputs[index] != value {
            self.inputs[index] = value;
            self.inputs_changed = true;
        }
        Ok(())
    }

    pub fn number(&self, name: &str) -> Result<f32, InputError> {
        Ok(self.inputs[self.input_index(name, |k| matches!(k, InputKind::Number { .. }))?])
    }

    pub fn set_bool(&mut self, name: &str, value: bool) -> Result<(), InputError> {
        let index = self.input_index(name, |k| matches!(k, InputKind::Bool { .. }))?;
        let value = f32::from(u8::from(value));
        if self.inputs[index] != value {
            self.inputs[index] = value;
            self.inputs_changed = true;
        }
        Ok(())
    }

    pub fn boolean(&self, name: &str) -> Result<bool, InputError> {
        Ok(self.inputs[self.input_index(name, |k| matches!(k, InputKind::Bool { .. }))?] != 0.0)
    }

    /// Fires a trigger input; the next advance sees it, then it clears.
    pub fn fire(&mut self, name: &str) -> Result<(), InputError> {
        let index = self.input_index(name, |k| matches!(k, InputKind::Trigger))?;
        self.triggered[index] = true;
        self.inputs_changed = true;
        Ok(())
    }

    /// The name of the first hit area under `at` (character pixels), if any:
    /// what a host uses to let clicks elsewhere pass through.
    pub fn hit_test(&self, at: Vec2) -> Option<&str> {
        let index = self.area_at(at)?;
        Some(self.file.hit_areas[index].name.as_str())
    }

    fn area_at(&self, at: Vec2) -> Option<usize> {
        (0..self.file.hit_areas.len()).find(|&i| self.area_contains(i, at))
    }

    fn area_contains(&self, index: usize, at: Vec2) -> bool {
        self.file.hit_areas[index].contains(at, &self.world, |sprite| {
            match (&self.file.sprites[sprite].look, &self.shapes[sprite]) {
                (Look::Shape(_), Some(shape)) => shape.meshes(),
                (Look::Image { mesh, .. }, _) => {
                    vec![(&self.positions[sprite], &mesh.indices)]
                }
                (Look::Shape(_), None) => Vec::new(),
            }
        })
    }

    /// The pointer moved to `at` (character pixels): enter and exit listeners run.
    pub fn pointer_move(&mut self, at: Vec2) {
        self.pointer = Some(at);
        for index in 0..self.file.hit_areas.len() {
            let inside = self.area_contains(index, at);
            if inside != self.hovered[index] {
                self.hovered[index] = inside;
                self.run_listeners(
                    index,
                    if inside {
                        PointerEvent::Enter
                    } else {
                        PointerEvent::Exit
                    },
                );
            }
        }
    }

    /// A button went down at `at`: down listeners of the areas under it run.
    pub fn pointer_down(&mut self, at: Vec2) {
        self.pointer_move(at);
        self.pressed = true;
        for index in 0..self.file.hit_areas.len() {
            self.pressed_on[index] = self.hovered[index];
            if self.hovered[index] {
                self.run_listeners(index, PointerEvent::Down);
            }
        }
    }

    /// The button went up at `at`: up listeners run, and click listeners of
    /// areas the press began on and ends on.
    pub fn pointer_up(&mut self, at: Vec2) {
        self.pointer_move(at);
        self.pressed = false;
        for index in 0..self.file.hit_areas.len() {
            if self.hovered[index] {
                self.run_listeners(index, PointerEvent::Up);
                if self.pressed_on[index] {
                    self.run_listeners(index, PointerEvent::Click);
                }
            }
            self.pressed_on[index] = false;
        }
    }

    /// The pointer left the host: every hovered area's exit listeners run.
    pub fn pointer_exit(&mut self) {
        self.pointer = None;
        self.pressed = false;
        for index in 0..self.file.hit_areas.len() {
            self.pressed_on[index] = false;
            if self.hovered[index] {
                self.hovered[index] = false;
                self.run_listeners(index, PointerEvent::Exit);
            }
        }
    }

    fn run_listeners(&mut self, area: usize, event: PointerEvent) {
        let file = self.file.clone();
        for listener in file.hit_areas[area]
            .listeners
            .iter()
            .filter(|l| l.event == event)
        {
            for action in &listener.actions {
                match *action {
                    Action::SetInput { input, value } => {
                        let value = match file.inputs[input].kind {
                            InputKind::Number { min, max, .. } => value.clamp(min, max),
                            _ => f32::from(u8::from(value != 0.0)),
                        };
                        if self.inputs[input] != value {
                            self.inputs[input] = value;
                            self.inputs_changed = true;
                        }
                    }
                    Action::Fire(input) => {
                        self.triggered[input] = true;
                        self.inputs_changed = true;
                    }
                    Action::Emit(event) => self.events.push(file.events[event].clone()),
                }
            }
        }
    }

    /// Moves pointer-followed inputs toward where the pointer is.
    fn follow_pointer(&mut self, dt: f32) {
        let file = self.file.clone();
        let hovering = self.hovered.iter().any(|h| *h);
        for follow in &file.follows {
            let active = match follow.active {
                FollowWhen::Always => self.pointer.is_some(),
                FollowWhen::Hover => hovering,
                FollowWhen::Pressed => self.pressed,
            };
            let target = match self.pointer {
                Some(at) if active => ((at - self.world[follow.origin].translation) / follow.range)
                    .clamp(Vec2::NEG_ONE, Vec2::ONE),
                _ => Vec2::ZERO,
            };
            let blend = if follow.smoothing > 0.0 {
                1.0 - (-dt / follow.smoothing).exp()
            } else {
                1.0
            };
            for (input, target) in [(follow.input_x, target.x), (follow.input_y, target.y)] {
                let InputKind::Number { min, max, .. } = file.inputs[input].kind else {
                    continue;
                };
                let current = self.inputs[input];
                let next = (current + (target - current) * blend).clamp(min, max);
                if (next - current).abs() > 1e-5 {
                    self.inputs[input] = next;
                    self.inputs_changed = true;
                }
            }
        }
    }

    /// The events reported since the last call, oldest first.
    pub fn drain_events(&mut self) -> Vec<FiredEvent> {
        std::mem::take(&mut self.events)
    }

    /// Advances time by `dt` seconds. Returns whether anything visible changed,
    /// so a host can skip redrawing a character at rest.
    pub fn advance(&mut self, dt: f32) -> bool {
        let dt = dt.clamp(0.0, 0.25);
        self.follow_pointer(dt);
        let file = self.file.clone();
        let mut changed = !self.drawn_once || std::mem::take(&mut self.inputs_changed);
        self.drawn_once = true;

        let mut seed = self.random;
        let mut random = || xorshift(&mut seed);
        for (index, layer) in file.layers.iter().enumerate() {
            changed |= self.layers[index].tick(layer, dt);

            // Events the current state's animations passed, before it may be left.
            let state = &self.layers[index];
            layer.states[state.state]
                .kind
                .weights(&self.inputs, &mut self.scratch_weights);
            for &(animation, weight) in &self.scratch_weights {
                if weight <= 0.0 {
                    continue;
                }
                let animation = &file.animations[animation];
                changed |= dt > 0.0 && animation.is_playing(state.previous_time.max(0.0));
                self.scratch_events.clear();
                animation.events_passed(state.previous_time, state.time, &mut self.scratch_events);
                self.events
                    .extend(self.scratch_events.iter().map(|&e| file.events[e].clone()));
            }

            changed |= self.layers[index].transition(
                layer,
                |s| file.state_duration(layer, s),
                &self.inputs,
                &self.triggered,
                dt,
                &mut random,
            );
        }
        self.random = seed;
        self.triggered.fill(false);
        changed |= self.pose(dt);
        changed
    }

    /// Applies the layers at their current times, transforms, deforms and
    /// simulates. Returns whether a soft body is still moving.
    fn pose(&mut self, dt: f32) -> bool {
        let file = self.file.clone();
        for (local, node) in self.local.iter_mut().zip(&file.nodes) {
            *local = node.setup;
        }
        for offsets in &mut self.offsets {
            offsets.fill(Vec2::ZERO);
        }
        for (layer, state) in file.layers.iter().zip(&self.layers) {
            // Each state's delta from the base: the value below this layer for
            // an override layer, the setup value for an additive one. A
            // crossfade mixes the old state's delta out and the new one's in.
            self.scratch_delta.clear();
            for delta in self.scratch_deform.values_mut() {
                delta.fill(Vec2::ZERO);
            }
            let fade = state.fading.map(|(from, from_time, elapsed, duration)| {
                (from, from_time, (elapsed / duration).clamp(0.0, 1.0))
            });
            let mut contributions = vec![(state.state, state.time, fade.map_or(1.0, |f| f.2))];
            if let Some((from, from_time, f)) = fade {
                contributions.push((from, from_time, 1.0 - f));
            }
            for (state_index, time, factor) in contributions {
                layer.states[state_index]
                    .kind
                    .weights(&self.inputs, &mut self.scratch_weights);
                for &(animation, weight) in &self.scratch_weights {
                    let animation = &file.animations[animation];
                    for track in &animation.tracks {
                        let Some(value) = animation.sample(track, time) else {
                            continue;
                        };
                        let base = match layer.blend {
                            LayerBlend::Override => self.local[track.node].get_f32(track.property),
                            LayerBlend::Additive => {
                                file.nodes[track.node].setup.get_f32(track.property)
                            }
                        }
                        .unwrap_or(0.0);
                        *self
                            .scratch_delta
                            .entry((track.node, track.property))
                            .or_default() += factor * weight * (value - base);
                    }
                    for track in &animation.deforms {
                        let current = &self.offsets[track.sprite];
                        let delta = self
                            .scratch_deform
                            .entry(track.sprite)
                            .or_insert_with(|| vec![Vec2::ZERO; current.len()]);
                        let scale = factor * weight;
                        if animation.accumulate_deform(track, time, scale, delta)
                            && layer.blend == LayerBlend::Override
                        {
                            // Override: a delta from what is below this layer.
                            for (d, c) in delta.iter_mut().zip(current) {
                                *d -= *c * scale;
                            }
                        }
                    }
                }
            }
            for (&(node, property), &delta) in &self.scratch_delta {
                let local = &mut self.local[node];
                let current = local.get_f32(property).unwrap_or(0.0);
                local.set_f32(property, current + layer.weight * delta);
            }
            for (&sprite, delta) in &self.scratch_deform {
                for (o, d) in self.offsets[sprite].iter_mut().zip(delta) {
                    *o += *d * layer.weight;
                }
            }
        }

        world_transforms(
            &file.nodes,
            &self.local,
            &mut self.world,
            &mut self.world_opacity,
        );

        let mut moving = false;
        for (def, chain) in file.bone_dynamics.iter().zip(&mut self.bone_chains) {
            moving |= chain.step(def, &mut self.world, self.host_position, dt);
        }

        for (index, sprite) in file.sprites.iter().enumerate() {
            let positions = &mut self.positions[index];
            let offsets = &self.offsets[index];
            match &sprite.skin {
                // Each vertex blends its bones' current world transforms,
                // applied to the mesh from the bind (setup) pose.
                Some(skin) => {
                    self.scratch_bones.clear();
                    self.scratch_bones.extend(
                        skin.bones
                            .iter()
                            .zip(&skin.bind)
                            .map(|(&bone, bind)| self.world[bone] * *bind),
                    );
                    for ((position, rest), (offset, influences)) in positions
                        .iter_mut()
                        .zip(&sprite.rest)
                        .zip(offsets.iter().zip(&skin.influences))
                    {
                        let base = *rest + *offset;
                        *position = influences
                            .iter()
                            .filter(|(_, w)| *w > 0.0)
                            .map(|&(bone, w)| {
                                self.scratch_bones[usize::from(bone)].transform_point2(base) * w
                            })
                            .sum();
                    }
                }
                None => {
                    let world = self.world[sprite.node];
                    for ((position, rest), offset) in
                        positions.iter_mut().zip(&sprite.rest).zip(offsets)
                    {
                        *position = world.transform_point2(*rest + *offset);
                    }
                }
            }
            if let (Some(def), Some(body)) = (&sprite.soft_body, &mut self.bodies[index]) {
                moving |= body.step(def, positions, self.host_position, dt);
            }
        }
        self.outline_shapes();
        moving
    }

    /// Evaluates a single animation at `time` (seconds) directly onto the setup
    /// pose without running state machines or physics — used by the editor's
    /// timeline scrubber for exact WYSIWYG playback.
    pub fn evaluate_animation(&mut self, animation_index: usize, time: f32) {
        let file = self.file.clone();
        for (local, node) in self.local.iter_mut().zip(&file.nodes) {
            *local = node.setup;
        }
        for offsets in &mut self.offsets {
            offsets.fill(Vec2::ZERO);
        }
        if let Some(animation) = file.animations.get(animation_index) {
            for track in &animation.tracks {
                if let Some(value) = animation.sample(track, time) {
                    self.local[track.node].set_f32(track.property, value);
                }
            }
            for track in &animation.deforms {
                animation.accumulate_deform(track, time, 1.0, &mut self.offsets[track.sprite]);
            }
        }
        world_transforms(
            &file.nodes,
            &self.local,
            &mut self.world,
            &mut self.world_opacity,
        );
        self.deform_sprites(&file);
    }

    /// Resets the character to its setup pose (no animation, no physics).
    pub fn reset_to_setup_pose(&mut self) {
        let file = self.file.clone();
        for (local, node) in self.local.iter_mut().zip(&file.nodes) {
            *local = node.setup;
        }
        for offsets in &mut self.offsets {
            offsets.fill(Vec2::ZERO);
        }
        world_transforms(
            &file.nodes,
            &self.local,
            &mut self.world,
            &mut self.world_opacity,
        );
        self.deform_sprites(&file);
    }

    fn deform_sprites(&mut self, file: &File) {
        for (index, sprite) in file.sprites.iter().enumerate() {
            let positions = &mut self.positions[index];
            let offsets = &self.offsets[index];
            match &sprite.skin {
                Some(skin) => {
                    self.scratch_bones.clear();
                    self.scratch_bones.extend(
                        skin.bones
                            .iter()
                            .zip(&skin.bind)
                            .map(|(&bone, bind)| self.world[bone] * *bind),
                    );
                    for ((position, rest), (offset, influences)) in positions
                        .iter_mut()
                        .zip(&sprite.rest)
                        .zip(offsets.iter().zip(&skin.influences))
                    {
                        let base = *rest + *offset;
                        *position = influences
                            .iter()
                            .filter(|(_, w)| *w > 0.0)
                            .map(|&(bone, w)| {
                                self.scratch_bones[usize::from(bone)].transform_point2(base) * w
                            })
                            .sum();
                    }
                }
                None => {
                    let world = self.world[sprite.node];
                    for ((position, rest), offset) in
                        positions.iter_mut().zip(&sprite.rest).zip(offsets)
                    {
                        *position = world.transform_point2(*rest + *offset);
                    }
                }
            }
        }
        self.outline_shapes();
    }

    /// A sprite's deformed vertices, or the points of a shape's path, this
    /// frame, in character pixels.
    pub fn positions(&self, sprite: usize) -> &[Vec2] {
        &self.positions[sprite]
    }

    /// What to draw this frame, back to front, with `transform` from character
    /// pixels to those of the target. The target mixes colors in
    /// [`File::blend_space`].
    pub fn items(&self, transform: Affine2) -> Vec<Item<'_>> {
        // What a sprite is made of, back to front.
        let parts = |index: usize| -> Vec<Item<'_>> {
            match (&self.file.sprites[index].look, &self.shapes[index]) {
                (Look::Image { texture, mesh }, _) => vec![Item::Mesh {
                    mesh,
                    positions: &self.positions[index],
                    paint: Paint::Image(&self.file.textures[*texture]),
                    transform,
                    style: Style::default(),
                }],
                (Look::Shape(def), Some(state)) => state.items(def, transform),
                (Look::Shape(_), None) => Vec::new(),
            }
        };
        let mut last: Option<(&Clip, Arc<render::Clip<'_>>)> = None;
        let mut items = Vec::with_capacity(self.order.len());
        for &index in &self.order {
            let def = &self.file.sprites[index];
            let clip = def.clip.as_ref().map(|clip| match &last {
                Some((of, made)) if *of == clip => Arc::clone(made),
                _ => {
                    let made = Arc::new(render::Clip {
                        masks: clip.masks.iter().flat_map(|&mask| parts(mask)).collect(),
                        invert: clip.invert,
                    });
                    last = Some((clip, Arc::clone(&made)));
                    made
                }
            });
            let style = Style {
                opacity: self.world_opacity[def.node],
                blend: def.blend_mode,
                clip,
            };
            let mut parts = parts(index);
            // Fill and stroke fade and blend as one; opaque ones need no group.
            let as_one = style.opacity < 1.0 || style.blend != BlendMode::Normal;
            if parts.len() > 1 && as_one {
                items.push(Item::Group {
                    items: parts,
                    style,
                });
            } else {
                items.extend(parts.drain(..).map(|part| part.styled(style.clone())));
            }
        }
        items
    }
}
