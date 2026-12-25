//! The directory form: loads a character directory into a [`Document`].
//!
//! ```text
//! robot/
//! ├─ phane.json               manifest: format, name, author, license, rig, files
//! ├─ rig.json                the Character and its component tree
//! ├─ animations/*.json       further trees under the Character (one per file)
//! ├─ state-machines/*.json
//! ├─ meshes/*.bin            bytes that accessors in the JSON point into
//! └─ textures/*.png
//! ```
//!
//! Every JSON file is one component tree: an object with `type`, an optional
//! `id` (required on tracks and keys, and when something refers to it), an optional `name`, its
//! properties by schema name, and `children`. Property decoding comes from the
//! schema (`types.rs`): references are IDs, accessors are written inline
//! (`{file, byte_offset, count, component, dimensions}`), animated properties
//! are named. An unknown type or property is an error, so typos do not pass.
//!
//! Loading flattens the trees depth-first (the rig first, then each file's
//! tree as a child of the Character), resolves IDs to indices, copies accessor
//! bytes into the shared buffer (16-byte aligned) as `Accessor` objects, and
//! decodes each texture into a premultiplied mip chain; the result is
//! validated before it is returned.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use serde_json::Value as Json;

use laminis_render::Image;

use crate::FormatError;
use crate::model::*;
use crate::schema::{FieldValue, JsonContext, Value};
use crate::types::{Accessor, ComponentType, Kind};

const BUFFER_ALIGN: usize = 16;

/// The directory form's version (`format` in `phane.json`).
pub const FORMAT: u32 = 2;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u32,
    name: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    license: String,
    rig: String,
    #[serde(default)]
    files: Vec<String>,
}

/// Loads and validates a character directory into a runtime [`Document`].
pub fn load(root: &Path) -> Result<Document, FormatError> {
    let manifest: Manifest = serde_json::from_value(read_json(&root.join("phane.json"))?)
        .map_err(|e| FormatError::Directory(format!("phane.json: {e}")))?;
    if manifest.format != FORMAT {
        return Err(FormatError::Directory(format!(
            "unsupported directory format {}",
            manifest.format
        )));
    }
    let mut loader = Loader {
        root: root.to_path_buf(),
        document: Document {
            meta: Meta {
                name: manifest.name,
                author: manifest.author,
                license: manifest.license,
            },
            ..Document::default()
        },
        ids: HashMap::new(),
        pending: Vec::new(),
        local_pending: Vec::new(),
        pending_properties: Vec::new(),
        local_pending_properties: Vec::new(),
    };

    let rig = read_json(&root.join(&manifest.rig))?;
    if rig.get("type").and_then(Json::as_str) != Some("Character") {
        return Err(FormatError::Directory(format!(
            "{}: the root must be the Character",
            manifest.rig
        )));
    }
    loader.component(&rig, None, &manifest.rig)?;
    for file in &manifest.files {
        let tree = read_json(&root.join(file))?;
        loader.component(&tree, Some(0), file)?;
    }
    loader.resolve()?;
    loader.document.validate()?;
    Ok(loader.document)
}

/// Loads a character directory into an editable [`crate::Project`].
pub fn load_project(root: &Path) -> Result<crate::Project, FormatError> {
    crate::Project::load(root)
}

/// Saves an editable [`crate::Project`] deterministically into `root`.
pub fn save(project: &crate::Project, root: &Path) -> Result<(), FormatError> {
    project.save(root)
}

fn read_json(path: &Path) -> Result<Json, FormatError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| FormatError::Directory(format!("{}: {e}", path.display())))?;
    serde_json::from_str(&text)
        .map_err(|e| FormatError::Directory(format!("{}: {e}", path.display())))
}

struct Loader {
    root: PathBuf,
    document: Document,
    ids: HashMap<String, ObjectIndex>,
    /// (object, property key, referenced ID), resolved once every object exists.
    pending: Vec<(ObjectIndex, u32, String)>,
    /// References recorded while an object's properties are decoded, before it has an index.
    local_pending: Vec<(u32, String)>,
    /// (object, property key, key of its target reference, property name),
    /// looked up on the target's type once references are resolved.
    pending_properties: Vec<(ObjectIndex, u32, u32, String)>,
    local_pending_properties: Vec<(u32, u32, String)>,
}

impl Loader {
    fn component(
        &mut self,
        json: &Json,
        parent: Option<ObjectIndex>,
        file: &str,
    ) -> Result<(), FormatError> {
        let error = |message: String| FormatError::Directory(format!("{file}: {message}"));
        let fields = json
            .as_object()
            .ok_or_else(|| error(format!("expected a component object, found {json}")))?;
        let type_name = fields
            .get("type")
            .and_then(Json::as_str)
            .ok_or_else(|| error("a component needs a `type`".into()))?;
        let mut kind = Kind::from_type_name(type_name)
            .ok_or_else(|| error(format!("unknown type `{type_name}`")))?;
        if parent.is_some() && matches!(kind, Kind::Character(_)) {
            return Err(error("a Character cannot be nested".into()));
        }
        let id = match fields.get("id") {
            Some(id) => Some(String::from_json(id).map_err(|e| error(e.to_string()))?),
            None => None,
        };
        if id.is_none() && kind.needs_id() {
            return Err(error(format!("a {type_name} needs an `id`")));
        }
        let name = match fields.get("name") {
            Some(name) => String::from_json(name).map_err(|e| error(e.to_string()))?,
            None => String::new(),
        };
        if let Some(hidden) = fields.get("hidden") {
            bool::from_json(hidden).map_err(|e| error(e.to_string()))?;
        }
        if let Some(locked) = fields.get("locked") {
            bool::from_json(locked).map_err(|e| error(e.to_string()))?;
        }
        let at = |id: &Option<String>| {
            id.clone()
                .map_or_else(|| format!("a {type_name}"), |id| format!("`{id}`"))
        };

        self.local_pending.clear();
        self.local_pending_properties.clear();
        for (key, value) in fields {
            if matches!(
                key.as_str(),
                "type" | "id" | "name" | "hidden" | "locked" | "children"
            ) {
                continue;
            }
            if !kind
                .set_json(key, value, self)
                .map_err(|e| error(format!("{}: `{key}`: {e}", at(&id))))?
            {
                return Err(error(format!(
                    "{}: a {type_name} has no property `{key}`",
                    at(&id)
                )));
            }
        }
        if let Kind::Texture(texture) = &kind {
            let image = self
                .texture(&texture.source)
                .map_err(|e| error(e.to_string()))?;
            self.document.textures.push(Arc::new(image));
        }

        let index = self.document.objects.len() as ObjectIndex;
        if let Some(id) = &id
            && self.ids.insert(id.clone(), index).is_some()
        {
            return Err(error(format!("duplicate id `{id}`")));
        }
        for (key, target) in self.local_pending.drain(..) {
            self.pending.push((index, key, target));
        }
        for (key, target_key, name) in self.local_pending_properties.drain(..) {
            self.pending_properties.push((index, key, target_key, name));
        }
        self.document.objects.push(Object { name, parent, kind });

        if let Some(children) = fields.get("children") {
            let children = children
                .as_array()
                .ok_or_else(|| error("`children` must be a list".into()))?;
            for child in children {
                self.component(child, Some(index), file)?;
            }
        }
        Ok(())
    }

    fn texture(&self, source: &str) -> Result<Image, FormatError> {
        let path = self.root.join(source);
        let image = image::open(&path)
            .map_err(|e| FormatError::Image(format!("{}: {e}", path.display())))?
            .to_rgba8();
        Ok(Image::new(
            image.width(),
            image.height(),
            image.as_raw(),
            self.document.blend_space(),
        ))
    }

    fn resolve(&mut self) -> Result<(), FormatError> {
        for (index, key, id) in std::mem::take(&mut self.pending) {
            let target = *self
                .ids
                .get(&id)
                .ok_or_else(|| FormatError::Directory(format!("unknown id `{id}`")))?;
            self.document.objects[index as usize]
                .kind
                .set(key, &Value::VarUint(u64::from(target)))?;
        }
        // Property names belong to the target's type.
        for (index, key, target_key, name) in std::mem::take(&mut self.pending_properties) {
            let object = &self.document.objects[index as usize];
            let Some(Value::VarUint(target)) = object.kind.get(target_key) else {
                unreachable!("a property's target is a reference");
            };
            let target = &self.document.objects[target as usize].kind;
            let property = if name == "vertex_offsets" && target.moved_points().is_some() {
                Some(crate::keys::prop::VERTEX_OFFSETS)
            } else {
                target
                    .fields()
                    .iter()
                    .find(|f| f.animatable && f.name == name)
                    .map(|f| f.key)
            };
            let property = property.ok_or_else(|| {
                FormatError::Directory(format!("a {} has no animatable property `{name}`", target.type_name()))
            })?;
            self.document.objects[index as usize]
                .kind
                .set(key, &Value::VarUint(u64::from(property)))?;
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InlineAccessor {
    file: String,
    #[serde(default)]
    byte_offset: u64,
    count: u32,
    component: Json,
    dimensions: u32,
}

impl JsonContext for Loader {
    fn reference(&mut self, key: u32, json: &Json) -> Result<u32, FormatError> {
        let id = String::from_json(json)?;
        self.local_pending.push((key, id));
        Ok(u32::MAX)
    }

    fn accessor(
        &mut self,
        json: &Json,
        components: &[ComponentType],
        dimensions: u8,
    ) -> Result<u32, FormatError> {
        let a: InlineAccessor = serde_json::from_value(json.clone())
            .map_err(|e| FormatError::Directory(format!("accessor: {e}")))?;
        let component = ComponentType::from_json(&a.component)?;
        if !components.contains(&component) || a.dimensions != u32::from(dimensions) {
            return Err(FormatError::Directory(format!(
                "expected an accessor of {components:?} x{dimensions}, found {component:?} x{}",
                a.dimensions
            )));
        }
        let path = self.root.join(&a.file);
        let bytes = std::fs::read(&path)
            .map_err(|e| FormatError::Directory(format!("{}: {e}", path.display())))?;
        let len = a.count as usize * component.size() * a.dimensions as usize;
        let start = usize::try_from(a.byte_offset).map_err(|_| FormatError::Truncated)?;
        let slice = start
            .checked_add(len)
            .and_then(|end| bytes.get(start..end))
            .ok_or_else(|| {
                FormatError::Directory(format!(
                    "{}: accessor reaches past the file",
                    path.display()
                ))
            })?;
        let buffer = &mut self.document.buffer;
        buffer.resize(buffer.len().next_multiple_of(BUFFER_ALIGN), 0);
        let byte_offset = u32::try_from(buffer.len())
            .map_err(|_| FormatError::Directory("buffer exceeds 4 GiB".into()))?;
        buffer.extend_from_slice(slice);
        let index = self.document.objects.len() as ObjectIndex;
        self.document.objects.push(Object {
            name: String::new(),
            parent: Some(0),
            kind: Kind::Accessor(Accessor {
                byte_offset,
                count: a.count,
                component,
                dimensions: a.dimensions,
            }),
        });
        Ok(index)
    }

    fn property(&mut self, key: u32, target: u32, json: &Json) -> Result<u32, FormatError> {
        let name = String::from_json(json)?;
        self.local_pending_properties.push((key, target, name));
        Ok(0)
    }
}
