//! The schema is consistent, and the directory loader rejects what it does not know.

use std::path::Path;

use phane_format::schema::REGISTRY;
use phane_format::{FormatError, Kind, dir};

#[test]
fn registry_is_consistent() {
    // Building the registry asserts unique type keys, one backing type per
    // property key and unique animatable names.
    assert!(!REGISTRY.types.is_empty());
    let mut names = std::collections::HashSet::new();
    for (type_key, (name, fields)) in &REGISTRY.types {
        assert!(names.insert(*name), "type name `{name}` is used twice");
        assert!(*type_key > 0, "type key 0 terminates objects");
        let mut keys = std::collections::HashSet::new();
        for field in fields {
            assert!(
                field.key > 9,
                "{name}.{}: keys 1 to 9 are shared by every object",
                field.name
            );
            assert!(
                keys.insert(field.key),
                "{name} lists key {} twice",
                field.key
            );
        }
        assert_eq!(Kind::from_type_key(*type_key).type_name(), *name);
    }
}

fn load_with(rig_extra: (&str, &str)) -> Result<phane_format::Document, FormatError> {
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/characters/robot");
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("schema-{}", rig_extra.0));
    let _ = std::fs::remove_dir_all(&tmp);
    copy_dir(&sample, &tmp);
    let rig = std::fs::read_to_string(tmp.join("rig.json")).unwrap();
    std::fs::write(
        tmp.join("rig.json"),
        rig.replacen(rig_extra.0, rig_extra.1, 1),
    )
    .unwrap();
    dir::load(&tmp)
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn unknown_property_is_an_error() {
    match load_with(("\"stiffness\"", "\"stifness\"")) {
        Err(FormatError::Directory(message)) => {
            assert!(message.contains("no property"), "{message}")
        }
        other => panic!("expected an unknown-property error, got {other:?}"),
    }
}

#[test]
fn unknown_type_is_an_error() {
    match load_with(("\"type\": \"SoftBody\"", "\"type\": \"SoftBodyy\"")) {
        Err(FormatError::Directory(message)) => {
            assert!(message.contains("unknown type"), "{message}")
        }
        other => panic!("expected an unknown-type error, got {other:?}"),
    }
}

#[test]
fn a_key_without_an_id_is_refused_by_both_loaders() {
    let root = std::env::temp_dir().join(format!("phane-key-id-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let write = |name: &str, json: &str| std::fs::write(root.join(name), json).unwrap();
    write(
        "phane.json",
        r#"{ "format": 2, "name": "t", "rig": "rig.json", "files": ["a.json"] }"#,
    );
    write(
        "rig.json",
        r#"{ "type": "Character", "children": [{ "type": "Node", "id": "n" }] }"#,
    );
    let animation = |key_id: &str| {
        format!(
            r#"{{ "type": "Animation", "children": [{{ "type": "Track", "id": "t", "target": "n",
                 "property": "x", "children": [{{ "type": "KeyFloat"{key_id}, "value": 1.0 }}] }}] }}"#
        )
    };
    write("a.json", &animation(""));
    for error in [
        phane_format::dir::load(&root).unwrap_err(),
        phane_format::dir::load_project(&root).unwrap_err(),
    ] {
        assert!(error.to_string().contains("a KeyFloat needs an `id`"), "{error}");
    }
    write("a.json", &animation(r#", "id": "k""#));
    assert!(phane_format::dir::load(&root).is_ok());
    std::fs::remove_dir_all(&root).unwrap();
}
