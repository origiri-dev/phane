//! The sample robot directory loads, and survives `.orie` export and read back.

use std::path::Path;

use orie_format::{FormatError, Kind, dir, orie_file};

fn sample() -> orie_format::Document {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/characters/robot");
    dir::load(&root).expect("the sample loads")
}

#[test]
fn sample_round_trips_through_orie() {
    let document = sample();
    assert!(matches!(document.objects[0].kind, Kind::Character(_)));
    assert_eq!(document.textures.len(), 1);
    let bytes = orie_file::write(&document).unwrap();
    assert_eq!(
        orie_file::read(&bytes).unwrap(),
        document.without_editor_data()
    );
}

#[test]
fn rejects_another_major_version() {
    let mut bytes = orie_file::write(&sample()).unwrap();
    bytes[4..6].copy_from_slice(&(orie_file::MAJOR + 1).to_le_bytes());
    assert_eq!(
        orie_file::read(&bytes),
        Err(FormatError::UnsupportedVersion {
            major: orie_file::MAJOR + 1
        })
    );
}

#[test]
fn rejects_truncation_anywhere() {
    let bytes = orie_file::write(&sample()).unwrap();
    for len in (0..bytes.len()).step_by(97) {
        assert!(
            orie_file::read(&bytes[..len]).is_err(),
            "truncated at {len}"
        );
    }
}

#[test]
fn validation_catches_a_broken_reference() {
    let mut document = sample();
    for object in &mut document.objects {
        if let Kind::Sprite(sprite) = &mut object.kind {
            sprite.texture = 0; // the Character, not a Texture
        }
    }
    assert!(matches!(
        document.validate(),
        Err(FormatError::Invalid { .. })
    ));
}
