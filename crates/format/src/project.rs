//! Editable character project model: load, edit, compile to [`Document`], and
//! save back to the directory form deterministically.
//!
//! While [`Document`] is the flattened, index-based form used by the runtime
//! and `.phane` files, [`Project`] keeps everything the editor needs:
//!
//! - Stable string IDs on components (renaming or reordering never breaks references).
//! - The file split defined by `phane.json` (`rig.json` plus per-animation and
//!   per-state-machine files under `files`).
//! - Editor-only component flags (`hidden`, `locked`) and fields (`Animation.fps`,
//!   `Texture.source`).
//! - Editable in-memory binary arrays ([`AccessorData`]) and raw texture files,
//!   packed into `.bin` files and copied losslessly on save.
//! - Unknown JSON properties and unknown component types from newer format
//!   versions, preserved verbatim on save.
//!
//! Saving writes fields in fixed schema order and formats `f32` values in their
//! shortest exact round-trip decimal form, so saving an unchanged project
//! produces byte-for-byte identical files.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use glam::Vec2;
use laminis_render::{Image, Verb};
use serde_json::Value as Json;

use crate::FormatError;
use crate::dir;
use crate::model::{Document, Meta, Object, ObjectIndex, VERBS};
use crate::schema::{FieldValue, JsonContext, Role, Value};
use crate::types::{Accessor, Character, ComponentType, Kind, Shape};

const BUFFER_ALIGN: usize = 16;
const BIN_ALIGN: usize = 4;
const DEFAULT_BIN_FILE: &str = "meshes/data.bin";

/// An inline binary array in an editable project (vertex positions, UVs,
/// triangle indices, skin weights, pin weights, deform offsets, hit polygons).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessorData {
    /// Relative path of the `.bin` file inside the character directory
    /// (for example `"meshes/body.bin"`).
    pub file: String,
    pub component: ComponentType,
    pub dimensions: u32,
    pub count: u32,
    /// Little-endian element bytes (`count * component.size() * dimensions`).
    pub bytes: Vec<u8>,
}

impl AccessorData {
    pub fn expected_byte_len(&self) -> usize {
        self.count as usize * self.component.size() * self.dimensions as usize
    }

    pub fn from_vec2(file: impl Into<String>, points: &[Vec2]) -> Self {
        let mut bytes = Vec::with_capacity(points.len() * 8);
        for p in points {
            bytes.extend_from_slice(&p.x.to_le_bytes());
            bytes.extend_from_slice(&p.y.to_le_bytes());
        }
        Self {
            file: file.into(),
            component: ComponentType::F32,
            dimensions: 2,
            count: points.len() as u32,
            bytes,
        }
    }

    pub fn as_vec2(&self) -> Vec<Vec2> {
        self.bytes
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

    pub fn from_f32(file: impl Into<String>, values: &[f32]) -> Self {
        let mut bytes = Vec::with_capacity(values.len() * 4);
        for v in values {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        Self {
            file: file.into(),
            component: ComponentType::F32,
            dimensions: 1,
            count: values.len() as u32,
            bytes,
        }
    }

    pub fn as_f32(&self) -> Vec<f32> {
        self.bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect()
    }

    pub fn from_u16(file: impl Into<String>, indices: &[u16]) -> Self {
        let mut bytes = Vec::with_capacity(indices.len() * 2);
        for i in indices {
            bytes.extend_from_slice(&i.to_le_bytes());
        }
        Self {
            file: file.into(),
            component: ComponentType::U16,
            dimensions: 1,
            count: indices.len() as u32,
            bytes,
        }
    }

    pub fn from_u32(file: impl Into<String>, indices: &[u32]) -> Self {
        let mut bytes = Vec::with_capacity(indices.len() * 4);
        for i in indices {
            bytes.extend_from_slice(&i.to_le_bytes());
        }
        Self {
            file: file.into(),
            component: ComponentType::U32,
            dimensions: 1,
            count: indices.len() as u32,
            bytes,
        }
    }

    pub fn as_indices(&self) -> Vec<u32> {
        match self.component {
            ComponentType::U16 => self
                .bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u32::from(u16::from_le_bytes(*b)))
                .collect(),
            _ => self
                .bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| u32::from_le_bytes(*b))
                .collect(),
        }
    }

    pub fn from_u8x4(file: impl Into<String>, values: &[[u8; 4]], normalized: bool) -> Self {
        let mut bytes = Vec::with_capacity(values.len() * 4);
        for v in values {
            bytes.extend_from_slice(v);
        }
        Self {
            file: file.into(),
            component: if normalized {
                ComponentType::U8Normalized
            } else {
                ComponentType::U8
            },
            dimensions: 4,
            count: values.len() as u32,
            bytes,
        }
    }

    pub fn as_u8x4(&self) -> Vec<[u8; 4]> {
        self.bytes.as_chunks::<4>().0.to_vec()
    }
}

/// One node in the editable component tree.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectNode {
    /// Stable ID referenced by other components. May be empty if unreferenced.
    pub id: String,
    pub name: String,
    /// Editor-only visibility flag.
    pub hidden: bool,
    /// Editor-only selection lock flag.
    pub locked: bool,
    /// Component type and plain properties (the schema source of truth).
    pub kind: Kind,
    /// Original `"type"` string when `kind` is [`Kind::Unknown`].
    pub unknown_type: Option<String>,
    /// Reference properties (`Role::Reference`), keyed by property key -> target ID.
    pub refs: BTreeMap<u32, String>,
    /// Accessor properties (`Role::Accessor`), keyed by property key -> binary payload.
    pub accessors: BTreeMap<u32, AccessorData>,
    /// Animated property name fields (`Role::Property`), keyed by property key -> JSON name.
    pub properties: BTreeMap<u32, String>,
    /// Unknown JSON fields preserved verbatim so saving never drops newer data.
    pub extra: BTreeMap<String, Json>,
    pub children: Vec<ProjectNode>,
}

impl ProjectNode {
    pub fn new(id: impl Into<String>, name: impl Into<String>, kind: Kind) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            hidden: false,
            locked: false,
            kind,
            unknown_type: None,
            refs: BTreeMap::new(),
            accessors: BTreeMap::new(),
            properties: BTreeMap::new(),
            extra: BTreeMap::new(),
            children: Vec::new(),
        }
    }

    pub fn type_name(&self) -> &str {
        self.unknown_type
            .as_deref()
            .unwrap_or_else(|| self.kind.type_name())
    }

    pub fn set_ref(&mut self, key: u32, target_id: impl Into<String>) {
        self.refs.insert(key, target_id.into());
    }

    pub fn get_ref(&self, key: u32) -> Option<&str> {
        self.refs.get(&key).map(String::as_str)
    }

    pub fn set_accessor(&mut self, key: u32, data: AccessorData) {
        self.accessors.insert(key, data);
    }

    /// Sets a shape's path; its arrays go into `file`.
    pub fn set_path(&mut self, file: &str, path: &laminis_render::Path) {
        let id = |verb: &Verb| VERBS.iter().find(|(v, _)| v == verb).map_or(0, |(_, id)| *id);
        let verbs: Vec<u8> = path.verbs().iter().map(id).collect();
        self.set_accessor(
            Shape::KEY_VERBS,
            AccessorData {
                file: file.into(),
                component: ComponentType::U8,
                dimensions: 1,
                count: verbs.len() as u32,
                bytes: verbs,
            },
        );
        self.set_accessor(Shape::KEY_POINTS, AccessorData::from_vec2(file, path.points()));
    }

    /// A shape's path in its own space.
    pub fn get_path(&self) -> Option<laminis_render::Path> {
        let verbs = self.get_accessor(Shape::KEY_VERBS)?.bytes.iter().map(|&id| {
            let known = VERBS.iter().find(|(_, of)| *of == id);
            known.map(|(verb, _)| *verb)
        });
        let points = self.get_accessor(Shape::KEY_POINTS)?.as_vec2();
        laminis_render::Path::from_parts(verbs.collect::<Option<_>>()?, points)
    }

    pub fn get_accessor(&self, key: u32) -> Option<&AccessorData> {
        self.accessors.get(&key)
    }

    pub fn set_property_name(&mut self, key: u32, property: impl Into<String>) {
        self.properties.insert(key, property.into());
    }

    pub fn get_property_name(&self, key: u32) -> Option<&str> {
        self.properties.get(&key).map(String::as_str)
    }

    pub fn find(&self, id: &str) -> Option<&ProjectNode> {
        if !self.id.is_empty() && self.id == id {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find(id))
    }

    pub fn find_mut(&mut self, id: &str) -> Option<&mut ProjectNode> {
        if !self.id.is_empty() && self.id == id {
            return Some(self);
        }
        self.children.iter_mut().find_map(|c| c.find_mut(id))
    }

    fn collect_ids<'a>(&'a self, out: &mut HashSet<&'a str>) {
        if !self.id.is_empty() {
            out.insert(&self.id);
        }
        for child in &self.children {
            child.collect_ids(out);
        }
    }
}

/// One split JSON file listed in `phane.json`'s `files` array (an animation or
/// state machine tree mounted as a child of the root `Character`).
#[derive(Debug, Clone, PartialEq)]
pub struct SplitFile {
    pub path: String,
    pub root: ProjectNode,
}

/// An editable character project corresponding to the directory form.
#[derive(Debug, Clone, PartialEq)]
pub struct Project {
    pub meta: Meta,
    /// Relative path of the rig file (typically `"rig.json"`).
    pub rig_path: String,
    /// The root `Character` component tree stored in `rig_path`.
    pub rig: ProjectNode,
    /// Split component trees (`animations/*.json`, `state-machines/*.json`, ...).
    pub files: Vec<SplitFile>,
    /// Unknown top-level fields on `phane.json`, preserved verbatim on save.
    pub manifest_extra: BTreeMap<String, Json>,
    /// Raw texture image bytes keyed by relative path (for example `"textures/robot.png"`).
    /// Shared, so that copies of a project (undo steps) do not copy them.
    pub textures: BTreeMap<String, Arc<[u8]>>,
}

impl Project {
    /// Creates an empty editable character with a blank canvas.
    pub fn new(name: impl Into<String>, width: f32, height: f32) -> Self {
        let name = name.into();
        let character = Character {
            width,
            height,
            ..Character::default()
        };
        Self {
            meta: Meta {
                name: name.clone(),
                author: String::new(),
                license: String::new(),
            },
            rig_path: "rig.json".into(),
            rig: ProjectNode::new("character", name, Kind::Character(character)),
            files: Vec::new(),
            manifest_extra: BTreeMap::new(),
            textures: BTreeMap::new(),
        }
    }

    /// Finds any node by its stable ID across the rig and all split files.
    pub fn find(&self, id: &str) -> Option<&ProjectNode> {
        self.rig
            .find(id)
            .or_else(|| self.files.iter().find_map(|f| f.root.find(id)))
    }

    /// Finds any node mutably by its stable ID across the rig and all split files.
    pub fn find_mut(&mut self, id: &str) -> Option<&mut ProjectNode> {
        if let Some(node) = self.rig.find_mut(id) {
            return Some(node);
        }
        self.files.iter_mut().find_map(|f| f.root.find_mut(id))
    }

    /// Generates a unique stable ID not yet used anywhere in the project.
    pub fn generate_id(&self, prefix: &str) -> String {
        let mut used = HashSet::new();
        self.rig.collect_ids(&mut used);
        for file in &self.files {
            file.root.collect_ids(&mut used);
        }
        let base = if prefix.is_empty() { "node" } else { prefix };
        if !used.contains(base) {
            return base.to_string();
        }
        let mut n = 1u64;
        loop {
            let candidate = format!("{base}-{n}");
            if !used.contains(candidate.as_str()) {
                return candidate;
            }
            n += 1;
        }
    }

    /// Loads a character directory into an editable [`Project`], preserving
    /// stable IDs, file splits, editor-only fields, and unknown JSON fields.
    pub fn load(root: &Path) -> Result<Self, FormatError> {
        let manifest_json = read_json(&root.join("phane.json"))?;
        let manifest = manifest_json
            .as_object()
            .ok_or_else(|| FormatError::Directory("phane.json: expected an object".into()))?;
        let format = manifest
            .get("format")
            .and_then(Json::as_u64)
            .ok_or_else(|| FormatError::Directory("phane.json: missing `format`".into()))?;
        if format != u64::from(dir::FORMAT) {
            return Err(FormatError::Directory(format!(
                "unsupported directory format {format}"
            )));
        }
        let name = manifest
            .get("name")
            .ok_or_else(|| FormatError::Directory("phane.json: missing `name`".into()))
            .and_then(String::from_json)?;
        let author = match manifest.get("author") {
            Some(v) => String::from_json(v)?,
            None => String::new(),
        };
        let license = match manifest.get("license") {
            Some(v) => String::from_json(v)?,
            None => String::new(),
        };
        let rig_path = manifest
            .get("rig")
            .ok_or_else(|| FormatError::Directory("phane.json: missing `rig`".into()))
            .and_then(String::from_json)?;
        let file_paths = match manifest.get("files") {
            Some(v) => v
                .as_array()
                .ok_or_else(|| FormatError::Directory("phane.json: `files` must be a list".into()))?
                .iter()
                .map(String::from_json)
                .collect::<Result<Vec<_>, _>>()?,
            None => Vec::new(),
        };
        let mut manifest_extra = BTreeMap::new();
        for (key, value) in manifest {
            if !matches!(
                key.as_str(),
                "format" | "name" | "author" | "license" | "rig" | "files"
            ) {
                manifest_extra.insert(key.clone(), value.clone());
            }
        }

        let mut loader = ProjectLoader {
            root: root.to_path_buf(),
            bin_cache: HashMap::new(),
            textures: BTreeMap::new(),
        };
        let rig_json = read_json(&join_safe(root, &rig_path)?)?;
        let rig = loader.node(&rig_json, &rig_path, true)?;
        if !matches!(rig.kind, Kind::Character(_)) {
            return Err(FormatError::Directory(format!(
                "{rig_path}: the root must be the Character"
            )));
        }

        let mut files = Vec::with_capacity(file_paths.len());
        for path in file_paths {
            let tree_json = read_json(&join_safe(root, &path)?)?;
            let tree = loader.node(&tree_json, &path, false)?;
            files.push(SplitFile { path, root: tree });
        }

        Ok(Self {
            meta: Meta {
                name,
                author,
                license,
            },
            rig_path,
            rig,
            files,
            manifest_extra,
            textures: loader.textures,
        })
    }

    /// Saves the project to `root` deterministically: fixed schema field order,
    /// shortest round-trip floats, packed `.bin` files, and lossless textures.
    pub fn save(&self, root: &Path) -> Result<(), FormatError> {
        if !matches!(self.rig.kind, Kind::Character(_)) {
            return Err(FormatError::Directory(
                "the rig root must be a Character".into(),
            ));
        }

        // Pack all accessors into per-file `.bin` buffers in deterministic traversal order.
        let mut packer = BinPacker::default();
        packer.pack_node(&self.rig)?;
        for file in &self.files {
            packer.pack_node(&file.root)?;
        }

        // Write binary buffers.
        for (rel_path, bytes) in &packer.buffers {
            write_file_bytes(&join_safe(root, rel_path)?, bytes)?;
        }

        // Write raw textures.
        for (rel_path, bytes) in &self.textures {
            write_file_bytes(&join_safe(root, rel_path)?, bytes)?;
        }

        // Write `phane.json`.
        let manifest_text = format_manifest(self)?;
        write_file_bytes(&root.join("phane.json"), manifest_text.as_bytes())?;

        // Write rig and split JSON files.
        let mut cursor = 0usize;
        let rig_text = format_node_file(&self.rig, &packer.packed, &mut cursor)?;
        write_file_bytes(&join_safe(root, &self.rig_path)?, rig_text.as_bytes())?;

        for file in &self.files {
            let text = format_node_file(&file.root, &packer.packed, &mut cursor)?;
            write_file_bytes(&join_safe(root, &file.path)?, text.as_bytes())?;
        }
        debug_assert_eq!(cursor, packer.packed.len());
        Ok(())
    }

    /// Compiles this editable project directly into a validated runtime
    /// [`Document`] without touching disk (for editor preview and `.phane` export).
    pub fn to_document(&self) -> Result<Document, FormatError> {
        self.to_document_with(&mut DecodedImages::default())
    }

    /// [`to_document`](Self::to_document) for compiling again and again: takes
    /// the images that have not changed from `images` and leaves there the ones
    /// this document uses.
    pub fn to_document_with(&self, images: &mut DecodedImages) -> Result<Document, FormatError> {
        let mut compiler = Compiler {
            images: std::mem::take(&mut images.0),
            used: HashMap::new(),
            project: self,
            document: Document {
                meta: self.meta.clone(),
                ..Document::default()
            },
            ids: HashMap::new(),
            pending_refs: Vec::new(),
            pending_props: Vec::new(),
        };
        if !matches!(self.rig.kind, Kind::Character(_)) {
            return Err(FormatError::Directory(
                "the rig root must be a Character".into(),
            ));
        }
        compiler.compile_node(&self.rig, None)?;
        for file in &self.files {
            compiler.compile_node(&file.root, Some(0))?;
        }
        images.0 = std::mem::take(&mut compiler.used);
        compiler.resolve()?;
        compiler.document.validate()?;
        Ok(compiler.document)
    }
}

/// Images as documents hold them, by the texture files they were decoded from.
#[derive(Debug, Default)]
pub struct DecodedImages(HashMap<String, (Arc<[u8]>, Arc<Image>)>);

fn join_safe(root: &Path, relative: &str) -> Result<PathBuf, FormatError> {
    if relative.is_empty() {
        return Err(FormatError::Directory("path must not be empty".into()));
    }
    let path = Path::new(relative);
    if path.is_absolute() {
        return Err(FormatError::Directory(format!(
            "path `{relative}` must be relative"
        )));
    }
    for component in path.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(FormatError::Directory(format!(
                    "path `{relative}` escapes the project directory"
                )));
            }
        }
    }
    Ok(root.join(path))
}

fn read_json(path: &Path) -> Result<Json, FormatError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| FormatError::Directory(format!("{}: {e}", path.display())))?;
    serde_json::from_str(&text)
        .map_err(|e| FormatError::Directory(format!("{}: {e}", path.display())))
}

fn write_file_bytes(path: &Path, bytes: &[u8]) -> Result<(), FormatError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| FormatError::Directory(format!("{}: {e}", parent.display())))?;
    }
    std::fs::write(path, bytes)
        .map_err(|e| FormatError::Directory(format!("{}: {e}", path.display())))
}

struct ProjectLoader {
    root: PathBuf,
    bin_cache: HashMap<String, Vec<u8>>,
    textures: BTreeMap<String, Arc<[u8]>>,
}

struct NodeJsonContext<'a> {
    loader: &'a mut ProjectLoader,
    refs: BTreeMap<u32, String>,
    accessors: BTreeMap<u32, AccessorData>,
    properties: BTreeMap<u32, String>,
    current_key: u32,
}

impl ProjectLoader {
    fn read_bin(&mut self, relative: &str) -> Result<&[u8], FormatError> {
        if !self.bin_cache.contains_key(relative) {
            let path = join_safe(&self.root, relative)?;
            let bytes = std::fs::read(&path)
                .map_err(|e| FormatError::Directory(format!("{}: {e}", path.display())))?;
            self.bin_cache.insert(relative.to_string(), bytes);
        }
        Ok(self.bin_cache[relative].as_slice())
    }

    fn read_texture(&mut self, relative: &str) -> Result<(), FormatError> {
        if !self.textures.contains_key(relative) {
            let path = join_safe(&self.root, relative)?;
            let bytes = std::fs::read(&path)
                .map_err(|e| FormatError::Image(format!("{}: {e}", path.display())))?;
            self.textures.insert(relative.to_string(), bytes.into());
        }
        Ok(())
    }

    fn node(&mut self, json: &Json, file: &str, allow_character: bool) -> Result<ProjectNode, FormatError> {
        let error = |message: String| FormatError::Directory(format!("{file}: {message}"));
        let fields = json
            .as_object()
            .ok_or_else(|| error(format!("expected a component object, found {json}")))?;
        let type_name = fields
            .get("type")
            .and_then(Json::as_str)
            .ok_or_else(|| error("a component needs a `type`".into()))?;
        let id = match fields.get("id") {
            Some(v) => String::from_json(v).map_err(|e| error(e.to_string()))?,
            None => String::new(),
        };
        let name = match fields.get("name") {
            Some(v) => String::from_json(v).map_err(|e| error(e.to_string()))?,
            None => String::new(),
        };
        let hidden = match fields.get("hidden") {
            Some(v) => bool::from_json(v).map_err(|e| error(e.to_string()))?,
            None => false,
        };
        let locked = match fields.get("locked") {
            Some(v) => bool::from_json(v).map_err(|e| error(e.to_string()))?,
            None => false,
        };

        let mut extra = BTreeMap::new();
        let (kind, unknown_type, refs, accessors, properties) = match Kind::from_type_name(type_name) {
            Some(mut kind) => {
                if !allow_character && matches!(kind, Kind::Character(_)) {
                    return Err(error("a Character cannot be nested".into()));
                }
                if id.is_empty() && kind.needs_id() {
                    return Err(error(format!("a {type_name} needs an `id`")));
                }
                let at = if id.is_empty() {
                    format!("a {type_name}")
                } else {
                    format!("`{id}`")
                };
                let schema_fields = kind.fields();
                let mut ctx = NodeJsonContext {
                    loader: self,
                    refs: BTreeMap::new(),
                    accessors: BTreeMap::new(),
                    properties: BTreeMap::new(),
                    current_key: 0,
                };
                for (key, value) in fields {
                    if matches!(
                        key.as_str(),
                        "type" | "id" | "name" | "hidden" | "locked" | "children"
                    ) {
                        continue;
                    }
                    if let Some(def) = schema_fields.iter().find(|f| f.name == key) {
                        ctx.current_key = def.key;
                    }
                    let handled = kind
                        .set_json(key, value, &mut ctx)
                        .map_err(|e| error(format!("{at}: `{key}`: {e}")))?;
                    if !handled {
                        extra.insert(key.clone(), value.clone());
                    }
                }
                let NodeJsonContext {
                    refs,
                    accessors,
                    properties,
                    ..
                } = ctx;
                if let Kind::Texture(tex) = &kind
                    && !tex.source.is_empty()
                {
                    self.read_texture(&tex.source)
                        .map_err(|e| error(e.to_string()))?;
                }
                (kind, None, refs, accessors, properties)
            }
            None => {
                for (key, value) in fields {
                    if matches!(
                        key.as_str(),
                        "type" | "id" | "name" | "hidden" | "locked" | "children"
                    ) {
                        continue;
                    }
                    extra.insert(key.clone(), value.clone());
                }
                (
                    Kind::Unknown(0),
                    Some(type_name.to_string()),
                    BTreeMap::new(),
                    BTreeMap::new(),
                    BTreeMap::new(),
                )
            }
        };

        let mut children = Vec::new();
        if let Some(list) = fields.get("children") {
            let list = list
                .as_array()
                .ok_or_else(|| error("`children` must be a list".into()))?;
            children.reserve(list.len());
            for child in list {
                children.push(self.node(child, file, false)?);
            }
        }

        Ok(ProjectNode {
            id,
            name,
            hidden,
            locked,
            kind,
            unknown_type,
            refs,
            accessors,
            properties,
            extra,
            children,
        })
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct InlineAccessor {
    file: String,
    #[serde(default)]
    byte_offset: u64,
    count: u32,
    component: Json,
    dimensions: u32,
}

impl JsonContext for NodeJsonContext<'_> {
    fn reference(&mut self, key: u32, json: &Json) -> Result<u32, FormatError> {
        let id = String::from_json(json)?;
        self.refs.insert(key, id);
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
        let bin = self.loader.read_bin(&a.file)?;
        let len = a.count as usize * component.size() * a.dimensions as usize;
        let start = usize::try_from(a.byte_offset).map_err(|_| FormatError::Truncated)?;
        let slice = start
            .checked_add(len)
            .and_then(|end| bin.get(start..end))
            .ok_or_else(|| {
                FormatError::Directory(format!("{}: accessor reaches past the file", a.file))
            })?;
        self.accessors.insert(
            self.current_key,
            AccessorData {
                file: a.file,
                component,
                dimensions: a.dimensions,
                count: a.count,
                bytes: slice.to_vec(),
            },
        );
        Ok(u32::MAX)
    }

    fn property(&mut self, key: u32, _target: u32, json: &Json) -> Result<u32, FormatError> {
        let name = String::from_json(json)?;
        self.properties.insert(key, name);
        Ok(0)
    }
}

struct PackedAccessor {
    file: String,
    byte_offset: u64,
    count: u32,
    component: ComponentType,
    dimensions: u32,
}

#[derive(Default)]
struct BinPacker {
    buffers: BTreeMap<String, Vec<u8>>,
    packed: Vec<PackedAccessor>,
}

impl BinPacker {
    fn pack_node(&mut self, node: &ProjectNode) -> Result<(), FormatError> {
        if !matches!(node.kind, Kind::Unknown(_)) {
            for field in node.kind.fields() {
                if !matches!(field.role, Role::Accessor { .. }) {
                    continue;
                }
                let Some(data) = node.accessors.get(&field.key) else {
                    continue;
                };
                if !(1..=4).contains(&data.dimensions) {
                    return Err(FormatError::Directory(format!(
                        "`{}`: accessor dimensions must be 1 to 4",
                        field.name
                    )));
                }
                if data.bytes.len() != data.expected_byte_len() {
                    return Err(FormatError::Directory(format!(
                        "`{}`: expected {} bytes for {:?} x{} x{}, found {}",
                        field.name,
                        data.expected_byte_len(),
                        data.component,
                        data.dimensions,
                        data.count,
                        data.bytes.len()
                    )));
                }
                let file = if data.file.is_empty() {
                    DEFAULT_BIN_FILE.to_string()
                } else {
                    data.file.clone()
                };
                let buf = self.buffers.entry(file.clone()).or_default();
                let aligned = buf.len().next_multiple_of(BIN_ALIGN);
                buf.resize(aligned, 0);
                let byte_offset = buf.len() as u64;
                buf.extend_from_slice(&data.bytes);
                self.packed.push(PackedAccessor {
                    file,
                    byte_offset,
                    count: data.count,
                    component: data.component,
                    dimensions: data.dimensions,
                });
            }
        }
        for child in &node.children {
            self.pack_node(child)?;
        }
        Ok(())
    }
}

/// Deterministic, schema-ordered pretty JSON writer (2-space indent, trailing newline).
struct JsonWriter {
    out: String,
}

impl JsonWriter {
    fn new() -> Self {
        Self { out: String::new() }
    }

    fn finish(mut self) -> String {
        self.out.push('\n');
        self.out
    }

    fn indent(&mut self, depth: usize) {
        for _ in 0..depth {
            self.out.push_str("  ");
        }
    }

    fn write_string(&mut self, s: &str) {
        let escaped = serde_json::to_string(s).expect("string serializes to JSON");
        self.out.push_str(&escaped);
    }

    fn write_f32(&mut self, value: f32) -> Result<(), FormatError> {
        if !value.is_finite() {
            return Err(FormatError::Directory(
                "cannot save a non-finite floating-point value to JSON".into(),
            ));
        }
        let v = if value == 0.0 { 0.0 } else { value };
        let formatted = serde_json::to_string(&v).expect("finite f32 serializes to JSON");
        self.out.push_str(&formatted);
        Ok(())
    }

    fn write_json_value(&mut self, value: &Json, depth: usize) {
        match value {
            Json::Null => self.out.push_str("null"),
            Json::Bool(b) => self.out.push_str(if *b { "true" } else { "false" }),
            Json::Number(n) => self.out.push_str(&n.to_string()),
            Json::String(s) => self.write_string(s),
            Json::Array(items) => {
                if items.is_empty() {
                    self.out.push_str("[]");
                    return;
                }
                self.out.push_str("[\n");
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(",\n");
                    }
                    self.indent(depth + 1);
                    self.write_json_value(item, depth + 1);
                }
                self.out.push('\n');
                self.indent(depth);
                self.out.push(']');
            }
            Json::Object(map) => {
                if map.is_empty() {
                    self.out.push_str("{}");
                    return;
                }
                self.out.push_str("{\n");
                for (i, (k, v)) in map.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(",\n");
                    }
                    self.indent(depth + 1);
                    self.write_string(k);
                    self.out.push_str(": ");
                    self.write_json_value(v, depth + 1);
                }
                self.out.push('\n');
                self.indent(depth);
                self.out.push('}');
            }
        }
    }

    fn begin_object(&mut self) {
        self.out.push('{');
    }

    fn write_field_head(&mut self, first: &mut bool, depth: usize, name: &str) {
        if *first {
            self.out.push('\n');
            *first = false;
        } else {
            self.out.push_str(",\n");
        }
        self.indent(depth + 1);
        self.write_string(name);
        self.out.push_str(": ");
    }

    fn end_object(&mut self, first: bool, depth: usize) {
        if !first {
            self.out.push('\n');
            self.indent(depth);
        }
        self.out.push('}');
    }

    fn write_accessor(&mut self, a: &PackedAccessor, depth: usize) {
        self.begin_object();
        let mut first = true;
        self.write_field_head(&mut first, depth, "file");
        self.write_string(&a.file);
        self.write_field_head(&mut first, depth, "byte_offset");
        let _ = write!(self.out, "{}", a.byte_offset);
        self.write_field_head(&mut first, depth, "count");
        let _ = write!(self.out, "{}", a.count);
        self.write_field_head(&mut first, depth, "component");
        self.write_json_value(&a.component.to_json(), depth + 1);
        self.write_field_head(&mut first, depth, "dimensions");
        let _ = write!(self.out, "{}", a.dimensions);
        self.end_object(first, depth);
    }

    fn write_node(
        &mut self,
        node: &ProjectNode,
        packed: &[PackedAccessor],
        cursor: &mut usize,
        depth: usize,
    ) -> Result<(), FormatError> {
        self.begin_object();
        let mut first = true;

        self.write_field_head(&mut first, depth, "type");
        self.write_string(node.type_name());

        if !node.id.is_empty() {
            self.write_field_head(&mut first, depth, "id");
            self.write_string(&node.id);
        }
        if !node.name.is_empty() {
            self.write_field_head(&mut first, depth, "name");
            self.write_string(&node.name);
        }
        if node.hidden {
            self.write_field_head(&mut first, depth, "hidden");
            self.out.push_str("true");
        }
        if node.locked {
            self.write_field_head(&mut first, depth, "locked");
            self.out.push_str("true");
        }

        if !matches!(node.kind, Kind::Unknown(_)) {
            let defaults = Kind::from_type_key(node.kind.type_key());
            for field in node.kind.fields() {
                match field.role {
                    Role::Reference { .. } => {
                        if let Some(target) = node.refs.get(&field.key) {
                            self.write_field_head(&mut first, depth, field.name);
                            self.write_string(target);
                        }
                    }
                    Role::Accessor { .. } => {
                        if node.accessors.contains_key(&field.key) {
                            let accessor = &packed[*cursor];
                            *cursor += 1;
                            self.write_field_head(&mut first, depth, field.name);
                            self.write_accessor(accessor, depth + 1);
                        }
                    }
                    Role::Property { .. } => {
                        if let Some(prop_name) = node.properties.get(&field.key) {
                            self.write_field_head(&mut first, depth, field.name);
                            self.write_string(prop_name);
                        }
                    }
                    Role::Plain => {
                        let value = node
                            .kind
                            .get(field.key)
                            .expect("every listed field has a value");
                        let default = defaults
                            .get(field.key)
                            .expect("every listed field has a default");
                        if value == default {
                            continue;
                        }
                        self.write_field_head(&mut first, depth, field.name);
                        match value {
                            Value::F32(v) => self.write_f32(v)?,
                            _ => {
                                let json = node
                                    .kind
                                    .get_json(field.key)
                                    .expect("every listed field serializes to JSON");
                                self.write_json_value(&json, depth + 1);
                            }
                        }
                    }
                }
            }
        }

        for (key, value) in &node.extra {
            self.write_field_head(&mut first, depth, key);
            self.write_json_value(value, depth + 1);
        }

        if !node.children.is_empty() {
            self.write_field_head(&mut first, depth, "children");
            self.out.push_str("[\n");
            for (i, child) in node.children.iter().enumerate() {
                if i > 0 {
                    self.out.push_str(",\n");
                }
                self.indent(depth + 2);
                self.write_node(child, packed, cursor, depth + 2)?;
            }
            self.out.push('\n');
            self.indent(depth + 1);
            self.out.push(']');
        }

        self.end_object(first, depth);
        Ok(())
    }
}

fn format_manifest(project: &Project) -> Result<String, FormatError> {
    let mut w = JsonWriter::new();
    w.begin_object();
    let mut first = true;

    w.write_field_head(&mut first, 0, "format");
    w.out.push_str(&dir::FORMAT.to_string());

    w.write_field_head(&mut first, 0, "name");
    w.write_string(&project.meta.name);

    if !project.meta.author.is_empty() {
        w.write_field_head(&mut first, 0, "author");
        w.write_string(&project.meta.author);
    }
    if !project.meta.license.is_empty() {
        w.write_field_head(&mut first, 0, "license");
        w.write_string(&project.meta.license);
    }

    w.write_field_head(&mut first, 0, "rig");
    w.write_string(&project.rig_path);

    if !project.files.is_empty() {
        w.write_field_head(&mut first, 0, "files");
        w.out.push_str("[\n");
        for (i, file) in project.files.iter().enumerate() {
            if i > 0 {
                w.out.push_str(",\n");
            }
            w.indent(2);
            w.write_string(&file.path);
        }
        w.out.push('\n');
        w.indent(1);
        w.out.push(']');
    }

    for (key, value) in &project.manifest_extra {
        w.write_field_head(&mut first, 0, key);
        w.write_json_value(value, 1);
    }

    w.end_object(first, 0);
    Ok(w.finish())
}

fn format_node_file(
    node: &ProjectNode,
    packed: &[PackedAccessor],
    cursor: &mut usize,
) -> Result<String, FormatError> {
    let mut w = JsonWriter::new();
    w.write_node(node, packed, cursor, 0)?;
    Ok(w.finish())
}

struct Compiler<'a> {
    /// Images decoded before, and those this document uses.
    images: HashMap<String, (Arc<[u8]>, Arc<Image>)>,
    used: HashMap<String, (Arc<[u8]>, Arc<Image>)>,
    project: &'a Project,
    document: Document,
    ids: HashMap<String, ObjectIndex>,
    pending_refs: Vec<(ObjectIndex, u32, String)>,
    pending_props: Vec<(ObjectIndex, u32, u32, String)>,
}

impl Compiler<'_> {
    fn compile_node(
        &mut self,
        node: &ProjectNode,
        parent: Option<ObjectIndex>,
    ) -> Result<(), FormatError> {
        if matches!(node.kind, Kind::Unknown(_)) {
            return Ok(());
        }
        if parent.is_some() && matches!(node.kind, Kind::Character(_)) {
            return Err(FormatError::Directory("a Character cannot be nested".into()));
        }

        let mut kind = node.kind.clone();
        let mut local_refs = Vec::new();
        let mut local_props = Vec::new();

        for field in kind.fields() {
            match field.role {
                Role::Reference { .. } => {
                    if let Some(target_id) = node.refs.get(&field.key) {
                        local_refs.push((field.key, target_id.clone()));
                    } else {
                        kind.set(field.key, &Value::VarUint(u64::from(u32::MAX)))?;
                    }
                }
                Role::Accessor {
                    components,
                    dimensions,
                    ..
                } => {
                    if let Some(data) = node.accessors.get(&field.key) {
                        if !components.contains(&data.component)
                            || data.dimensions != u32::from(dimensions)
                        {
                            return Err(FormatError::Directory(format!(
                                "`{}`: expected an accessor of {components:?} x{dimensions}, found {:?} x{}",
                                field.name, data.component, data.dimensions
                            )));
                        }
                        if data.bytes.len() != data.expected_byte_len() {
                            return Err(FormatError::Directory(format!(
                                "`{}`: accessor byte length mismatch",
                                field.name
                            )));
                        }
                        let buffer = &mut self.document.buffer;
                        buffer.resize(buffer.len().next_multiple_of(BUFFER_ALIGN), 0);
                        let byte_offset = u32::try_from(buffer.len())
                            .map_err(|_| FormatError::Directory("buffer exceeds 4 GiB".into()))?;
                        buffer.extend_from_slice(&data.bytes);
                        let accessor_index = self.document.objects.len() as ObjectIndex;
                        self.document.objects.push(Object {
                            name: String::new(),
                            parent: Some(0),
                            kind: Kind::Accessor(Accessor {
                                byte_offset,
                                count: data.count,
                                component: data.component,
                                dimensions: data.dimensions,
                            }),
                        });
                        kind.set(field.key, &Value::VarUint(u64::from(accessor_index)))?;
                    } else {
                        kind.set(field.key, &Value::VarUint(u64::from(u32::MAX)))?;
                    }
                }
                Role::Property { target } => {
                    if let Some(prop_name) = node.properties.get(&field.key) {
                        local_props.push((field.key, target, prop_name.clone()));
                    }
                }
                Role::Plain => {}
            }
        }

        if let Kind::Texture(texture) = &kind {
            let bytes = self.project.textures.get(&texture.source).ok_or_else(|| {
                FormatError::Image(format!("missing texture data for `{}`", texture.source))
            })?;
            let space = self.document.blend_space();
            let decoded = match self.images.get(&texture.source) {
                Some((from, image)) if Arc::ptr_eq(from, bytes) && image.space() == space => {
                    Arc::clone(image)
                }
                _ => {
                    let image = image::load_from_memory(bytes)
                        .map_err(|e| FormatError::Image(format!("{}: {e}", texture.source)))?
                        .to_rgba8();
                    let (width, height) = image.dimensions();
                    Arc::new(Image::new(width, height, image.as_raw(), space))
                }
            };
            self.document.textures.push(Arc::clone(&decoded));
            let entry = (Arc::clone(bytes), decoded);
            self.used.insert(texture.source.clone(), entry);
        }

        let index = self.document.objects.len() as ObjectIndex;
        if !node.id.is_empty() && self.ids.insert(node.id.clone(), index).is_some() {
            return Err(FormatError::Directory(format!(
                "duplicate id `{}`",
                node.id
            )));
        }
        for (key, target) in local_refs {
            self.pending_refs.push((index, key, target));
        }
        for (key, target_key, prop_name) in local_props {
            self.pending_props.push((index, key, target_key, prop_name));
        }
        self.document.objects.push(Object {
            name: node.name.clone(),
            parent,
            kind,
        });

        for child in &node.children {
            self.compile_node(child, Some(index))?;
        }
        Ok(())
    }

    fn resolve(&mut self) -> Result<(), FormatError> {
        for (index, key, id) in std::mem::take(&mut self.pending_refs) {
            let target = *self
                .ids
                .get(&id)
                .ok_or_else(|| FormatError::Directory(format!("unknown id `{id}`")))?;
            self.document.objects[index as usize]
                .kind
                .set(key, &Value::VarUint(u64::from(target)))?;
        }
        for (index, key, target_key, name) in std::mem::take(&mut self.pending_props) {
            let object = &self.document.objects[index as usize];
            let Some(Value::VarUint(target)) = object.kind.get(target_key) else {
                return Err(FormatError::Directory(format!(
                    "property `{name}` has no target reference"
                )));
            };
            let target = self
                .document
                .objects
                .get(target as usize)
                .ok_or_else(|| {
                    FormatError::Directory(format!("property `{name}` has an invalid target"))
                })?
                .kind
                .clone();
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
                FormatError::Directory(format!(
                    "a {} has no animatable property `{name}`",
                    target.type_name()
                ))
            })?;
            self.document.objects[index as usize]
                .kind
                .set(key, &Value::VarUint(u64::from(property)))?;
        }
        Ok(())
    }
}
