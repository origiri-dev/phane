//! The schema machinery: what `#[derive(Schema)]` implements and what the
//! generic readers, writers and validators use.
//!
//! Every object type is a Rust struct deriving [`Schema`]; its fields carry
//! their property keys and roles. Nothing else lists properties: the `.phane`
//! reader and writer, the directory loader and reference validation all walk
//! [`FieldDef`]s, so a new type or property is added in one place.

use std::collections::HashMap;
use std::sync::LazyLock;

use crate::keys::Backing;
use crate::{ComponentType, FormatError, Kind};

/// A property value as stored on the wire.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    VarUint(u64),
    String(String),
    F32(f32),
    U32(u32),
}

/// What a property's value means beyond its type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Plain,
    /// An object index referring to one of these types; `u32::MAX` is none
    /// when `optional`.
    Reference {
        types: &'static [&'static str],
        optional: bool,
    },
    /// An object index of an `Accessor` with one of these components and
    /// dimensions; `u32::MAX` is none when `optional`.
    Accessor {
        components: &'static [ComponentType],
        dimensions: u8,
        optional: bool,
    },
    /// The key of an animatable property of the object the reference field
    /// `target` (a key of the same type) points to.
    Property { target: u32 },
}

/// One property of a type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldDef {
    pub key: u32,
    /// Its name in the directory form's JSON.
    pub name: &'static str,
    pub backing: Backing,
    /// Kept in the directory, never exported to `.phane`.
    pub editor: bool,
    pub animatable: bool,
    pub role: Role,
}

/// A property value type.
pub trait FieldValue: Sized {
    const BACKING: Backing;
    fn to_value(&self) -> Value;
    fn from_value(value: &Value) -> Result<Self, FormatError>;
    fn from_json(json: &serde_json::Value) -> Result<Self, FormatError>;
    fn to_json(&self) -> serde_json::Value;
}

/// An object type (or a group of properties embedded in types).
pub trait Schema: Default {
    /// `None` for a group.
    const TYPE_KEY: Option<u32>;
    const TYPE_NAME: &'static str;
    /// The types an object of this type may be a child of; empty for any.
    const PARENTS: &'static [&'static str];

    fn fields(out: &mut Vec<FieldDef>);
    fn get(&self, key: u32) -> Option<Value>;
    /// Returns a property's directory-JSON representation.
    fn get_json(&self, key: u32) -> Option<serde_json::Value>;
    /// Sets a property; `Ok(false)` when the type has no such key.
    fn set(&mut self, key: u32, value: &Value) -> Result<bool, FormatError>;
    /// Sets a property from directory JSON; `Ok(false)` when the type has no such name.
    fn set_json(
        &mut self,
        name: &str,
        json: &serde_json::Value,
        context: &mut dyn JsonContext,
    ) -> Result<bool, FormatError>;

    fn get_f32(&self, key: u32) -> Option<f32> {
        match self.get(key)? {
            Value::F32(v) => Some(v),
            _ => None,
        }
    }

    fn set_f32(&mut self, key: u32, value: f32) {
        let _ = self.set(key, &Value::F32(value));
    }
}

/// What the directory loader provides while a field is decoded from JSON.
pub trait JsonContext {
    /// Records a reference by ID for property `key` of the object being
    /// built; returns a placeholder resolved once every object exists.
    fn reference(&mut self, key: u32, json: &serde_json::Value) -> Result<u32, FormatError>;
    /// Adds an accessor from its inline JSON description; returns its index.
    fn accessor(
        &mut self,
        json: &serde_json::Value,
        components: &[ComponentType],
        dimensions: u8,
    ) -> Result<u32, FormatError>;
    /// Records the animatable property named by `json` for property `key`, to
    /// be looked up on the type of the object that field `target` refers to
    /// once references are resolved; returns a placeholder.
    fn property(&mut self, key: u32, target: u32, json: &serde_json::Value) -> Result<u32, FormatError>;
}

fn wrong() -> FormatError {
    FormatError::Malformed("a property has the wrong backing type")
}

fn json_error(expected: &str, json: &serde_json::Value) -> FormatError {
    FormatError::Directory(format!("expected {expected}, found {json}"))
}

impl FieldValue for f32 {
    const BACKING: Backing = Backing::F32;
    fn to_value(&self) -> Value {
        Value::F32(*self)
    }
    fn from_value(value: &Value) -> Result<Self, FormatError> {
        match value {
            Value::F32(v) => Ok(*v),
            _ => Err(wrong()),
        }
    }
    fn from_json(json: &serde_json::Value) -> Result<Self, FormatError> {
        json.as_f64()
            .map(|v| v as f32)
            .ok_or_else(|| json_error("a number", json))
    }
    fn to_json(&self) -> serde_json::Value {
        // Format at f32 precision (shortest round-trip decimal), avoiding f64 widening artifacts.
        let v = if *self == 0.0 { 0.0 } else { *self };
        if !v.is_finite() {
            return serde_json::Value::Number(serde_json::Number::from(0));
        }
        let text = serde_json::to_string(&v).expect("finite f32 formats as JSON number");
        serde_json::Value::Number(
            text.parse::<serde_json::Number>()
                .expect("formatted f32 parses back as JSON number"),
        )
    }
}

impl FieldValue for u32 {
    const BACKING: Backing = Backing::VarUint;
    fn to_value(&self) -> Value {
        Value::VarUint(u64::from(*self))
    }
    fn from_value(value: &Value) -> Result<Self, FormatError> {
        match value {
            Value::VarUint(v) => {
                u32::try_from(*v).map_err(|_| FormatError::Malformed("value exceeds 32 bits"))
            }
            _ => Err(wrong()),
        }
    }
    fn from_json(json: &serde_json::Value) -> Result<Self, FormatError> {
        json.as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| json_error("an unsigned integer", json))
    }
    fn to_json(&self) -> serde_json::Value {
        serde_json::Value::Number(serde_json::Number::from(*self))
    }
}

impl FieldValue for i32 {
    const BACKING: Backing = Backing::VarUint;
    fn to_value(&self) -> Value {
        let v = i64::from(*self);
        Value::VarUint(((v << 1) ^ (v >> 63)) as u64)
    }
    fn from_value(value: &Value) -> Result<Self, FormatError> {
        match value {
            Value::VarUint(v) => i32::try_from(((v >> 1) as i64) ^ -((v & 1) as i64))
                .map_err(|_| FormatError::Malformed("value exceeds 32 bits")),
            _ => Err(wrong()),
        }
    }
    fn from_json(json: &serde_json::Value) -> Result<Self, FormatError> {
        json.as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| json_error("an integer", json))
    }
    fn to_json(&self) -> serde_json::Value {
        serde_json::Value::Number(serde_json::Number::from(*self))
    }
}

impl FieldValue for bool {
    const BACKING: Backing = Backing::VarUint;
    fn to_value(&self) -> Value {
        Value::VarUint(u64::from(*self))
    }
    fn from_value(value: &Value) -> Result<Self, FormatError> {
        match value {
            Value::VarUint(v) => Ok(*v != 0),
            _ => Err(wrong()),
        }
    }
    fn from_json(json: &serde_json::Value) -> Result<Self, FormatError> {
        json.as_bool()
            .ok_or_else(|| json_error("true or false", json))
    }
    fn to_json(&self) -> serde_json::Value {
        serde_json::Value::Bool(*self)
    }
}

impl FieldValue for String {
    const BACKING: Backing = Backing::String;
    fn to_value(&self) -> Value {
        Value::String(self.clone())
    }
    fn from_value(value: &Value) -> Result<Self, FormatError> {
        match value {
            Value::String(s) => Ok(s.clone()),
            _ => Err(wrong()),
        }
    }
    fn from_json(json: &serde_json::Value) -> Result<Self, FormatError> {
        json.as_str()
            .map(str::to_string)
            .ok_or_else(|| json_error("a string", json))
    }
    fn to_json(&self) -> serde_json::Value {
        serde_json::Value::String(self.clone())
    }
}

/// Every property of every type, and the backing type of each key.
pub struct Registry {
    /// Per type key: its name and fields.
    pub types: HashMap<u32, (&'static str, Vec<FieldDef>)>,
    pub backing: HashMap<u32, Backing>,
}

pub static REGISTRY: LazyLock<Registry> = LazyLock::new(|| {
    let mut registry = Registry {
        types: HashMap::new(),
        backing: HashMap::new(),
    };
    for (type_key, name, fields) in Kind::all_types() {
        for field in &fields {
            if let Some(previous) = registry.backing.insert(field.key, field.backing) {
                assert_eq!(
                    previous, field.backing,
                    "property key {} has two backing types",
                    field.key
                );
            }
        }
        assert!(
            registry.types.insert(type_key, (name, fields)).is_none(),
            "type key {type_key} is used twice"
        );
    }
    registry
});

/// The fields of a type, from the registry.
pub fn fields_of(type_key: u32) -> &'static [FieldDef] {
    REGISTRY
        .types
        .get(&type_key)
        .map(|(_, fields)| fields.as_slice())
        .unwrap_or(&[])
}
