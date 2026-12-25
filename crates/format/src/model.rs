//! The in-memory character definition shared by the exporter and the runtime.
//!
//! A [`Document`] is the runtime form of a character: a flat list of objects
//! in depth-first order (a parent always precedes its children), references as
//! indices into that list, every bulk array in one byte buffer described by
//! accessors, and textures already decoded. The directory loader builds it from
//! JSON (resolving string IDs to indices); the `.phane` reader rebuilds it from a
//! file. [`Document::validate`] checks every reference and range, so code that
//! holds a validated document can index without further checks.

use std::sync::Arc;

use glam::Vec2;
use laminis_render::{Image, Path, Verb};

use crate::FormatError;
use crate::schema::{REGISTRY, Role, Value};
use crate::types::*;

/// A path's steps by their number in `Shape::verbs`.
pub(crate) const VERBS: [(Verb, u8); 4] = [
    (Verb::Move, 0),
    (Verb::Line, 1),
    (Verb::Cubic, 2),
    (Verb::Close, 3),
];

/// Index of an object in [`Document::objects`].
pub type ObjectIndex = u32;

/// A character definition, ready for the runtime.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Document {
    pub meta: Meta,
    pub objects: Vec<Object>,
    /// Every accessor's bytes, each accessor starting on a 16-byte boundary.
    pub buffer: Vec<u8>,
    /// One image per `Texture` object, in the order those objects appear,
    /// prepared for the character's blend space.
    pub textures: Vec<Arc<Image>>,
}

/// Who made the character and under what terms.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Meta {
    pub name: String,
    pub author: String,
    pub license: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Object {
    pub name: String,
    pub parent: Option<ObjectIndex>,
    pub kind: Kind,
}

impl Document {
    /// The space the character's colors are mixed in.
    pub fn blend_space(&self) -> BlendSpace {
        match self.objects.first().map(|o| &o.kind) {
            Some(Kind::Character(character)) => character.blend_space,
            _ => BlendSpace::default(),
        }
    }

    pub fn object(&self, index: ObjectIndex) -> &Object {
        &self.objects[index as usize]
    }

    fn accessor(&self, index: ObjectIndex) -> &Accessor {
        match &self.object(index).kind {
            Kind::Accessor(a) => a,
            _ => panic!("object {index} is not an accessor; validate the document first"),
        }
    }

    /// The bytes an accessor describes.
    pub fn accessor_bytes(&self, accessor: ObjectIndex) -> &[u8] {
        let a = self.accessor(accessor);
        let start = a.byte_offset as usize;
        let len = a.count as usize * a.component.size() * a.dimensions as usize;
        &self.buffer[start..start + len]
    }

    /// An `f32 x2` accessor as points.
    pub fn read_vec2(&self, accessor: ObjectIndex) -> Vec<Vec2> {
        self.accessor_bytes(accessor)
            .as_chunks::<8>()
            .0
            .iter()
            .map(|b| {
                Vec2::new(
                    f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                    f32::from_le_bytes([b[4], b[5], b[6], b[7]]),
                )
            })
            .collect()
    }

    /// An `f32 x1` accessor.
    pub fn read_f32(&self, accessor: ObjectIndex) -> Vec<f32> {
        self.accessor_bytes(accessor)
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect()
    }

    /// A `u16` or `u32` index accessor, widened to `u32`.
    pub fn read_indices(&self, accessor: ObjectIndex) -> Vec<u32> {
        let bytes = self.accessor_bytes(accessor);
        match self.accessor(accessor).component {
            ComponentType::U16 => bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u32::from(u16::from_le_bytes(*b)))
                .collect(),
            _ => bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| u32::from_le_bytes(*b))
                .collect(),
        }
    }

    /// The document as `.phane` carries it: every editor-only property reset to
    /// its default. Reading an exported file gives exactly this.
    pub fn without_editor_data(&self) -> Document {
        let mut document = self.clone();
        for object in &mut document.objects {
            let defaults = Kind::from_type_key(object.kind.type_key());
            for field in object.kind.fields().iter().filter(|f| f.editor) {
                if let Some(default) = defaults.get(field.key) {
                    object
                        .kind
                        .set(field.key, &default)
                        .expect("a type's own default fits it");
                }
            }
        }
        document
    }

    /// A shape's path in its own space; `None` if its steps and points do not fit.
    pub fn path(&self, shape: &Shape) -> Option<Path> {
        let verbs = self.accessor_bytes(shape.verbs).iter().map(|&id| {
            let known = VERBS.iter().find(|(_, of)| *of == id);
            known.map(|(verb, _)| *verb)
        });
        Path::from_parts(verbs.collect::<Option<_>>()?, self.read_vec2(shape.points))
    }

    /// The index of the `Texture` object's image in [`Document::textures`].
    pub fn texture_slot(&self, texture: ObjectIndex) -> usize {
        self.objects[..texture as usize]
            .iter()
            .filter(|o| matches!(o.kind, Kind::Texture(_)))
            .count()
    }

    /// Checks structure, every reference and every range, so the runtime can
    /// trust the document. Reference and accessor rules come from the schema;
    /// the rest are the few rules that relate values to each other.
    pub fn validate(&self) -> Result<(), FormatError> {
        let invalid = |object: usize, reason: String| FormatError::Invalid { object, reason };

        if !matches!(
            self.objects.first().map(|o| &o.kind),
            Some(Kind::Character(_))
        ) {
            return Err(invalid(0, "the first object must be the Character".into()));
        }
        let textures = self
            .objects
            .iter()
            .filter(|o| matches!(o.kind, Kind::Texture(_)))
            .count();
        if textures != self.textures.len() {
            return Err(invalid(
                0,
                "Texture objects and texture images differ in number".into(),
            ));
        }
        if self.textures.iter().any(|t| t.space() != self.blend_space()) {
            return Err(invalid(
                0,
                "a texture is prepared for another blend space".into(),
            ));
        }

        // Structure and accessor ranges first: the checks below read accessor bytes.
        for (index, object) in self.objects.iter().enumerate() {
            if index > 0 && matches!(object.kind, Kind::Character(_)) {
                return Err(invalid(index, "a file holds exactly one Character".into()));
            }
            match object.parent {
                None if index > 0 => {
                    return Err(invalid(index, "only the Character has no parent".into()));
                }
                Some(parent) if parent as usize >= index => {
                    return Err(invalid(
                        index,
                        "a parent must come before its children".into(),
                    ));
                }
                Some(parent) => {
                    let allowed = object.kind.parents();
                    let parent_type = self.objects[parent as usize].kind.type_name();
                    if !allowed.is_empty()
                        && !allowed.contains(&parent_type)
                        && !matches!(object.kind, Kind::Unknown(_))
                    {
                        return Err(invalid(
                            index,
                            format!(
                                "a {} cannot be a child of a {parent_type}",
                                object.kind.type_name()
                            ),
                        ));
                    }
                }
                None => {}
            }
            if let Kind::Accessor(a) = &object.kind {
                if !(1..=4).contains(&a.dimensions) {
                    return Err(invalid(index, "accessor dimensions must be 1 to 4".into()));
                }
                let len = u64::from(a.count) * a.component.size() as u64 * u64::from(a.dimensions);
                if u64::from(a.byte_offset) + len > self.buffer.len() as u64 {
                    return Err(invalid(index, "accessor reaches past the buffer".into()));
                }
            }
        }

        // References and accessor types, from the schema.
        for (index, object) in self.objects.iter().enumerate() {
            for field in object.kind.fields() {
                let target = || match object.kind.get(field.key) {
                    Some(Value::VarUint(v)) => {
                        usize::try_from(v).ok().and_then(|i| self.objects.get(i))
                    }
                    _ => None,
                };
                let none = matches!(object.kind.get(field.key), Some(Value::VarUint(v)) if v == u64::from(u32::MAX));
                match field.role {
                    Role::Reference { optional: true, .. }
                    | Role::Accessor { optional: true, .. }
                        if none => {}
                    Role::Reference { types, .. } => match target() {
                        Some(t) if types.contains(&t.kind.type_name()) => {}
                        _ => {
                            return Err(invalid(
                                index,
                                format!("`{}` must refer to a {}", field.name, types.join(" or ")),
                            ));
                        }
                    },
                    Role::Accessor {
                        components,
                        dimensions,
                        ..
                    } => match target().map(|t| &t.kind) {
                        Some(Kind::Accessor(a))
                            if components.contains(&a.component)
                                && a.dimensions == u32::from(dimensions) => {}
                        _ => {
                            return Err(invalid(
                                index,
                                format!(
                                    "`{}` must be an accessor of {components:?} x{dimensions}",
                                    field.name
                                ),
                            ));
                        }
                    },
                    Role::Property { .. } | Role::Plain => {}
                }
            }
        }

        // Rules relating values to each other.
        let skins = |parent: usize| {
            self.objects
                .iter()
                .filter(|o| {
                    o.parent == Some(parent as ObjectIndex) && matches!(o.kind, Kind::Skin(_))
                })
                .count()
        };
        for (index, object) in self.objects.iter().enumerate() {
            match &object.kind {
                Kind::Shape(s) => {
                    if self.path(s).is_none() {
                        return Err(invalid(
                            index,
                            "a path begins with a move and uses exactly its points".into(),
                        ));
                    }
                    if !(s.stroke_width >= 0.0 && s.stroke_width.is_finite()) {
                        return Err(invalid(index, "a stroke width is 0 or more".into()));
                    }
                    if skins(index) > 1 {
                        return Err(invalid(index, "a shape has at most one Skin".into()));
                    }
                }
                Kind::Sprite(s) => {
                    let children = |f: fn(&Kind) -> bool| {
                        self.objects
                            .iter()
                            .filter(|o| o.parent == Some(index as ObjectIndex) && f(&o.kind))
                            .count()
                    };
                    if skins(index) > 1
                        || children(|k| matches!(k, Kind::SoftBody(_))) > 1
                    {
                        return Err(invalid(
                            index,
                            "a sprite has at most one Skin and one SoftBody".into(),
                        ));
                    }
                    let vertices = self.accessor(s.positions).count;
                    if self.accessor(s.uvs).count != vertices {
                        return Err(invalid(index, "positions and uvs differ in count".into()));
                    }
                    if !self.accessor(s.triangles).count.is_multiple_of(3) {
                        return Err(invalid(
                            index,
                            "triangle indices must come in threes".into(),
                        ));
                    }
                    if self
                        .read_indices(s.triangles)
                        .iter()
                        .any(|&i| i >= vertices)
                    {
                        return Err(invalid(index, "a triangle index is out of range".into()));
                    }
                }
                Kind::SoftBody(b) => {
                    let parent = object.parent.expect("checked above");
                    let Kind::Sprite(s) = &self.objects[parent as usize].kind else {
                        unreachable!("parent types are checked above");
                    };
                    if self.accessor(b.pin_weights).count != self.accessor(s.positions).count {
                        return Err(invalid(
                            index,
                            "pin_weights must have one weight per vertex".into(),
                        ));
                    }
                }
                Kind::Track(t) => {
                    let target = &self.objects[t.target as usize].kind;
                    let animatable = if t.property == crate::keys::prop::VERTEX_OFFSETS {
                        target.moved_points().is_some()
                    } else {
                        target
                            .fields()
                            .iter()
                            .any(|f| f.key == t.property && f.animatable)
                    };
                    if !animatable {
                        return Err(invalid(
                            index,
                            format!(
                                "a {} has no animatable property {}",
                                target.type_name(),
                                t.property
                            ),
                        ));
                    }
                }
                Kind::KeyFloat(_) => {
                    let parent = object.parent.expect("checked above");
                    let Kind::Track(t) = &self.objects[parent as usize].kind else {
                        unreachable!("parent types are checked above");
                    };
                    if REGISTRY.backing.get(&t.property) != Some(&crate::keys::Backing::F32) {
                        return Err(invalid(
                            index,
                            "a KeyFloat must animate a float property".into(),
                        ));
                    }
                }
                Kind::KeyDeform(k) => {
                    let parent = object.parent.expect("checked above");
                    let Kind::Track(t) = &self.objects[parent as usize].kind else {
                        unreachable!("parent types are checked above");
                    };
                    let Some(points) = self.objects[t.target as usize].kind.moved_points() else {
                        return Err(invalid(
                            index,
                            "a KeyDeform must animate vertex_offsets".into(),
                        ));
                    };
                    if t.property != crate::keys::prop::VERTEX_OFFSETS {
                        return Err(invalid(
                            index,
                            "a KeyDeform must animate vertex_offsets".into(),
                        ));
                    }
                    if self.accessor(k.offsets).count != self.accessor(points).count {
                        return Err(invalid(
                            index,
                            "a KeyDeform needs one offset per vertex or path point".into(),
                        ));
                    }
                }
                Kind::Skin(skin) => {
                    let parent = object.parent.expect("checked above");
                    let Some(points) = self.objects[parent as usize].kind.moved_points() else {
                        unreachable!("parent types are checked above");
                    };
                    let vertices = self.accessor(points).count;
                    if self.accessor(skin.bone_indices).count != vertices
                        || self.accessor(skin.weights).count != vertices
                    {
                        return Err(invalid(
                            index,
                            "a skin needs bone indices and weights for every vertex or path point".into(),
                        ));
                    }
                    let bones = self
                        .objects
                        .iter()
                        .filter(|o| {
                            o.parent == Some(index as ObjectIndex)
                                && matches!(o.kind, Kind::SkinBone(_))
                        })
                        .count();
                    if self
                        .accessor_bytes(skin.bone_indices)
                        .iter()
                        .any(|&i| usize::from(i) >= bones.max(1))
                    {
                        return Err(invalid(index, "a skin's bone index is out of range".into()));
                    }
                }
                Kind::BoneDynamics(d) => {
                    if d.chain_length == 0 {
                        return Err(invalid(index, "a bone chain needs at least one bone".into()));
                    }
                }
                Kind::ClipMask(mask) => {
                    let parent = object.parent.expect("checked above");
                    if mask.source == parent {
                        return Err(invalid(index, "nothing can clip itself".into()));
                    }
                    let differs = self.objects.iter().any(|o| {
                        o.parent == Some(parent)
                            && matches!(&o.kind, Kind::ClipMask(other) if other.invert != mask.invert)
                    });
                    if differs {
                        return Err(invalid(
                            index,
                            "clip masks on one object must agree on `invert`".into(),
                        ));
                    }
                }
                Kind::HitArea(area) => {
                    let ok = match area.shape {
                        HitShape::Polygon => matches!(
                            self.objects.get(area.polygon as usize).map(|o| &o.kind),
                            Some(Kind::Accessor(a)) if a.component == ComponentType::F32 && a.dimensions == 2 && a.count >= 3
                        ),
                        HitShape::Mesh => matches!(
                            self.objects.get(area.mesh as usize).map(|o| &o.kind),
                            Some(Kind::Sprite(_) | Kind::Shape(_))
                        ),
                    };
                    if !ok {
                        return Err(invalid(
                            index,
                            "a polygon hit area needs 3 or more points; a mesh one, a sprite or shape"
                                .into(),
                        ));
                    }
                }
                Kind::Condition(c) => {
                    let input = &self.objects[c.input as usize].kind;
                    let ok = match input {
                        Kind::InputTrigger(_) => c.op == ConditionOp::Triggered,
                        Kind::InputBool(_) => matches!(c.op, ConditionOp::Eq | ConditionOp::Ne),
                        _ => c.op != ConditionOp::Triggered,
                    };
                    if !ok {
                        return Err(invalid(
                            index,
                            format!("`{:?}` cannot test a {}", c.op, input.type_name()),
                        ));
                    }
                }
                Kind::Layer(layer) => {
                    if self.objects[layer.entry as usize].parent != Some(index as ObjectIndex) {
                        return Err(invalid(
                            index,
                            "a layer's entry must be one of its own states".into(),
                        ));
                    }
                }
                Kind::Transition(t) => {
                    let parent = object.parent.expect("checked above");
                    let layer = match self.objects[parent as usize].kind {
                        Kind::Layer(_) => parent,
                        _ => self.objects[parent as usize]
                            .parent
                            .expect("a state sits in a layer"),
                    };
                    if self.objects[t.to as usize].parent != Some(layer) {
                        return Err(invalid(
                            index,
                            "a transition must lead to a state of its own layer".into(),
                        ));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}
