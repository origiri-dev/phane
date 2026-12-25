//! The `.phane` runtime file: write (export) and read.
//!
//! ```text
//! "PHAN"  major u16  minor u16  chunk count u32
//! chunk table: per chunk fourcc[4], offset u32, length u32, reserved u32
//! chunks, each starting on a 64-byte boundary:
//!   META  (key varuint, string) pairs, 0-terminated: name, author, license
//!   STRC  table of contents, then the tagged object stream
//!   BUFF  accessor bytes
//!   TEXR  one KTX2 texture per chunk, in the order of the Texture objects
//! ```
//!
//! STRC's table of contents lists every property key used, then 2 bits per key
//! for its backing type; a reader skips a property it does not know by that
//! type. An object is its type key, then (property key, value) pairs, then 0.
//! A reader keeps an object of an unknown type as [`Kind::Unknown`] (so
//! indices stay valid) and drops its whole subtree the same way.

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::FormatError;
use crate::codec::{Reader, Writer};
use crate::keys::{Backing, backing, prop};
use crate::ktx2;
use crate::model::*;
use crate::schema::{FieldValue, Value};
use crate::types::Kind;

pub const MAGIC: [u8; 4] = *b"PHAN";
pub const MAJOR: u16 = 2;
pub const MINOR: u16 = 0;
const CHUNK_ALIGN: usize = 64;

const META: [u8; 4] = *b"META";
const STRC: [u8; 4] = *b"STRC";
const BUFF: [u8; 4] = *b"BUFF";
const TEXR: [u8; 4] = *b"TEXR";

const META_NAME: u32 = 1;
const META_AUTHOR: u32 = 2;
const META_LICENSE: u32 = 3;

/// Serializes a validated document as a `.phane` file.
pub fn write(document: &Document) -> Result<Vec<u8>, FormatError> {
    document.validate()?;
    let mut chunks: Vec<([u8; 4], Vec<u8>)> = vec![
        (META, write_meta(&document.meta)),
        (STRC, write_structure(document)?),
        (BUFF, document.buffer.clone()),
    ];
    for texture in &document.textures {
        chunks.push((TEXR, ktx2::encode(texture)?));
    }

    let table_len = 12 + 16 * chunks.len();
    let mut offset = table_len.next_multiple_of(CHUNK_ALIGN);
    let mut w = Writer::default();
    w.raw(&MAGIC);
    w.raw(&MAJOR.to_le_bytes());
    w.raw(&MINOR.to_le_bytes());
    w.u32(chunks.len() as u32);
    for (fourcc, data) in &chunks {
        w.raw(fourcc);
        w.u32(offset as u32);
        w.u32(data.len() as u32);
        w.u32(0);
        offset = (offset + data.len()).next_multiple_of(CHUNK_ALIGN);
    }
    for (_, data) in &chunks {
        w.align(CHUNK_ALIGN);
        w.raw(data);
    }
    Ok(w.bytes)
}

/// Parses and validates a `.phane` file.
pub fn read(bytes: &[u8]) -> Result<Document, FormatError> {
    let mut r = Reader::new(bytes);
    if r.take(4)? != MAGIC {
        return Err(FormatError::Malformed("not a .phane file"));
    }
    let major = u16::from_le_bytes(r.take(2)?.try_into().expect("2 bytes"));
    let _minor = u16::from_le_bytes(r.take(2)?.try_into().expect("2 bytes"));
    if major != MAJOR {
        return Err(FormatError::UnsupportedVersion { major });
    }
    let chunk_count = r.u32()?;
    let mut document = Document::default();
    let mut structure = None;
    let mut textures = Vec::new();
    for _ in 0..chunk_count {
        let fourcc: [u8; 4] = r.take(4)?.try_into().expect("4 bytes");
        let offset = r.u32()? as usize;
        let length = r.u32()? as usize;
        let _reserved = r.u32()?;
        let end = offset.checked_add(length).ok_or(FormatError::Truncated)?;
        let data = bytes.get(offset..end).ok_or(FormatError::Truncated)?;
        match fourcc {
            META => document.meta = read_meta(data)?,
            STRC => structure = Some(data),
            BUFF => document.buffer = data.to_vec(),
            TEXR => textures.push(data),
            _ => {} // a chunk from a newer minor version
        }
    }
    document.objects = read_structure(structure.ok_or(FormatError::Malformed("no STRC chunk"))?)?;
    let space = document.blend_space();
    for data in textures {
        document.textures.push(Arc::new(ktx2::decode(data, space)?));
    }
    document.validate()?;
    Ok(document)
}

fn write_meta(meta: &Meta) -> Vec<u8> {
    let mut w = Writer::default();
    for (key, value) in [
        (META_NAME, &meta.name),
        (META_AUTHOR, &meta.author),
        (META_LICENSE, &meta.license),
    ] {
        w.var_uint(u64::from(key));
        w.string(value);
    }
    w.var_uint(0);
    w.bytes
}

fn read_meta(data: &[u8]) -> Result<Meta, FormatError> {
    let mut r = Reader::new(data);
    let mut meta = Meta::default();
    loop {
        let key = r.var_u32()?;
        if key == 0 {
            return Ok(meta);
        }
        let value = r.string()?;
        match key {
            META_NAME => meta.name = value,
            META_AUTHOR => meta.author = value,
            META_LICENSE => meta.license = value,
            _ => {}
        }
    }
}

fn properties(object: &Object) -> Result<Vec<(u32, Value)>, FormatError> {
    if let Kind::Unknown(_) = object.kind {
        return Err(FormatError::Malformed(
            "cannot write an object of an unknown type",
        ));
    }
    let mut out = Vec::new();
    if !object.name.is_empty() {
        out.push((prop::NAME, Value::String(object.name.clone())));
    }
    if let Some(parent) = object.parent {
        out.push((prop::PARENT, Value::VarUint(u64::from(parent))));
    }
    // Defaults are not written: a reader starts from them.
    let defaults = Kind::from_type_key(object.kind.type_key());
    for field in object.kind.fields().iter().filter(|f| !f.editor) {
        let value = object
            .kind
            .get(field.key)
            .expect("a type has its own fields");
        if defaults.get(field.key).as_ref() != Some(&value) {
            out.push((field.key, value));
        }
    }
    Ok(out)
}

fn write_structure(document: &Document) -> Result<Vec<u8>, FormatError> {
    let mut objects = Vec::with_capacity(document.objects.len());
    let mut keys = BTreeSet::new();
    for object in &document.objects {
        let props = properties(object)?;
        keys.extend(props.iter().map(|(key, _)| *key));
        objects.push((object.kind.type_key(), props));
    }

    let mut w = Writer::default();
    let keys: Vec<u32> = keys.into_iter().collect();
    for key in &keys {
        w.var_uint(u64::from(*key));
    }
    w.var_uint(0);
    let mut bits = vec![0u8; keys.len().div_ceil(4)];
    for (i, key) in keys.iter().enumerate() {
        let b = backing(*key).expect("every written key has a backing type") as u8;
        bits[i / 4] |= b << ((i % 4) * 2);
    }
    w.raw(&bits);

    for (type_key, props) in objects {
        w.var_uint(u64::from(type_key));
        for (key, value) in props {
            w.var_uint(u64::from(key));
            match value {
                Value::VarUint(v) => w.var_uint(v),
                Value::String(s) => w.string(&s),
                Value::F32(f) => w.f32(f),
                Value::U32(u) => w.u32(u),
            }
        }
        w.var_uint(0);
    }
    Ok(w.bytes)
}

fn read_structure(data: &[u8]) -> Result<Vec<Object>, FormatError> {
    let mut r = Reader::new(data);
    let mut keys = Vec::new();
    loop {
        let key = r.var_u32()?;
        if key == 0 {
            break;
        }
        keys.push(key);
    }
    let bits = r.take(keys.len().div_ceil(4))?;
    let backing_of = |key: u32| -> Result<Backing, FormatError> {
        let i = keys
            .iter()
            .position(|k| *k == key)
            .ok_or(FormatError::Malformed(
                "a property key is missing from the table of contents",
            ))?;
        Ok(Backing::from_bits(bits[i / 4] >> ((i % 4) * 2)))
    };

    let mut objects: Vec<Object> = Vec::new();
    while !r.is_empty() {
        let type_key = r.var_u32()?;
        let mut object = Object {
            name: String::new(),
            parent: None,
            kind: Kind::from_type_key(type_key),
        };
        loop {
            let key = r.var_u32()?;
            if key == 0 {
                break;
            }
            let file_backing = backing_of(key)?;
            let value = match file_backing {
                Backing::VarUint => Value::VarUint(r.var_uint()?),
                Backing::String => Value::String(r.string()?),
                Backing::F32 => Value::F32(r.f32()?),
                Backing::U32 => Value::U32(r.u32()?),
            };
            match key {
                prop::NAME => object.name = String::from_value(&value)?,
                prop::PARENT => object.parent = Some(u32::from_value(&value)?),
                // A key this version knows must keep its backing type; an
                // unknown one was read by the file's type and is dropped.
                _ => {
                    if let Some(known) = backing(key)
                        && known != file_backing
                    {
                        return Err(FormatError::Malformed(
                            "a property has the wrong backing type",
                        ));
                    }
                    object.kind.set(key, &value)?;
                }
            }
        }
        // The subtree of an unknown object is dropped with it.
        if let Some(parent) = object.parent
            && let Some(Object {
                kind: Kind::Unknown(_),
                ..
            }) = objects.get(parent as usize)
        {
            object.kind = Kind::Unknown(type_key);
        }
        objects.push(object);
    }
    Ok(objects)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::NodeProps;

    /// A stream with an object of an unknown type (99) holding a Node: both
    /// become `Unknown`, indices stay put, and the unknown property is skipped.
    #[test]
    fn unknown_types_and_properties_are_skipped_in_place() {
        let mut w = Writer::default();
        // ToC: NAME (string), PARENT (varuint), NODE_X (f32), 999 (u32, unknown)
        for key in [prop::NAME, prop::PARENT, NodeProps::KEY_X, 999] {
            w.var_uint(u64::from(key));
        }
        w.var_uint(0);
        w.raw(&[(Backing::String as u8)
            | (Backing::VarUint as u8) << 2
            | (Backing::F32 as u8) << 4
            | (Backing::U32 as u8) << 6]);
        // 0: Character
        w.var_uint(1); // Character
        w.var_uint(0);
        // 1: unknown type 99 under the Character, with an unknown property
        w.var_uint(99);
        w.var_uint(u64::from(prop::PARENT));
        w.var_uint(0);
        w.var_uint(999);
        w.u32(0xdead_beef);
        w.var_uint(0);
        // 2: a Node under the unknown object
        w.var_uint(2); // Node
        w.var_uint(u64::from(prop::PARENT));
        w.var_uint(1);
        w.var_uint(u64::from(NodeProps::KEY_X));
        w.f32(3.0);
        w.var_uint(0);
        // 3: a Node under the Character, named
        w.var_uint(2); // Node
        w.var_uint(u64::from(prop::NAME));
        w.string("kept");
        w.var_uint(u64::from(prop::PARENT));
        w.var_uint(0);
        w.var_uint(0);

        let objects = read_structure(&w.bytes).unwrap();
        assert_eq!(objects.len(), 4);
        assert_eq!(objects[1].kind, Kind::Unknown(99));
        assert_eq!(objects[2].kind, Kind::Unknown(2));
        assert_eq!(objects[3].name, "kept");
        assert!(matches!(objects[3].kind, Kind::Node(_)));
    }
}
