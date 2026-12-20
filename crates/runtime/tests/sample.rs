//! The sample robot plays: it breathes, and it sways when its host moves.

use std::path::Path;
use std::sync::Arc;

use glam::Vec2;
use orie_runtime::{Character, File, orie_format};

fn robot() -> Arc<File> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/characters/robot");
    let document = orie_format::dir::load(&root).expect("the sample loads");
    // Go through `.orie` like a host does.
    File::load(&orie_format::orie_file::write(&document).unwrap()).unwrap()
}

/// The top-center vertex of the sample's 6x8 grid (row 0, column 3).
fn top(character: &Character) -> Vec2 {
    character.draw_list().items[0].positions[3]
}

#[test]
fn draws_one_textured_sprite() {
    let file = robot();
    let character = file.instantiate();
    let list = character.draw_list();
    assert_eq!(list.items.len(), 1);
    let sprite = &file.sprites()[list.items[0].sprite];
    assert_eq!(sprite.uvs.len(), list.items[0].positions.len());
    assert_eq!(file.textures().len(), 1);
}

#[test]
fn breathing_stretches_the_body_up() {
    let mut character = robot().instantiate();
    assert!(character.advance(0.0), "the first frame always draws");
    let start = top(&character);
    for _ in 0..96 {
        character.advance(1.0 / 60.0); // 1.6 s: the top of the breath
    }
    assert!(
        top(&character).y < start.y - 3.0,
        "{:?} vs {:?}",
        top(&character),
        start
    );
}

#[test]
fn moving_the_host_sways_the_head() {
    let file = robot();
    let mut character = file.instantiate();
    character.advance(0.0);
    let before = top(&character);
    character.set_host_position(Vec2::new(60.0, 0.0));
    assert!(character.advance(1.0 / 60.0));
    let swayed = top(&character);
    assert!(
        swayed.x < before.x - 2.0,
        "the head lags behind the move: {swayed:?} vs {before:?}"
    );
}

#[test]
fn a_character_at_rest_reports_no_change() {
    let file = robot();
    // Time does not pass: the breath does not change and, with the host
    // still, the soft body stays at rest.
    let mut character = file.instantiate();
    character.advance(0.0);
    let mut still_moving = true;
    for _ in 0..10 {
        still_moving = character.advance(0.0);
    }
    assert!(!still_moving);
}
