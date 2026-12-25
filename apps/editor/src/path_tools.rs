//! What the pointer does in the viewport with the tools that reshape and draw:
//! turns presses, moves and releases into the session's edits.

use glam::Vec2;

use crate::session::{EditTool, EditorSession, Figure};

/// A press must move this far on screen, in pixels, to be a drag.
const DRAG_START: f32 = 3.0;

/// Where the pointer is and what is held with it.
#[derive(Clone, Copy, Debug)]
pub struct Pointer {
    /// In character pixels.
    pub at: Vec2,
    /// Screen pixels per character pixel.
    pub zoom: f32,
    pub shift: bool,
    pub alt: bool,
}

/// What a held button is doing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Gesture {
    /// Moving points, a handle or a segment.
    Points,
    /// Selecting the points in a rectangle, by two corners in character pixels.
    Marquee { from: Vec2, to: Vec2, add: bool },
    Pen,
    Figure { figure: Figure, from: Vec2, begun: bool },
}

/// Presses the button. None if the tool is not one of these.
pub fn press(session: &mut EditorSession, pointer: Pointer) -> Option<Gesture> {
    let Pointer { at, zoom, shift, .. } = pointer;
    let figure = |figure| Gesture::Figure {
        figure,
        from: at,
        begun: false,
    };
    let gesture = match session.tool() {
        EditTool::Reshape => {
            session.begin_gesture();
            if session.press_points(at, zoom, shift) {
                Gesture::Points
            } else {
                Gesture::Marquee {
                    from: at,
                    to: at,
                    add: shift,
                }
            }
        }
        EditTool::Pen => {
            session.begin_gesture();
            session.press_pen(at, zoom, shift);
            Gesture::Pen
        }
        EditTool::Rectangle => figure(Figure::Rectangle),
        EditTool::Ellipse => figure(Figure::Ellipse),
        EditTool::Select | EditTool::PinPaint => return None,
    };
    Some(gesture)
}

/// Moves the pointer with the button held. Whether the character changed.
pub fn drag(session: &mut EditorSession, gesture: &mut Gesture, pointer: Pointer) -> bool {
    let Pointer {
        at,
        zoom,
        shift,
        alt,
    } = pointer;
    match gesture {
        Gesture::Points => session.drag_points(at, alt),
        Gesture::Marquee { to, .. } => {
            *to = at;
            false
        }
        Gesture::Pen => session.drag_pen(at, zoom, shift),
        Gesture::Figure {
            figure,
            from,
            begun,
        } => {
            if !*begun {
                if from.distance(at) * zoom < DRAG_START {
                    return false;
                }
                session.begin_gesture();
                *begun = true;
            }
            session.draw_figure(*figure, *from, at, shift)
        }
    }
}

/// Lets the button go.
pub fn release(session: &mut EditorSession, gesture: Gesture) {
    match gesture {
        // A click on nothing selects nothing.
        Gesture::Marquee { from, to, add } => session.select_points_in(from, to, add),
        Gesture::Pen => session.release_pen(),
        Gesture::Points | Gesture::Figure { .. } => {}
    }
    session.end_gesture();
}

#[cfg(test)]
mod tests {
    use phane_format::{AccessorData, Kind, Project, ProjectNode, Shape, Skin, SkinBone};

    use super::*;
    use crate::session::{Element, ShapeStyle};

    /// A press, moves and a release with one tool.
    struct Hand {
        session: EditorSession,
        zoom: f32,
        shift: bool,
        alt: bool,
    }

    impl Hand {
        fn new(session: EditorSession) -> Self {
            Self {
                session,
                zoom: 1.0,
                shift: false,
                alt: false,
            }
        }

        fn drag(&mut self, points: &[[f32; 2]]) {
            let pointer = |at: [f32; 2]| Pointer {
                at: at.into(),
                zoom: self.zoom,
                shift: self.shift,
                alt: self.alt,
            };
            let mut gesture = press(&mut self.session, pointer(points[0])).unwrap();
            for at in &points[1..] {
                drag(&mut self.session, &mut gesture, pointer(*at));
            }
            release(&mut self.session, gesture);
        }

        fn click(&mut self, at: [f32; 2]) {
            self.drag(&[at]);
        }

        fn shapes(&self) -> Vec<&ProjectNode> {
            fn collect<'a>(node: &'a ProjectNode, out: &mut Vec<&'a ProjectNode>) {
                if matches!(node.kind, Kind::Shape(_)) {
                    out.push(node);
                }
                node.children.iter().for_each(|c| collect(c, out));
            }
            let mut out = Vec::new();
            collect(&self.session.project().rig, &mut out);
            out
        }

        /// The outline in character pixels.
        fn outline(&self) -> laminis_render::Path {
            self.session.edit_overlay().outline.unwrap().path
        }

        fn has_point(&self, at: [f32; 2]) -> bool {
            let near = |p: &Vec2| p.distance(at.into()) < 0.01;
            self.outline().points().iter().any(near)
        }
    }

    fn blank(tool: EditTool) -> Hand {
        let mut session = EditorSession::new_blank();
        session.set_tool(tool);
        Hand::new(session)
    }

    /// A 100 x 80 rectangle at (100, 100), the Reshape tool in hand.
    fn rectangle() -> Hand {
        let mut hand = blank(EditTool::Rectangle);
        hand.drag(&[[100.0, 100.0], [150.0, 120.0], [200.0, 180.0]]);
        hand.session.set_tool(EditTool::Reshape);
        hand
    }

    #[test]
    fn a_figure_is_one_undo_step() {
        let mut hand = rectangle();
        assert_eq!(hand.shapes().len(), 1);
        assert_eq!(hand.outline().points().len(), 4);
        assert!(hand.has_point([100.0, 100.0]) && hand.has_point([200.0, 180.0]));
        hand.session.compile_runtime().unwrap();
        assert!(hand.session.undo());
        assert!(hand.shapes().is_empty());
        assert!(!hand.session.can_undo());

        let mut hand = blank(EditTool::Ellipse);
        hand.click([50.0, 50.0]);
        assert!(hand.shapes().is_empty(), "a click draws nothing");
        hand.shift = true;
        hand.drag(&[[50.0, 50.0], [90.0, 70.0]]);
        assert!(hand.has_point([90.0, 70.0]) && hand.has_point([70.0, 90.0]), "a circle");
    }

    #[test]
    fn new_shapes_go_over_and_beside_each_other() {
        let mut hand = rectangle();
        hand.session.set_tool(EditTool::Ellipse);
        hand.drag(&[[10.0, 10.0], [40.0, 40.0]]);
        let root = &hand.session.project().rig;
        let orders: Vec<_> = root.children.iter().map(|c| c.kind.draw().unwrap().draw_order).collect();
        assert_eq!(orders, [0, 1]);
        // Selecting the first one draws into it.
        hand.session.select_row(1);
        hand.drag(&[[110.0, 110.0], [140.0, 140.0]]);
        assert_eq!(hand.session.project().rig.children[0].children.len(), 1);
        assert!(hand.has_point([140.0, 125.0]), "where it was drawn");
    }

    #[test]
    fn the_pen_draws_corners_and_curves_and_closes() {
        let mut hand = blank(EditTool::Pen);
        hand.click([100.0, 100.0]);
        hand.click([200.0, 100.0]);
        hand.drag(&[[200.0, 200.0], [180.0, 220.0], [160.0, 200.0]]);
        assert!(hand.session.pen_is_drawing());
        assert!(hand.session.pen_preview(Vec2::ZERO, false).is_some());
        assert!(hand.has_point([240.0, 200.0]), "the handle back mirrors the drag");
        hand.click([104.0, 97.0]);
        assert!(!hand.session.pen_is_drawing(), "closed");
        assert_eq!(hand.shapes().len(), 1);
        assert_eq!(hand.shapes()[0].get_path().unwrap().verbs().len(), 5);
        // Each click is a step.
        for _ in 0..4 {
            assert!(hand.session.undo());
        }
        assert!(hand.shapes().is_empty() && !hand.session.can_undo());
    }

    #[test]
    fn the_pen_snaps_stops_and_goes_on() {
        let mut hand = blank(EditTool::Pen);
        hand.click([100.0, 100.0]);
        assert!(hand.session.finish_pen());
        assert!(hand.shapes().is_empty(), "one point is no path");
        assert!(!hand.session.can_undo());

        hand.click([100.0, 100.0]);
        hand.shift = true;
        hand.click([160.0, 104.0]);
        assert!(hand.has_point([160.0, 100.0]), "straight");
        hand.shift = false;
        hand.session.finish_pen();
        assert_eq!(hand.shapes().len(), 1);
        // From its start.
        hand.click([100.0, 100.0]);
        hand.click([100.0, 50.0]);
        assert_eq!(hand.shapes().len(), 1);
        assert_eq!(hand.outline().points().last().unwrap().round(), Vec2::new(100.0, 50.0));
        // Undoing lets the pen go on from the point before.
        hand.session.undo();
        assert!(hand.session.pen_is_drawing());
        // Another selection ends it.
        hand.session.select_row(0);
        assert!(!hand.session.pen_is_drawing());
    }

    #[test]
    fn anchors_move_with_their_handles_as_one_step() {
        let mut hand = blank(EditTool::Ellipse);
        hand.drag(&[[100.0, 100.0], [200.0, 200.0]]);
        hand.session.set_tool(EditTool::Reshape);
        let steps = |hand: &mut Hand| {
            let mut count = 0;
            while hand.session.undo() {
                count += 1;
            }
            count
        };
        // The rightmost anchor, which the path starts and ends at.
        hand.drag(&[[200.0, 150.0], [210.0, 150.0], [230.0, 160.0]]);
        let points = hand.outline().points().to_vec();
        assert_eq!(points[0], points[12]);
        assert!((points[0] - Vec2::new(230.0, 160.0)).length() < 0.01);
        assert!((points[1] - points[11]).x.abs() < 0.01, "both handles came along");
        // Its lower handle now shows; the opposite one keeps in line.
        let handle = points[1];
        hand.drag(&[handle.to_array(), [240.0, handle.y]]);
        let points = hand.outline().points().to_vec();
        let (a, b) = (points[1] - points[0], points[11] - points[0]);
        assert!(a.perp_dot(b).abs() < 0.5 && a.dot(b) < 0.0);
        // Alt breaks them.
        hand.alt = true;
        let handle = points[1];
        hand.drag(&[handle.to_array(), [270.0, handle.y]]);
        assert_eq!(hand.outline().points()[11], points[11]);
        assert_eq!(steps(&mut hand), 4);
    }

    #[test]
    fn segments_points_and_marquees() {
        let mut hand = rectangle();
        hand.drag(&[[150.0, 100.0], [150.0, 90.0]]);
        assert!(hand.has_point([100.0, 90.0]) && hand.has_point([200.0, 90.0]));
        hand.drag(&[[50.0, 150.0], [150.0, 250.0]]);
        assert_eq!(hand.session.selected_points().len(), 1);
        hand.shift = true;
        hand.click([200.0, 180.0]);
        assert_eq!(hand.session.selected_points().len(), 2);
        hand.shift = false;
        hand.click([150.0, 20.0]);
        assert!(hand.session.selected_points().is_empty());

        assert!(hand.session.double_click_points(Vec2::new(150.0, 180.0), 1.0));
        assert_eq!(hand.outline().points().len(), 5);
        assert_eq!(hand.session.selected_points().len(), 1, "the new one");
        assert!(hand.session.double_click_points(Vec2::new(150.0, 180.0), 1.0));
        assert_eq!(hand.session.edit_overlay().outline.unwrap().handles.len(), 2);
        assert!(hand.session.delete_points());
        assert_eq!(hand.outline().points().len(), 4);
        hand.drag(&[[0.0, 0.0], [300.0, 300.0]]);
        assert!(!hand.session.delete_points(), "a path keeps two points");
        assert!(hand.session.status_is_error());
        hand.session.compile_runtime().unwrap();
    }

    #[test]
    fn deforming_keys_follow_a_point_that_is_added() {
        let mut hand = rectangle();
        hand.session.create_animation();
        hand.session.set_playhead(0.5);
        hand.session.set_deform_mode(true);
        hand.drag(&[[150.0, 100.0], [150.0, 60.0]]);
        assert!(hand.has_point([100.0, 60.0]), "shown where it was dragged");
        let rest = hand.shapes()[0].get_path().unwrap();
        assert_eq!(rest.points()[0], Vec2::new(-50.0, -40.0), "the shape itself stays");

        hand.session.double_click_points(Vec2::new(150.0, 60.0), 1.0);
        assert!(hand.has_point([150.0, 60.0]), "on the moved edge");
        assert_eq!(hand.shapes()[0].get_path().unwrap().points()[1], Vec2::new(0.0, -40.0));
        hand.session.compile_runtime().unwrap();
    }

    #[test]
    fn bone_weights_follow_a_point_that_is_added() {
        let hand = rectangle();
        let id = hand.shapes()[0].id.clone();
        let mut project: Project = hand.session.project().clone();
        for bone in ["left", "right"] {
            let kind = Kind::Bone(phane_format::Bone::default());
            project.rig.children.push(ProjectNode::new(bone, bone, kind));
        }
        let mut skin = ProjectNode::new("", "", Kind::Skin(Skin::default()));
        let weights = [[255, 0, 0, 0], [0, 255, 0, 0], [0, 255, 0, 0], [255, 0, 0, 0]];
        let bones = AccessorData::from_u8x4("a.bin", &[[0, 1, 0, 0]; 4], false);
        skin.set_accessor(Skin::KEY_BONE_INDICES, bones);
        skin.set_accessor(Skin::KEY_WEIGHTS, AccessorData::from_u8x4("a.bin", &weights, true));
        for bone in ["left", "right"] {
            let mut of = ProjectNode::new("", "", Kind::SkinBone(SkinBone::default()));
            of.set_ref(SkinBone::KEY_BONE, bone);
            skin.children.push(of);
        }
        project.find_mut(&id).unwrap().children.push(skin);
        let root = std::env::temp_dir().join(format!("phane-path-tools-{}", std::process::id()));
        project.save(&root).unwrap();
        let mut hand = Hand::new(EditorSession::open(&root).unwrap());
        std::fs::remove_dir_all(&root).unwrap();
        hand.session.select_row(1);
        hand.session.set_tool(EditTool::Reshape);

        assert!(hand.session.double_click_points(Vec2::new(125.0, 100.0), 1.0));
        let skin = &hand.shapes()[0].children[0];
        let (bones, weights) = (
            skin.get_accessor(Skin::KEY_BONE_INDICES).unwrap().as_u8x4(),
            skin.get_accessor(Skin::KEY_WEIGHTS).unwrap().as_u8x4(),
        );
        assert_eq!((bones.len(), weights.len()), (5, 5));
        assert_eq!((bones[1][0], bones[1][1]), (0, 1));
        assert!(weights[1][0].abs_diff(191) < 3 && weights[1][1].abs_diff(64) < 3, "{weights:?}");
        hand.session.compile_runtime().unwrap();
    }

    fn robot() -> Hand {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/characters/robot");
        let mut session = EditorSession::open(root.as_ref()).unwrap();
        let rows = session.outliner_rows();
        session.select_row(rows.iter().position(|r| r.kind == "Sprite").unwrap());
        session.set_tool(EditTool::Reshape);
        Hand::new(session)
    }

    #[test]
    fn meshes_are_reshaped_by_points_edges_and_faces() {
        let mut hand = robot();
        assert!(hand.session.reshapes_mesh());
        for (element, count) in [(Element::Point, 1), (Element::Edge, 2), (Element::Face, 3)] {
            hand.session.set_element(element);
            let data = hand.session.edit_overlay();
            let corners = [0, 1, 7].map(|n| data.selected_vertices[n].0);
            let at = match element {
                Element::Point => corners[0],
                Element::Edge => (corners[0] + corners[1]) / 2.0,
                Element::Face => (corners[0] + corners[1] + corners[2]) / 3.0,
            };
            hand.drag(&[at.to_array(), (at + Vec2::new(0.0, 6.0)).to_array()]);
            assert_eq!(hand.session.selected_points().len(), count, "{element:?}");
            let moved = hand.session.edit_overlay().selected_vertices;
            let changed = (0..moved.len()).filter(|n| moved[*n].0 != data.selected_vertices[*n].0);
            assert_eq!(changed.count(), count);
            hand.session.compile_runtime().unwrap();
        }
    }

    #[test]
    fn deleting_a_corner_keeps_the_rest_of_the_mesh_in_step() {
        let mut hand = robot();
        let corner = hand.session.edit_overlay().selected_vertices[0].0;
        hand.click(corner.to_array());
        assert!(hand.session.delete_points());
        let mesh = hand.session.edit_overlay();
        assert_eq!(mesh.selected_vertices.len(), 7 * 9 - 1);
        assert!(mesh.selected_vertices.iter().all(|(_, pin)| pin.is_some()));
        hand.session.compile_runtime().unwrap();
        hand.session.set_element(Element::Face);
        hand.drag(&[[-999.0, -999.0], [999.0, 999.0]]);
        assert!(!hand.session.delete_points(), "a mesh keeps a face");
    }

    #[test]
    fn shapes_are_picked_and_keep_the_last_look() {
        let mut hand = rectangle();
        let style = ShapeStyle {
            stroke_width: 7.0,
            ..ShapeStyle::default()
        };
        assert!(hand.session.set_selected_shape_style(style));
        hand.session.set_tool(EditTool::Rectangle);
        hand.drag(&[[300.0, 300.0], [340.0, 340.0]]);
        let widths: Vec<f32> = hand
            .shapes()
            .iter()
            .map(|n| match &n.kind {
                Kind::Shape(Shape { stroke_width, .. }) => *stroke_width,
                _ => 0.0,
            })
            .collect();
        assert_eq!(widths, [7.0, 7.0]);
        let first = hand.session.pick_at(Vec2::new(150.0, 140.0), 1.0);
        assert!(first.is_some() && first != hand.session.pick_at(Vec2::new(320.0, 320.0), 1.0));
        assert_eq!(hand.session.pick_at(Vec2::new(250.0, 250.0), 1.0), None);
    }

    #[test]
    fn a_drawn_shape_bends_with_bones_and_stays_smooth() {
        let mut hand = blank(EditTool::Ellipse);
        // Two bones, one after the other, from the canvas center up.
        hand.session.add_bone();
        hand.session.add_bone();
        hand.session.select_row(0);
        hand.drag(&[[226.0, 130.0], [286.0, 260.0]]);
        // What an animation shows now has no part in the binding.
        hand.session.create_animation();
        hand.session.auto_bind_skin_to_selected().unwrap();

        let file = hand.session.compile_runtime().unwrap();
        let rest = file.instantiate().positions(0).to_vec();
        let mut project = hand.session.project().clone();
        let bones = &project.rig.children;
        let first = bones.iter().find(|c| matches!(c.kind, Kind::Bone(_))).unwrap();
        let tip = &first.children[0];
        let (tip, rotation) = (tip.id.clone(), tip.kind.node().unwrap().rotation);
        // Turned by an animation: the setup pose is what it is bound in.
        let mut turn = ProjectNode::new("turn", "", Kind::Track(phane_format::Track::default()));
        turn.set_ref(phane_format::Track::KEY_TARGET, &tip);
        turn.set_property_name(phane_format::Track::KEY_PROPERTY, "rotation");
        turn.children.push(ProjectNode::new(
            "turn-0",
            "",
            Kind::KeyFloat(phane_format::KeyFloat {
                value: rotation + 1.0,
                ..Default::default()
            }),
        ));
        project.files[0].root.children.push(turn);
        let bent = phane_runtime::File::from_document(project.to_document().unwrap()).unwrap();
        let mut bent = bent.instantiate();
        bent.evaluate_animation(0, 0.0);
        let bent = bent.positions(0);
        let far = rest.iter().zip(bent).map(|(a, b)| a.distance(*b)).fold(0.0, f32::max);
        assert!(far > 10.0, "it bends: {far}");
        // Circle anchors 3, 6 and 9 with a handle on each side.
        for anchor in [3, 6, 9] {
            let (a, b) = (bent[anchor - 1] - bent[anchor], bent[anchor + 1] - bent[anchor]);
            assert!(a.normalize().dot(b.normalize()) < -0.9999, "smooth at {anchor}");
        }
    }

    #[test]
    fn a_shape_clips_and_is_clipped() {
        let mut hand = rectangle();
        let first = hand.shapes()[0].id.clone();
        assert!(hand.session.add_clip_mask_to_selected().is_none(), "nothing to clip to");
        hand.session.set_tool(EditTool::Ellipse);
        hand.drag(&[[180.0, 100.0], [260.0, 180.0]]);
        assert!(hand.session.add_clip_mask_to_selected().is_some());
        let mask = &hand.shapes()[1].children[0];
        assert_eq!(mask.get_ref(phane_format::ClipMask::KEY_SOURCE), Some(first.as_str()));
        let file = hand.session.compile_runtime().unwrap();
        assert!(file.sprites()[1].clip.is_some());
    }

    #[test]
    fn binding_does_not_depend_on_what_is_animated_now() {
        let weights = |move_first: bool| {
            let mut hand = rectangle();
            hand.session.select_row(0);
            hand.session.add_bone();
            hand.session.add_bone();
            hand.session.create_animation();
            let rows = hand.session.outliner_rows();
            hand.session.select_row(rows.iter().position(|r| r.kind == "Shape").unwrap());
            if move_first {
                hand.session.set_auto_key(true);
                assert!(hand.session.translate_selected_by_world_delta(Vec2::new(150.0, 90.0)));
            }
            hand.session.auto_bind_skin_to_selected().unwrap();
            hand.shapes()[0].children[0].get_accessor(Skin::KEY_WEIGHTS).unwrap().as_u8x4()
        };
        assert_eq!(weights(true), weights(false));
    }
}
