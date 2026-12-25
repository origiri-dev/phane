//! Every object type of the format, as Rust types: the schema itself.
//!
//! A type's struct carries its type key, its allowed parents and, per field,
//! the property key and role (see `phane-schema-derive`). Adding a type is
//! adding a struct here and its name to `kinds!`; readers, writers, the
//! directory loader and reference validation pick it up from the schema.
//!
//! A type with key `t` owns property keys `10t..=10t+9`; keys 1 to 9 belong
//! to every object (`keys::prop`). Keys are never changed or reused.

use phane_schema_derive::{Schema, SchemaEnum};

pub use laminis_color::{BlendMode, BlendSpace};

use crate::FormatError;
use crate::keys::Backing;
use crate::schema::{FieldDef, FieldValue, JsonContext, Schema, Value};

/// Makes an enum of another crate a property value: a stable id on the wire, a
/// name in JSON, as `SchemaEnum` does for the enums defined here.
macro_rules! foreign_enum {
    ($type:ty { $($variant:ident = $id:literal $name:literal,)* }) => {
        impl FieldValue for $type {
            const BACKING: Backing = Backing::VarUint;

            fn to_value(&self) -> Value {
                Value::VarUint(match self { $(Self::$variant => $id,)* })
            }

            /// An id from a newer version falls back to the default.
            fn from_value(value: &Value) -> Result<Self, FormatError> {
                match value {
                    Value::VarUint(id) => Ok(match id {
                        $($id => Self::$variant,)*
                        _ => Self::default(),
                    }),
                    _ => Err(FormatError::Malformed(
                        "an enum property has the wrong backing type",
                    )),
                }
            }

            fn from_json(json: &serde_json::Value) -> Result<Self, FormatError> {
                match json.as_str() {
                    $(Some($name) => Ok(Self::$variant),)*
                    _ => Err(FormatError::Directory(format!(
                        "expected one of {}, found {json}", [$($name),*].join(", ")
                    ))),
                }
            }

            fn to_json(&self) -> serde_json::Value {
                serde_json::Value::String(match self { $(Self::$variant => $name,)* }.into())
            }
        }
    };
}

foreign_enum!(BlendMode {
    Normal = 0 "normal",
    Add = 1 "add",
    Multiply = 2 "multiply",
    Screen = 3 "screen",
    Overlay = 4 "overlay",
    Darken = 5 "darken",
    Lighten = 6 "lighten",
    ColorDodge = 7 "color_dodge",
    ColorBurn = 8 "color_burn",
    HardLight = 9 "hard_light",
    SoftLight = 10 "soft_light",
    Difference = 11 "difference",
    Exclusion = 12 "exclusion",
    Subtract = 13 "subtract",
});

foreign_enum!(BlendSpace {
    Srgb = 0 "srgb",
    Linear = 1 "linear",
});

/// The element type of an accessor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, SchemaEnum)]
pub enum ComponentType {
    #[default]
    #[schema(id = 0, name = "f32")]
    F32,
    #[schema(id = 1, name = "u32")]
    U32,
    #[schema(id = 2, name = "u16")]
    U16,
    #[schema(id = 3, name = "u8")]
    U8,
    #[schema(id = 4, name = "u8_normalized")]
    U8Normalized,
}

impl ComponentType {
    pub fn size(self) -> usize {
        match self {
            Self::F32 | Self::U32 => 4,
            Self::U16 => 2,
            Self::U8 | Self::U8Normalized => 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, SchemaEnum)]
pub enum LoopMode {
    #[schema(id = 0, name = "once")]
    Once,
    #[default]
    #[schema(id = 1, name = "loop")]
    Loop,
    #[schema(id = 2, name = "ping_pong")]
    PingPong,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, SchemaEnum)]
pub enum Interpolation {
    #[schema(id = 0, name = "hold")]
    Hold,
    #[default]
    #[schema(id = 1, name = "linear")]
    Linear,
    #[schema(id = 2, name = "bezier")]
    Bezier,
}

/// How the editor keeps a key's two handles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, SchemaEnum)]
pub enum HandleMode {
    /// Computed from the neighboring keys: smooth, without overshoot.
    #[default]
    #[schema(id = 0, name = "auto")]
    Auto,
    /// One straight line through the key.
    #[schema(id = 1, name = "aligned")]
    Aligned,
    #[schema(id = 2, name = "free")]
    Free,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, SchemaEnum)]
pub enum LayerBlend {
    #[default]
    #[schema(id = 0, name = "override")]
    Override,
    #[schema(id = 1, name = "additive")]
    Additive,
}

/// How a transition condition compares its input with its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, SchemaEnum)]
pub enum ConditionOp {
    #[default]
    #[schema(id = 0, name = "eq")]
    Eq,
    #[schema(id = 1, name = "ne")]
    Ne,
    #[schema(id = 2, name = "lt")]
    Lt,
    #[schema(id = 3, name = "le")]
    Le,
    #[schema(id = 4, name = "gt")]
    Gt,
    #[schema(id = 5, name = "ge")]
    Ge,
    /// The trigger input fired since the last advance.
    #[schema(id = 6, name = "triggered")]
    Triggered,
}

/// The shape of a hit area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, SchemaEnum)]
pub enum HitShape {
    /// A polygon in its parent node's space.
    #[default]
    #[schema(id = 0, name = "polygon")]
    Polygon,
    /// A sprite's current (deformed) mesh.
    #[schema(id = 1, name = "mesh")]
    Mesh,
}

/// What a listener reacts to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, SchemaEnum)]
pub enum PointerEvent {
    #[schema(id = 0, name = "enter")]
    Enter,
    #[schema(id = 1, name = "exit")]
    Exit,
    #[schema(id = 2, name = "down")]
    Down,
    #[schema(id = 3, name = "up")]
    Up,
    /// Down and up inside the area.
    #[default]
    #[schema(id = 4, name = "click")]
    Click,
}

/// When a pointer follower follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, SchemaEnum)]
pub enum FollowWhen {
    /// Whenever the pointer is over the host; back to rest when it leaves.
    #[default]
    #[schema(id = 0, name = "always")]
    Always,
    /// While the pointer is over one of the character's hit areas.
    #[schema(id = 1, name = "hover")]
    Hover,
    /// While a button is held.
    #[schema(id = 2, name = "pressed")]
    Pressed,
}

/// A node's transform and opacity relative to its parent (group).
#[derive(Debug, Clone, Copy, PartialEq, Schema)]
pub struct NodeProps {
    #[schema(key = 20, animatable)]
    pub x: f32,
    #[schema(key = 21, animatable)]
    pub y: f32,
    /// Radians, clockwise on screen (y points down).
    #[schema(key = 22, animatable)]
    pub rotation: f32,
    #[schema(key = 23, animatable, default = 1.0)]
    pub scale_x: f32,
    #[schema(key = 24, animatable, default = 1.0)]
    pub scale_y: f32,
    #[schema(key = 25, animatable, default = 1.0)]
    pub opacity: f32,
}

/// The root of a file: its canvas.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 1)]
pub struct Character {
    #[schema(key = 10)]
    pub width: f32,
    #[schema(key = 11)]
    pub height: f32,
    /// The anchor point on the canvas, as fractions of its size.
    #[schema(key = 12, default = 0.5)]
    pub origin_x: f32,
    #[schema(key = 13, default = 1.0)]
    pub origin_y: f32,
    /// The space the character's colors are mixed in, by whatever draws it.
    #[schema(key = 14)]
    pub blend_space: BlendSpace,
}

#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 2, parent = "Character|Node|Sprite|Shape|Bone")]
pub struct Node {
    #[schema(flatten)]
    pub node: NodeProps,
}

/// A node that skins deform meshes with. A child bone starts where its
/// parent's transform puts it; the length is what constraints (IK) reach with.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 3, parent = "Character|Node|Sprite|Shape|Bone")]
pub struct Bone {
    #[schema(flatten)]
    pub node: NodeProps,
    #[schema(key = 30, animatable)]
    pub length: f32,
}

/// How something drawn sits among the others (group).
#[derive(Debug, Clone, Copy, PartialEq, Schema)]
pub struct DrawProps {
    #[schema(key = 41, animatable)]
    pub draw_order: i32,
    #[schema(key = 42)]
    pub blend_mode: BlendMode,
}

/// A textured mesh. Every sprite has one; an undivided sprite is one quad.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 4, parent = "Character|Node|Sprite|Shape|Bone")]
pub struct Sprite {
    #[schema(flatten)]
    pub node: NodeProps,
    #[schema(key = 40, refers = "Texture", default = u32::MAX)]
    pub texture: u32,
    #[schema(flatten)]
    pub draw: DrawProps,
    #[schema(key = 43, accessor = "f32x2", default = u32::MAX)]
    pub positions: u32,
    #[schema(key = 44, accessor = "f32x2", default = u32::MAX)]
    pub uvs: u32,
    #[schema(key = 45, accessor = "u16|u32x1", default = u32::MAX)]
    pub triangles: u32,
}

/// A straight sRGB color, RGBA, 8 bits each; `#rrggbb` or `#rrggbbaa` in JSON.
/// The default is transparent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Color(pub [u8; 4]);

impl FieldValue for Color {
    const BACKING: Backing = Backing::U32;

    fn to_value(&self) -> Value {
        Value::U32(u32::from_be_bytes(self.0))
    }

    fn from_value(value: &Value) -> Result<Self, FormatError> {
        match value {
            Value::U32(rgba) => Ok(Self(rgba.to_be_bytes())),
            _ => Err(FormatError::Malformed(
                "a color property has the wrong backing type",
            )),
        }
    }

    fn from_json(json: &serde_json::Value) -> Result<Self, FormatError> {
        let color = json.as_str().and_then(|text| text.parse().ok());
        color.ok_or_else(|| {
            FormatError::Directory(format!("expected a color like \"#rrggbbaa\", found {json}"))
        })
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::Value::String(self.to_string())
    }
}

/// `#rrggbb`, or `#rrggbbaa` if translucent.
impl std::fmt::Display for Color {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [r, g, b, a] = self.0;
        write!(f, "#{r:02x}{g:02x}{b:02x}")?;
        if a < 255 {
            write!(f, "{a:02x}")?;
        }
        Ok(())
    }
}

impl std::str::FromStr for Color {
    type Err = FormatError;

    fn from_str(text: &str) -> Result<Self, FormatError> {
        let malformed = FormatError::Malformed("a color is written #rrggbb or #rrggbbaa");
        let digits = text.strip_prefix('#');
        let hex = digits.filter(|d| d.bytes().all(|b| b.is_ascii_hexdigit()));
        let rgba = match hex {
            Some(rgb) if rgb.len() == 6 => u32::from_str_radix(&format!("{rgb}ff"), 16).ok(),
            Some(rgba) if rgba.len() == 8 => u32::from_str_radix(rgba, 16).ok(),
            _ => None,
        };
        rgba.map(|rgba| Self(rgba.to_be_bytes())).ok_or(malformed)
    }
}

/// Which parts of a path that crosses or surrounds itself are inside.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, SchemaEnum)]
pub enum FillRule {
    #[default]
    #[schema(id = 0, name = "non_zero")]
    NonZero,
    #[schema(id = 1, name = "even_odd")]
    EvenOdd,
}

/// The ends of a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, SchemaEnum)]
pub enum StrokeCap {
    #[default]
    #[schema(id = 0, name = "butt")]
    Butt,
    #[schema(id = 1, name = "round")]
    Round,
    #[schema(id = 2, name = "square")]
    Square,
}

/// The corners of a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, SchemaEnum)]
pub enum StrokeJoin {
    #[default]
    #[schema(id = 0, name = "miter")]
    Miter,
    #[schema(id = 1, name = "round")]
    Round,
    #[schema(id = 2, name = "bevel")]
    Bevel,
}

/// A vector shape: a path of lines and cubic curves, filled, stroked or both.
/// What moves a sprite's vertices (skins, vertex offsets) moves the path's
/// points, control points included.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 45, parent = "Character|Node|Sprite|Shape|Bone")]
pub struct Shape {
    #[schema(flatten)]
    pub node: NodeProps,
    #[schema(flatten)]
    pub draw: DrawProps,
    /// The path's steps: 0 move, 1 line, 2 cubic, 3 close.
    #[schema(key = 450, accessor = "u8x1", default = u32::MAX)]
    pub verbs: u32,
    /// The points the steps use, in order: one for a move or a line, three for
    /// a cubic (two control points, then its end), none for a close.
    #[schema(key = 451, accessor = "f32x2", default = u32::MAX)]
    pub points: u32,
    #[schema(key = 452)]
    pub fill: Color,
    #[schema(key = 453)]
    pub fill_rule: FillRule,
    #[schema(key = 454)]
    pub stroke: Color,
    #[schema(key = 455)]
    pub stroke_width: f32,
    #[schema(key = 456)]
    pub stroke_cap: StrokeCap,
    #[schema(key = 457)]
    pub stroke_join: StrokeJoin,
}

/// Clips its parent sprite or shape to where `source` is opaque:
/// pupils inside the white of the eye. Several masks on a sprite clip to their
/// union; `invert` (the same on all of them) keeps what is outside instead.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 7, parent = "Sprite|Shape")]
pub struct ClipMask {
    #[schema(key = 70, refers = "Sprite|Shape", default = u32::MAX)]
    pub source: u32,
    #[schema(key = 71)]
    pub invert: bool,
}

/// A typed view into the shared buffer. In the directory form accessors are
/// written inline where they are used; loading turns each into an object.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 5, parent = "Character")]
pub struct Accessor {
    #[schema(key = 51)]
    pub byte_offset: u32,
    #[schema(key = 52)]
    pub count: u32,
    #[schema(key = 53)]
    pub component: ComponentType,
    #[schema(key = 54, default = 1)]
    pub dimensions: u32,
}

/// An image; its pixels are the file's texture with the same index.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 6, parent = "Character")]
pub struct Texture {
    /// The image's path in the directory form.
    #[schema(key = 60, editor)]
    pub source: String,
}

/// Deforms its parent sprite or shape by bones: each vertex or path point blends up to four
/// of the `SkinBone` children (by index, in order) by its weights. The bind
/// pose is the setup pose; inverse bind transforms are derived from it.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 8, parent = "Sprite|Shape")]
pub struct Skin {
    #[schema(key = 80, accessor = "u8x4", default = u32::MAX)]
    pub bone_indices: u32,
    #[schema(key = 81, accessor = "u8nx4", default = u32::MAX)]
    pub weights: u32,
}

/// One bone of its parent skin, in index order.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 9, parent = "Skin")]
pub struct SkinBone {
    #[schema(key = 90, refers = "Bone", default = u32::MAX)]
    pub bone: u32,
}

/// Position-based dynamics on its parent sprite's mesh.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 12, parent = "Sprite")]
pub struct SoftBody {
    /// Per vertex, 0 (free) to 1 (held exactly).
    #[schema(key = 120, accessor = "f32x1", default = u32::MAX)]
    pub pin_weights: u32,
    #[schema(key = 121, animatable, default = 1.0)]
    pub stiffness: f32,
    #[schema(key = 122, animatable, default = 0.98)]
    pub damping: f32,
    #[schema(key = 123, default = 4)]
    pub iterations: u32,
    #[schema(key = 124, animatable, default = 20.0)]
    pub anchor_stiffness: f32,
    #[schema(key = 125, animatable)]
    pub gravity_scale: f32,
    #[schema(key = 126, animatable, default = 1.0)]
    pub inertia_scale: f32,
}

/// Swings a chain of bones with springs: hair strands, tails, antennae. It
/// sits on the chain's first bone; the chain continues through each bone's
/// first child bone, `chain_length` bones in all. Each bone's tip is pulled
/// toward where the animation puts it, falls with gravity, and lags behind
/// the host's motion.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 13, parent = "Bone")]
pub struct BoneDynamics {
    #[schema(key = 130, default = 1)]
    pub chain_length: u32,
    /// How fast a tip returns to its animated place (per second).
    #[schema(key = 131, animatable, default = 8.0)]
    pub stiffness: f32,
    /// Velocity kept per 1/120 s step.
    #[schema(key = 132, animatable, default = 0.97)]
    pub damping: f32,
    #[schema(key = 133, animatable)]
    pub gravity_scale: f32,
    #[schema(key = 134, animatable, default = 1.0)]
    pub inertia_scale: f32,
    /// Largest swing away from the animated direction, radians.
    #[schema(key = 135, default = 1.0)]
    pub angle_limit: f32,
}

#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 14, parent = "Character")]
pub struct Animation {
    /// Seconds.
    #[schema(key = 140)]
    pub duration: f32,
    #[schema(key = 141, name = "loop")]
    pub loop_mode: LoopMode,
    /// Editor timeline display frame rate.
    #[schema(key = 142, editor, default = 60.0)]
    pub fps: f32,
}

#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 15, parent = "Animation")]
pub struct Track {
    #[schema(key = 150, refers = "Node|Sprite|Shape|Bone", default = u32::MAX)]
    pub target: u32,
    /// The animated property's key.
    #[schema(key = 151, property = "target")]
    pub property: u32,
}

/// What every key frame has (group).
#[derive(Debug, Clone, Copy, PartialEq, Schema)]
pub struct KeyFrame {
    /// Seconds since the animation started.
    #[schema(key = 160)]
    pub time: f32,
}

/// A number at a time. Between two keys, `bezier` follows the cubic curve
/// from this key over its out handle and the next key's in handle; both are
/// offsets from their key in seconds and in the property's unit.
#[derive(Debug, Clone, Copy, PartialEq, Schema)]
#[schema(type_key = 17, parent = "Track")]
pub struct KeyFloat {
    #[schema(flatten)]
    pub key: KeyFrame,
    #[schema(key = 170)]
    pub value: f32,
    /// How to reach the next key.
    #[schema(key = 171)]
    pub interpolation: Interpolation,
    #[schema(key = 172)]
    pub in_time: f32,
    #[schema(key = 173)]
    pub in_value: f32,
    #[schema(key = 174)]
    pub out_time: f32,
    #[schema(key = 175)]
    pub out_value: f32,
    #[schema(key = 176, editor)]
    pub handles: HandleMode,
}

/// Offsets of every vertex of the target sprite, or point of the target shape
/// (in its own space), added before skinning; a track of these morphs it (blend
/// shapes). Its track animates the target's `vertex_offsets` (`keys::prop::VERTEX_OFFSETS`).
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 21, parent = "Track")]
pub struct KeyDeform {
    #[schema(flatten)]
    pub key: KeyFrame,
    #[schema(key = 210, accessor = "f32x2", default = u32::MAX)]
    pub offsets: u32,
    /// How to reach the next key.
    #[schema(key = 211)]
    pub interpolation: Interpolation,
    /// With `bezier`, the progress from these offsets (0) to the next key's
    /// (1) over the time between them (0 to 1): the CSS cubic-bezier control
    /// points. An array has no single value a handle could be measured in.
    #[schema(key = 212, default = 0.42)]
    pub ease_x1: f32,
    #[schema(key = 213)]
    pub ease_y1: f32,
    #[schema(key = 214, default = 0.58)]
    pub ease_x2: f32,
    #[schema(key = 215, default = 1.0)]
    pub ease_y2: f32,
}

#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 26, parent = "Character")]
pub struct StateMachine {}

#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 27, parent = "StateMachine")]
pub struct Layer {
    #[schema(key = 270)]
    pub blend: LayerBlend,
    #[schema(key = 271, default = 1.0)]
    pub weight: f32,
    #[schema(key = 272, refers = "AnimationState|Blend1D|Blend2D|DirectBlend", default = u32::MAX)]
    pub entry: u32,
}

#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 28, parent = "Layer")]
pub struct AnimationState {
    #[schema(key = 280, refers = "Animation", default = u32::MAX)]
    pub animation: u32,
    #[schema(key = 281, default = 1.0)]
    pub speed: f32,
}

/// A named event, reported to the host when a key or a listener fires it.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 43, parent = "Character")]
pub struct Event {
    #[schema(key = 430)]
    pub payload: String,
}

/// An animation's event timeline; its children are `KeyEvent`s.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 44, parent = "Animation")]
pub struct EventTrack {}

/// Fires its event when the animation's time passes it.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 22, parent = "EventTrack")]
pub struct KeyEvent {
    #[schema(flatten)]
    pub key: KeyFrame,
    #[schema(key = 220, refers = "Event", default = u32::MAX)]
    pub event: u32,
}

/// A number the host (or a listener) sets; part of the host contract.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 23, parent = "Character")]
pub struct InputNumber {
    #[schema(key = 230)]
    pub default: f32,
    #[schema(key = 231, default = f32::MIN)]
    pub min: f32,
    #[schema(key = 232, default = f32::MAX)]
    pub max: f32,
}

#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 24, parent = "Character")]
pub struct InputBool {
    #[schema(key = 240)]
    pub default: bool,
}

/// Fired by the host; seen by one advance, then cleared.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 25, parent = "Character")]
pub struct InputTrigger {}

/// Mixes its points' animations by one number input.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 29, parent = "Layer")]
pub struct Blend1D {
    #[schema(key = 290, refers = "InputNumber", default = u32::MAX)]
    pub input: u32,
}

#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 30, parent = "Blend1D")]
pub struct BlendPoint1D {
    #[schema(key = 300, refers = "Animation", default = u32::MAX)]
    pub animation: u32,
    #[schema(key = 301)]
    pub value: f32,
}

/// Mixes its points' animations by two number inputs (gaze, for example).
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 31, parent = "Layer")]
pub struct Blend2D {
    #[schema(key = 310, refers = "InputNumber", default = u32::MAX)]
    pub input_x: u32,
    #[schema(key = 311, refers = "InputNumber", default = u32::MAX)]
    pub input_y: u32,
}

#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 32, parent = "Blend2D")]
pub struct BlendPoint2D {
    #[schema(key = 320, refers = "Animation", default = u32::MAX)]
    pub animation: u32,
    #[schema(key = 321)]
    pub x: f32,
    #[schema(key = 322)]
    pub y: f32,
}

/// Plays each entry's animation weighted by its own input.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 33, parent = "Layer")]
pub struct DirectBlend {}

#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 34, parent = "DirectBlend")]
pub struct DirectEntry {
    #[schema(key = 340, refers = "Animation", default = u32::MAX)]
    pub animation: u32,
    #[schema(key = 341, refers = "InputNumber", default = u32::MAX)]
    pub weight_input: u32,
}

/// Moves its layer to another state. A child of a state leaves that state; a
/// child of a layer leaves any state.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(
    type_key = 35,
    parent = "Layer|AnimationState|Blend1D|Blend2D|DirectBlend"
)]
pub struct Transition {
    #[schema(key = 350, refers = "AnimationState|Blend1D|Blend2D|DirectBlend", default = u32::MAX)]
    pub to: u32,
    /// Seconds of crossfade.
    #[schema(key = 351)]
    pub duration: f32,
    /// Fraction of the state (its time over its duration) that must have
    /// passed; negative for none.
    #[schema(key = 352, default = -1.0)]
    pub exit_time: f32,
    /// Once its conditions hold, wait a random time in this range (seconds).
    #[schema(key = 353)]
    pub delay_min: f32,
    #[schema(key = 354)]
    pub delay_max: f32,
}

/// One requirement of its parent transition; all must hold.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 36, parent = "Transition")]
pub struct Condition {
    #[schema(key = 360, refers = "InputNumber|InputBool|InputTrigger", default = u32::MAX)]
    pub input: u32,
    #[schema(key = 361)]
    pub op: ConditionOp,
    /// Compared with a number input; 0 or 1 for a bool input.
    #[schema(key = 362)]
    pub value: f32,
}

/// Where the pointer counts as on a part of the character. It moves with its
/// parent node.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 37, parent = "Node|Bone|Sprite|Shape")]
pub struct HitArea {
    #[schema(key = 370)]
    pub shape: HitShape,
    /// The polygon's points, for `polygon`.
    #[schema(key = 371, accessor = "f32x2", optional, default = u32::MAX)]
    pub polygon: u32,
    /// The sprite whose mesh is the area, for `mesh`.
    #[schema(key = 372, refers = "Sprite|Shape", optional, default = u32::MAX)]
    pub mesh: u32,
}

/// Runs its children (the actions) when the pointer does `event` on its hit area.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 38, parent = "HitArea")]
pub struct Listener {
    #[schema(key = 380)]
    pub event: PointerEvent,
}

#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 39, parent = "Listener")]
pub struct SetInput {
    #[schema(key = 390, refers = "InputNumber|InputBool", default = u32::MAX)]
    pub input: u32,
    /// The number, or 0 / 1 for a bool.
    #[schema(key = 391)]
    pub value: f32,
}

#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 40, parent = "Listener")]
pub struct FireTrigger {
    #[schema(key = 400, refers = "InputTrigger", default = u32::MAX)]
    pub input: u32,
}

#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 41, parent = "Listener")]
pub struct EmitEvent {
    #[schema(key = 410, refers = "Event", default = u32::MAX)]
    pub event: u32,
}

/// Turns the pointer's position relative to `origin` into two number inputs
/// (each clamped to -1..1 of its range), smoothed: gaze following the mouse.
#[derive(Debug, Clone, PartialEq, Schema)]
#[schema(type_key = 42, parent = "Character")]
pub struct PointerFollow {
    #[schema(key = 420, refers = "Node|Bone|Sprite|Shape", default = u32::MAX)]
    pub origin: u32,
    #[schema(key = 421, refers = "InputNumber", default = u32::MAX)]
    pub input_x: u32,
    #[schema(key = 422, refers = "InputNumber", default = u32::MAX)]
    pub input_y: u32,
    /// Distance (character pixels) from the origin for full deflection.
    #[schema(key = 423, default = 100.0)]
    pub range_x: f32,
    #[schema(key = 424, default = 100.0)]
    pub range_y: f32,
    /// Seconds to cover about two thirds of the way to the target.
    #[schema(key = 425, default = 0.1)]
    pub smoothing: f32,
    #[schema(key = 426)]
    pub active: FollowWhen,
}

macro_rules! kinds {
    ($($ty:ident),* $(,)?) => {
        /// What an object is.
        #[derive(Debug, Clone, PartialEq)]
        pub enum Kind {
            $($ty($ty),)*
            /// A type this version does not know. Kept so indices stay valid;
            /// it and its subtree are ignored.
            Unknown(u32),
        }

        impl Kind {
            pub fn type_key(&self) -> u32 {
                match self {
                    $(Self::$ty(_) => <$ty as Schema>::TYPE_KEY.expect("object types have keys"),)*
                    Self::Unknown(key) => *key,
                }
            }

            pub fn type_name(&self) -> &'static str {
                match self {
                    $(Self::$ty(_) => <$ty as Schema>::TYPE_NAME,)*
                    Self::Unknown(_) => "Unknown",
                }
            }

            /// The default object of a type key, or `Unknown`.
            pub fn from_type_key(key: u32) -> Self {
                $(if <$ty as Schema>::TYPE_KEY == Some(key) {
                    return Self::$ty(<$ty>::default());
                })*
                Self::Unknown(key)
            }

            pub fn from_type_name(name: &str) -> Option<Self> {
                $(if <$ty as Schema>::TYPE_NAME == name {
                    return Some(Self::$ty(<$ty>::default()));
                })*
                None
            }

            /// The types this object may be a child of; empty for any.
            pub fn parents(&self) -> &'static [&'static str] {
                match self {
                    $(Self::$ty(_) => <$ty as Schema>::PARENTS,)*
                    Self::Unknown(_) => &[],
                }
            }

            pub fn get(&self, key: u32) -> Option<Value> {
                match self {
                    $(Self::$ty(o) => o.get(key),)*
                    Self::Unknown(_) => None,
                }
            }

            pub fn get_json(&self, key: u32) -> Option<serde_json::Value> {
                match self {
                    $(Self::$ty(o) => o.get_json(key),)*
                    Self::Unknown(_) => None,
                }
            }

            pub fn set(&mut self, key: u32, value: &Value) -> Result<bool, FormatError> {
                match self {
                    $(Self::$ty(o) => o.set(key, value),)*
                    Self::Unknown(_) => Ok(false),
                }
            }

            pub fn set_json(
                &mut self,
                name: &str,
                json: &serde_json::Value,
                context: &mut dyn JsonContext,
            ) -> Result<bool, FormatError> {
                match self {
                    $(Self::$ty(o) => o.set_json(name, json, context),)*
                    Self::Unknown(_) => Ok(false),
                }
            }

            /// Every object type: key, name and fields.
            pub fn all_types() -> Vec<(u32, &'static str, Vec<FieldDef>)> {
                vec![$({
                    let mut fields = Vec::new();
                    <$ty as Schema>::fields(&mut fields);
                    (<$ty as Schema>::TYPE_KEY.expect("object types have keys"), <$ty as Schema>::TYPE_NAME, fields)
                },)*]
            }
        }
    };
}

kinds!(
    Character,
    Node,
    Bone,
    Sprite,
    Shape,
    ClipMask,
    Skin,
    SkinBone,
    Accessor,
    Texture,
    SoftBody,
    BoneDynamics,
    Animation,
    Track,
    KeyFloat,
    KeyDeform,
    StateMachine,
    Layer,
    AnimationState,
    Event,
    EventTrack,
    KeyEvent,
    InputNumber,
    InputBool,
    InputTrigger,
    Blend1D,
    BlendPoint1D,
    Blend2D,
    BlendPoint2D,
    DirectBlend,
    DirectEntry,
    Transition,
    Condition,
    HitArea,
    Listener,
    SetInput,
    FireTrigger,
    EmitEvent,
    PointerFollow,
);

impl Kind {
    /// Whether an object of this type must have an ID in the directory form,
    /// even when nothing refers to it: the timeline selects and edits tracks
    /// and keys by ID.
    pub fn needs_id(&self) -> bool {
        matches!(
            self,
            Self::Track(_)
                | Self::EventTrack(_)
                | Self::KeyFloat(_)
                | Self::KeyDeform(_)
                | Self::KeyEvent(_)
        )
    }

    /// This object's fields, from the schema registry.
    pub fn fields(&self) -> &'static [FieldDef] {
        crate::schema::fields_of(self.type_key())
    }

    /// Its place among what is drawn, if it is drawn.
    pub fn draw(&self) -> Option<&DrawProps> {
        match self {
            Self::Sprite(s) => Some(&s.draw),
            Self::Shape(s) => Some(&s.draw),
            _ => None,
        }
    }

    /// The accessor of the points that skins and vertex offsets move.
    pub fn moved_points(&self) -> Option<u32> {
        match self {
            Self::Sprite(s) => Some(s.positions),
            Self::Shape(s) => Some(s.points),
            _ => None,
        }
    }

    /// The node transform of a node-like object.
    pub fn node(&self) -> Option<&NodeProps> {
        match self {
            Self::Node(n) => Some(&n.node),
            Self::Bone(b) => Some(&b.node),
            Self::Sprite(s) => Some(&s.node),
            Self::Shape(s) => Some(&s.node),
            _ => None,
        }
    }
}
