//! The test face: inputs, transitions with delays, crossfades, blends, events.

use std::path::Path;
use std::sync::Arc;

use glam::Vec2;
use orie_runtime::{Character, File, InputError, InputKind, orie_format};

fn face() -> Arc<File> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/characters/face");
    let document = orie_format::dir::load(&root).expect("the test face loads");
    File::load(&orie_format::orie_file::write(&document).unwrap()).unwrap()
}

/// The center of a sprite's vertices and its size.
fn sprite(character: &Character, name: &str) -> (Vec2, Vec2) {
    let list = character.draw_list();
    let item = list
        .items
        .iter()
        .find(|i| list.file.sprites()[i.sprite].name == name)
        .expect("sprite exists");
    let (min, max) = item
        .positions
        .iter()
        .fold((Vec2::MAX, Vec2::MIN), |(lo, hi), p| {
            (lo.min(*p), hi.max(*p))
        });
    ((min + max) / 2.0, max - min)
}

fn run(character: &mut Character, seconds: f32) {
    for _ in 0..(seconds * 60.0).round() as usize {
        character.advance(1.0 / 60.0);
    }
}

#[test]
fn lists_its_contract() {
    let file = face();
    let inputs: Vec<_> = file.inputs().collect();
    assert_eq!(inputs[0], ("happy", InputKind::Bool { default: false }));
    assert_eq!(inputs[1], ("jump", InputKind::Trigger));
    assert!(matches!(
        inputs[2],
        (
            "look_x",
            InputKind::Number {
                min: -1.0,
                max: 1.0,
                ..
            }
        )
    ));
    assert_eq!(&*file.events()[0].name, "landed");
}

#[test]
fn inputs_are_checked_and_clamped() {
    let mut c = face().instantiate();
    c.set_number("look_x", 5.0).unwrap();
    assert_eq!(c.number("look_x").unwrap(), 1.0);
    assert_eq!(
        c.set_bool("look_x", true),
        Err(InputError::WrongKind("look_x".into()))
    );
    assert_eq!(c.fire("nope"), Err(InputError::Unknown("nope".into())));
}

#[test]
fn blinks_at_random_intervals() {
    let mut c = face().instantiate();
    c.set_seed(7);
    c.advance(0.0);
    let open = sprite(&c, "white_l").1.y;
    let mut closed_at = Vec::new();
    let mut was_closed = false;
    for frame in 0..(20 * 60) {
        c.advance(1.0 / 60.0);
        let closed = sprite(&c, "white_l").1.y < open * 0.5;
        if closed && !was_closed {
            closed_at.push(frame as f32 / 60.0);
        }
        was_closed = closed;
    }
    assert!(closed_at.len() >= 3, "blinked at {closed_at:?}");
    for pair in closed_at.windows(2) {
        let gap = pair[1] - pair[0];
        assert!(
            (1.9..5.5).contains(&gap),
            "blinks {gap} s apart: {closed_at:?}"
        );
    }
}

#[test]
fn happy_crossfades_to_a_smile_and_back() {
    let mut c = face().instantiate();
    c.advance(0.0);
    // Width: breathing scales the torso (and the mouth with it) vertically only.
    let neutral = sprite(&c, "mouth").1.x;
    c.set_bool("happy", true).unwrap();
    run(&mut c, 0.1);
    let halfway = sprite(&c, "mouth").1.x;
    run(&mut c, 0.3);
    let smiling = sprite(&c, "mouth").1.x;
    assert!(
        neutral < halfway && halfway < smiling,
        "{neutral} {halfway} {smiling}"
    );
    c.set_bool("happy", false).unwrap();
    run(&mut c, 0.4);
    assert!((sprite(&c, "mouth").1.x - neutral).abs() < 0.01);
}

#[test]
fn jump_rises_lands_and_reports_it_once() {
    let mut c = face().instantiate();
    c.advance(0.0);
    let ground = sprite(&c, "mouth").0.y;
    c.fire("jump").unwrap();
    run(&mut c, 0.3);
    assert!(sprite(&c, "mouth").0.y < ground - 30.0, "in the air");
    assert!(c.drain_events().is_empty());
    run(&mut c, 0.5);
    // Within what breathing moves the mouth.
    assert!((sprite(&c, "mouth").0.y - ground).abs() < 2.5, "landed");
    let events = c.drain_events();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(&*events[0].name, "landed");
    run(&mut c, 1.0);
    assert!(
        c.drain_events().is_empty(),
        "no second landing without a jump"
    );
}

#[test]
fn gaze_follows_the_look_inputs() {
    let mut c = face().instantiate();
    c.advance(0.0);
    let center = sprite(&c, "pupil_l").0;
    c.set_number("look_x", 1.0).unwrap();
    c.set_number("look_y", -1.0).unwrap();
    c.advance(1.0 / 60.0);
    let corner = sprite(&c, "pupil_l").0;
    // Right and up blend half each (the corner is outside the points'
    // diamond): about 5 px right and 4.5 px up, less what the pointer
    // follower (no pointer: back to rest) pulls back in one frame.
    assert!(
        corner.x > center.x + 3.0 && corner.y < center.y - 2.0,
        "{center} -> {corner}"
    );
    c.set_number("look_x", 1.0).unwrap();
    c.set_number("look_y", 0.0).unwrap();
    c.advance(1.0 / 60.0);
    let right = sprite(&c, "pupil_l").0;
    c.set_number("look_x", 0.5).unwrap();
    c.advance(1.0 / 60.0);
    let half = sprite(&c, "pupil_l").0;
    assert!(
        (half.x - (center.x + right.x) / 2.0).abs() < 0.5,
        "halfway to the right point: {center} {half} {right}"
    );
}

/// A sprite's vertex positions.
fn vertices(character: &Character, name: &str) -> Vec<Vec2> {
    let list = character.draw_list();
    let item = list
        .items
        .iter()
        .find(|i| list.file.sprites()[i.sprite].name == name)
        .expect("sprite exists");
    item.positions.to_vec()
}

#[test]
fn lean_bends_the_skinned_body_and_carries_the_head() {
    // Compare settled poses: the body is a soft body, which only moves as time passes.
    let mut c = face().instantiate();
    run(&mut c, 1.0);
    let body = vertices(&c, "body");
    let eye = sprite(&c, "white_l").0;
    c.set_number("lean", 1.0).unwrap();
    run(&mut c, 1.0);
    let bent = vertices(&c, "body");
    // The 6x6 grid: row 0 is the top of the head, row 6 the feet.
    let (top, feet) = (3, 6 * 7 + 3);
    assert!(
        bent[top].x > body[top].x + 10.0,
        "the top bends right: {} -> {}",
        body[top],
        bent[top]
    );
    assert!(
        (bent[feet] - body[feet]).length() < 0.01,
        "the feet stay: {} -> {}",
        body[feet],
        bent[feet]
    );
    assert!(
        sprite(&c, "white_l").0.x > eye.x + 5.0,
        "the eyes ride on the head bone"
    );
}

#[test]
fn smile_raises_the_mouth_corners() {
    let mut c = face().instantiate();
    c.advance(0.0);
    let neutral = vertices(&c, "mouth");
    c.set_bool("happy", true).unwrap();
    run(&mut c, 0.5);
    let smiling = vertices(&c, "mouth");
    // The 4x1 grid: vertex 0 is the left corner of the top row, 2 its middle.
    let rise = |v: &[Vec2]| v[2].y - v[0].y;
    assert!(
        rise(&smiling) > rise(&neutral) + 4.0,
        "corners up relative to the middle"
    );
}

/// The head bone's origin in character pixels: the face's center.
const FACE: Vec2 = Vec2::new(110.0, 170.0);
const OUTSIDE: Vec2 = Vec2::new(2.0, 2.0);

#[test]
fn hit_test_finds_the_face() {
    let mut c = face().instantiate();
    c.advance(0.0);
    assert_eq!(c.hit_test(FACE), Some("face"));
    assert_eq!(c.hit_test(OUTSIDE), None);
}

#[test]
fn hovering_the_face_makes_it_happy() {
    let mut c = face().instantiate();
    c.advance(0.0);
    c.pointer_move(FACE);
    assert!(c.boolean("happy").unwrap());
    c.pointer_move(OUTSIDE);
    assert!(!c.boolean("happy").unwrap());
}

#[test]
fn clicking_the_face_jumps_and_pokes() {
    let mut c = face().instantiate();
    c.advance(0.0);
    let ground = sprite(&c, "mouth").0.y;
    c.pointer_down(FACE);
    assert_eq!(
        c.drain_events()
            .iter()
            .map(|e| &*e.name)
            .collect::<Vec<_>>(),
        ["poked"]
    );
    c.pointer_up(FACE);
    run(&mut c, 0.3);
    assert!(
        sprite(&c, "mouth").0.y < ground - 30.0,
        "the click made it jump"
    );

    // A press dragged off the face before release is not a click.
    let mut c = face().instantiate();
    c.advance(0.0);
    c.pointer_down(FACE);
    c.pointer_up(OUTSIDE);
    run(&mut c, 0.3);
    assert!((sprite(&c, "mouth").0.y - ground).abs() < 3.0, "no jump");
}

#[test]
fn gaze_follows_the_pointer_and_returns() {
    let mut c = face().instantiate();
    c.advance(0.0);
    c.pointer_move(FACE + Vec2::new(400.0, 0.0));
    run(&mut c, 1.0);
    assert!(
        c.number("look_x").unwrap() > 0.99,
        "{}",
        c.number("look_x").unwrap()
    );
    assert!(c.number("look_y").unwrap().abs() < 0.2);
    c.pointer_exit();
    run(&mut c, 1.0);
    assert!(c.number("look_x").unwrap().abs() < 0.01);
}
