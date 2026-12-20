//! The schema is consistent, and the directory loader rejects what it does not know.

use std::path::Path;

use orie_format::schema::REGISTRY;
use orie_format::{FormatError, Kind, dir};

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

fn load_with(rig_extra: (&str, &str)) -> Result<orie_format::Document, FormatError> {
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
