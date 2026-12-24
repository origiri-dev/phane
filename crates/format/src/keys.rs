//! Keys every object shares, and the wire's backing types.
//!
//! Type keys and the keys of type-specific properties live on the types
//! themselves (`types.rs`); this module holds what is common to all of them.

use crate::schema::REGISTRY;

/// Property keys every object has (1 to 9).
pub mod prop {
    /// Editor-only: the object's stable ID in the directory form.
    pub const ID: u32 = 1;
    pub const NAME: u32 = 2;
    pub const PARENT: u32 = 3;
    /// Editor-only: hidden in the editor viewport.
    pub const HIDDEN: u32 = 4;
    /// Editor-only: not selectable in the editor viewport.
    pub const LOCKED: u32 = 5;

    /// Offsets of a sprite's vertices or a shape's points: not stored, only
    /// animated (by `KeyDeform`). In the Sprite's key block.
    pub const VERTEX_OFFSETS: u32 = 49;
}

/// How a property's value is stored, as recorded in the file's table of contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backing {
    /// LEB128; also ints (zigzag), bools, enums and references.
    VarUint = 0,
    String = 1,
    F32 = 2,
    U32 = 3,
}

impl Backing {
    pub fn from_bits(bits: u8) -> Self {
        match bits & 0b11 {
            0 => Self::VarUint,
            1 => Self::String,
            2 => Self::F32,
            _ => Self::U32,
        }
    }
}

/// The backing type of a property key this version knows.
pub fn backing(key: u32) -> Option<Backing> {
    match key {
        prop::ID | prop::NAME => Some(Backing::String),
        prop::PARENT | prop::HIDDEN | prop::LOCKED => Some(Backing::VarUint),
        _ => REGISTRY.backing.get(&key).copied(),
    }
}
