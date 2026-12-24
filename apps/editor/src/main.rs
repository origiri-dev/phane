#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod camera2d;
mod interactions;
mod guides;
mod path_tools;
mod session;
mod settings;
mod shortcut_editor;
mod timeline;
mod timeline_ui;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use glam::{Affine2, Vec2};
use orie_editor_shell::{
    AppSettings, HexColor, InputRow, MainWindow, MenuIcons, ShapeLook, ToggleItem, TreeNode, TreePlace, check_preview, main_menus, picker_menu_entries, relayout_panes,
};
use orie_format::{
    BlendMode, BlendSpace, Color, ConditionOp, FillRule, FollowWhen, HitShape, LayerBlend,
    LoopMode, PointerEvent, StrokeCap, StrokeJoin,
};
use laminis_render::{PixelFormat, Precision, Samples};
use laminis_render_wgpu::Renderer;
use orie_runtime::{Character, File, InputKind};
use orie_shell_state::{AppPaths, Keymap, OrieAction, PaneState, Settings};
use origiri_shortcuts::Modifiers;
use origiri_viewport::ViewportBridge;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use camera2d::Camera2D;
use guides::{BACKGROUND, GuideState, Guides};
use path_tools::{Gesture, Pointer};
use session::{EditTool, EditorMode, EditorSession, Element, Place, ShapeStyle};

const EVENT_LOG_LIMIT: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq)]
enum DragAction {
    Pan { last: Vec2 },
    MoveNode { last_char: Vec2 },
    BoneTip,
    Tool(Gesture),
    PinPaint { invert: bool },
    PreviewHost { start_screen: Vec2, base_offset: Vec2 },
}

struct RuntimeState {
    file: Arc<File>,
    character: Character,
    /// Visual/host drag offset in character pixels while in Preview mode.
    preview_offset: Vec2,
}

struct EditorAppState {
    session: EditorSession,
    /// The timeline was used last, so Delete acts on its keys rather than on
    /// the selected node.
    timeline_active: bool,
    camera: Camera2D,
    viewport_size: Vec2,
    fit_pending: bool,
    drag: Option<DragAction>,
    hover_screen: Option<Vec2>,
    /// Whether Shift was held when the pointer last did something.
    shift: bool,
    runtime: Option<RuntimeState>,
    /// The session's revision the runtime was last built from.
    built: u64,
}

impl EditorAppState {
    fn new(session: EditorSession) -> Self {
        let mut state = Self {
            session,
            timeline_active: false,
            camera: Camera2D::default(),
            viewport_size: Vec2::new(900.0, 720.0),
            fit_pending: true,
            drag: None,
            hover_screen: None,
            shift: false,
            runtime: None,
            built: 0,
        };
        state.rebuild_runtime();
        state
    }

    fn rebuild_runtime(&mut self) {
        self.built = self.session.revision();
        match self.session.compile_runtime() {
            Ok(file) => {
                let character = file.instantiate();
                self.runtime = Some(RuntimeState {
                    file,
                    character,
                    preview_offset: Vec2::ZERO,
                });
            }
            Err(err) => {
                self.session.set_error(format!("Compile error: {err:#}"));
            }
        }
    }

    /// Rebuilds after edits that say themselves whether they changed anything.
    fn rebuild_if_changed(&mut self) {
        if self.built != self.session.revision() {
            self.rebuild_runtime();
        }
    }

    fn reset_preview_instance(&mut self) {
        if let Some(rt) = &mut self.runtime {
            rt.character = rt.file.instantiate();
            rt.preview_offset = Vec2::ZERO;
        }
    }

    fn fit_view(&mut self) {
        let canvas = self.session.canvas_size();
        self.camera.fit_canvas(canvas, self.viewport_size);
        self.fit_pending = false;
    }

    fn character_transform(&self) -> Affine2 {
        let base = self.camera.character_to_viewport(self.viewport_size);
        if self.session.mode() == EditorMode::Preview
            && let Some(rt) = &self.runtime
        {
            base * Affine2::from_translation(rt.preview_offset)
        } else {
            base
        }
    }
}

struct ViewportGpu {
    renderer: Renderer,
    bridge: ViewportBridge,
}

fn mode_id(mode: EditorMode) -> &'static str {
    match mode {
        EditorMode::Edit => "edit",
        EditorMode::Preview => "preview",
    }
}

fn tool_by_id(id: &str) -> EditTool {
    let tool = EditTool::ALL.iter().find(|t| t.id() == id);
    tool.copied().unwrap_or(EditTool::Select)
}

const ELEMENTS: [(Element, &str); 3] = [
    (Element::Point, "point"),
    (Element::Edge, "edge"),
    (Element::Face, "face"),
];

fn to_slint_color(Color([r, g, b, a]): Color) -> slint::Color {
    slint::Color::from_argb_u8(a, r, g, b)
}

fn from_slint_color(color: slint::Color) -> Color {
    Color([color.red(), color.green(), color.blue(), color.alpha()])
}

fn to_shape_look(style: &ShapeStyle) -> ShapeLook {
    // What is switched off is stored transparent, but has a color still.
    let shown = |Color([r, g, b, a])| {
        let alpha = if a > 0 { a } else { 255 };
        to_slint_color(Color([r, g, b, alpha]))
    };
    ShapeLook {
        fills: style.fill.0[3] > 0,
        fill: shown(style.fill),
        fill_rule: style.fill_rule as i32,
        strokes: style.stroke.0[3] > 0,
        stroke: shown(style.stroke),
        stroke_width: style.stroke_width,
        stroke_cap: style.stroke_cap as i32,
        stroke_join: style.stroke_join as i32,
    }
}

fn from_shape_look(look: &ShapeLook) -> ShapeStyle {
    let color = |on: bool, color: slint::Color| {
        let Color([r, g, b, a]) = from_slint_color(color);
        Color([r, g, b, if on { a } else { 0 }])
    };
    ShapeStyle {
        fill: color(look.fills, look.fill),
        fill_rule: match look.fill_rule {
            1 => FillRule::EvenOdd,
            _ => FillRule::NonZero,
        },
        stroke: color(look.strokes, look.stroke),
        stroke_width: look.stroke_width,
        stroke_cap: match look.stroke_cap {
            1 => StrokeCap::Round,
            2 => StrokeCap::Square,
            _ => StrokeCap::Butt,
        },
        stroke_join: match look.stroke_join {
            1 => StrokeJoin::Round,
            2 => StrokeJoin::Bevel,
            _ => StrokeJoin::Miter,
        },
    }
}

fn blend_to_int(mode: BlendMode) -> i32 {
    mode.index() as i32
}

fn int_to_blend(v: i32) -> BlendMode {
    usize::try_from(v)
        .ok()
        .and_then(|index| BlendMode::ALL.get(index).copied())
        .unwrap_or_default()
}

fn loop_to_int(mode: LoopMode) -> i32 {
    match mode {
        LoopMode::Once => 0,
        LoopMode::Loop => 1,
        LoopMode::PingPong => 2,
    }
}

fn int_to_loop(v: i32) -> LoopMode {
    match v {
        0 => LoopMode::Once,
        2 => LoopMode::PingPong,
        _ => LoopMode::Loop,
    }
}

fn layer_blend_id(b: LayerBlend) -> &'static str {
    match b {
        LayerBlend::Override => "override",
        LayerBlend::Additive => "additive",
    }
}

fn layer_blend_by_id(id: &str) -> LayerBlend {
    if id == "additive" {
        LayerBlend::Additive
    } else {
        LayerBlend::Override
    }
}

fn cond_op_to_int(op: ConditionOp) -> i32 {
    match op {
        ConditionOp::Eq => 0,
        ConditionOp::Ne => 1,
        ConditionOp::Lt => 2,
        ConditionOp::Le => 3,
        ConditionOp::Gt => 4,
        ConditionOp::Ge => 5,
        ConditionOp::Triggered => 6,
    }
}

fn int_to_cond_op(v: i32) -> ConditionOp {
    match v {
        1 => ConditionOp::Ne,
        2 => ConditionOp::Lt,
        3 => ConditionOp::Le,
        4 => ConditionOp::Gt,
        5 => ConditionOp::Ge,
        6 => ConditionOp::Triggered,
        _ => ConditionOp::Eq,
    }
}

fn hit_shape_id(s: HitShape) -> &'static str {
    match s {
        HitShape::Polygon => "polygon",
        HitShape::Mesh => "mesh",
    }
}

fn hit_shape_by_id(id: &str) -> HitShape {
    if id == "mesh" {
        HitShape::Mesh
    } else {
        HitShape::Polygon
    }
}

fn pointer_event_to_int(e: PointerEvent) -> i32 {
    match e {
        PointerEvent::Enter => 0,
        PointerEvent::Exit => 1,
        PointerEvent::Down => 2,
        PointerEvent::Up => 3,
        PointerEvent::Click => 4,
    }
}

fn int_to_pointer_event(v: i32) -> PointerEvent {
    match v {
        0 => PointerEvent::Enter,
        1 => PointerEvent::Exit,
        2 => PointerEvent::Down,
        3 => PointerEvent::Up,
        _ => PointerEvent::Click,
    }
}

fn follow_when_to_int(f: FollowWhen) -> i32 {
    match f {
        FollowWhen::Always => 0,
        FollowWhen::Hover => 1,
        FollowWhen::Pressed => 2,
    }
}

fn int_to_follow_when(v: i32) -> FollowWhen {
    match v {
        1 => FollowWhen::Hover,
        2 => FollowWhen::Pressed,
        _ => FollowWhen::Always,
    }
}

fn tree_place(place: TreePlace) -> Place {
    match place {
        TreePlace::Before => Place::Before,
        TreePlace::Inside => Place::Inside,
        TreePlace::After => Place::After,
    }
}

fn sync_ui(
    app: &MainWindow,
    state: &EditorAppState,
    preview_inputs: &Rc<VecModel<InputRow>>,
    rebuild_preview_inputs: bool,
) {
    let session = &state.session;
    app.set_window_title(session.window_title().into());
    app.set_dirty(session.dirty());
    app.set_can_undo(session.can_undo());
    app.set_can_redo(session.can_redo());
    app.set_mode(mode_id(session.mode()).into());
    check_preview(app);
    app.set_edit_tool(session.tool().id().into());
    let element = ELEMENTS.iter().find(|(e, _)| *e == session.element());
    app.set_reshape_element(element.map_or("point", |(_, id)| id).into());
    app.set_reshapes_mesh(session.reshapes_mesh());
    app.set_pin_brush_radius(session.pin_brush_radius());
    app.set_pin_brush_value(session.pin_brush_value());

    app.set_status_text(session.status_text().into());
    app.set_status_type(if session.status_is_error() {
        "error".into()
    } else {
        "normal".into()
    });
    app.set_status_center(match session.mode() {
        EditorMode::Preview => "Preview".into(),
        EditorMode::Edit => format!("Edit · {}", session.tool().name()).into(),
    });
    app.set_status_right(format!("{:.0}%", state.camera.zoom * 100.0).into());

    // Outliner rows
    let selected_row = session.selected_row_index();
    let nodes: Vec<TreeNode> = session
        .outliner_rows()
        .into_iter()
        .enumerate()
        .map(|(i, row)| TreeNode {
            label: row.label.into(),
            badge: row.kind.into(),
            depth: row.depth as i32,
            parent: row.parent.map_or(-1, |p| p as i32),
            is_folder: row.has_children,
            expanded: row.expanded,
            selected: selected_row == Some(i),
            dimmed: row.hidden,
            ..Default::default()
        })
        .collect();
    // The rows stay the same elements while nothing changes: one of them may
    // hold the pointer.
    if !app.get_outliner_nodes().iter().eq(nodes.iter().cloned()) {
        app.set_outliner_nodes(ModelRc::new(VecModel::from(nodes)));
    }
    app.set_selected_node_index(selected_row.map_or(-1, |i| i as i32));

    // Inspector
    if let Some(insp) = session.selected_inspector() {
        app.set_can_delete_selected(insp.can_delete);
        app.set_can_move_up(insp.can_move_up);
        app.set_can_move_down(insp.can_move_down);
        app.set_can_outdent(insp.can_outdent);
        app.set_can_indent(insp.can_indent);

        app.set_selected_type(insp.type_name.into());
        app.set_selected_id(insp.id.into());
        app.set_selected_name(insp.name.into());
        app.set_selected_hidden(insp.hidden);
        app.set_selected_locked(insp.locked);

        if let Some(c) = insp.character {
            app.set_has_character(true);
            app.set_canvas_width(c.width);
            app.set_canvas_height(c.height);
            app.set_origin_x(c.origin_x);
            app.set_origin_y(c.origin_y);
        } else {
            app.set_has_character(false);
        }

        if let Some(t) = insp.transform {
            app.set_has_transform(true);
            app.set_node_x(t.x);
            app.set_node_y(t.y);
            app.set_node_rotation(t.rotation_deg);
            app.set_node_scale_x(t.scale_x);
            app.set_node_scale_y(t.scale_y);
            app.set_node_opacity(t.opacity);
        } else {
            app.set_has_transform(false);
        }

        app.set_is_drawn(insp.draw.is_some());
        app.set_has_skin(insp.has_skin);
        if let Some(draw) = insp.draw {
            app.set_draw_order(draw.draw_order as f32);
            app.set_blend_mode(blend_to_int(draw.blend_mode));
        }
        app.set_has_shape(insp.shape.is_some());
        if let Some(style) = &insp.shape {
            app.set_shape_look(to_shape_look(style));
        }
        if let Some(s) = insp.sprite {
            app.set_has_sprite(true);
            app.set_sprite_vertex_count(s.vertex_count as i32);
            app.set_sprite_has_soft_body(s.has_soft_body);
        } else {
            app.set_has_sprite(false);
        app.set_is_drawn(false);
        app.set_has_shape(false);
        }

        if let Some(b) = insp.bone {
            app.set_has_bone(true);
            app.set_bone_length(b.length);
            app.set_bone_has_dynamics(b.has_dynamics);
        } else {
            app.set_has_bone(false);
        }

        if let Some(sb) = insp.soft_body {
            app.set_has_soft_body(true);
            app.set_sb_stiffness(sb.stiffness);
            app.set_sb_damping(sb.damping);
            app.set_sb_iterations(sb.iterations as f32);
            app.set_sb_anchor_stiffness(sb.anchor_stiffness);
            app.set_sb_gravity_scale(sb.gravity_scale);
            app.set_sb_inertia_scale(sb.inertia_scale);
        } else {
            app.set_has_soft_body(false);
        }

        if let Some(bd) = insp.bone_dynamics {
            app.set_has_bone_dynamics(true);
            app.set_bd_chain_length(bd.chain_length as f32);
            app.set_bd_stiffness(bd.stiffness);
            app.set_bd_damping(bd.damping);
            app.set_bd_gravity_scale(bd.gravity_scale);
            app.set_bd_inertia_scale(bd.inertia_scale);
            app.set_bd_angle_limit(bd.angle_limit_deg);
        } else {
            app.set_has_bone_dynamics(false);
        }

        if let Some(cm) = insp.clip_mask {
            app.set_has_clip_mask(true);
            app.set_clip_source_id(cm.source_label.into());
            app.set_clip_invert(cm.invert);
        } else {
            app.set_has_clip_mask(false);
        }

        if let Some(n) = insp.input_number {
            app.set_has_input_number(true);
            app.set_in_num_default(n.default);
            app.set_in_num_min(n.min);
            app.set_in_num_max(n.max);
        } else {
            app.set_has_input_number(false);
        }

        if let Some(b) = insp.input_bool_default {
            app.set_has_input_bool(true);
            app.set_in_bool_default(b);
        } else {
            app.set_has_input_bool(false);
        }

        if let Some(payload) = insp.event_payload {
            app.set_has_event(true);
            app.set_event_payload(payload.into());
        } else {
            app.set_has_event(false);
        }

        app.set_has_state_machine(insp.is_state_machine);

        if let Some(l) = insp.layer {
            app.set_has_layer(true);
            app.set_layer_blend(layer_blend_id(l.blend).into());
            app.set_layer_weight(l.weight);
            app.set_layer_entry_label(l.entry_label.into());
        } else {
            app.set_has_layer(false);
        }

        if let Some(s) = insp.anim_state {
            app.set_has_anim_state(true);
            app.set_state_anim_label(s.anim_label.into());
            app.set_state_speed(s.speed);
        } else {
            app.set_has_anim_state(false);
        }

        if let Some(lbl) = insp.blend1d_input_label {
            app.set_has_blend1d(true);
            app.set_blend1d_input_label(lbl.into());
        } else {
            app.set_has_blend1d(false);
        }

        if let Some(p) = insp.blend_point1d {
            app.set_has_blend_point1d(true);
            app.set_bp1d_anim_label(p.anim_label.into());
            app.set_bp1d_value(p.value);
        } else {
            app.set_has_blend_point1d(false);
        }

        if let Some(b2) = insp.blend2d {
            app.set_has_blend2d(true);
            app.set_blend2d_input_x_label(b2.input_x_label.into());
            app.set_blend2d_input_y_label(b2.input_y_label.into());
        } else {
            app.set_has_blend2d(false);
        }

        if let Some(p) = insp.blend_point2d {
            app.set_has_blend_point2d(true);
            app.set_bp2d_anim_label(p.anim_label.into());
            app.set_bp2d_x(p.x);
            app.set_bp2d_y(p.y);
        } else {
            app.set_has_blend_point2d(false);
        }

        app.set_has_direct_blend(insp.is_direct_blend);

        if let Some(de) = insp.direct_entry {
            app.set_has_direct_entry(true);
            app.set_de_anim_label(de.anim_label.into());
            app.set_de_weight_input_label(de.weight_input_label.into());
        } else {
            app.set_has_direct_entry(false);
        }

        if let Some(tr) = insp.transition {
            app.set_has_transition(true);
            app.set_tr_to_label(tr.to_label.into());
            app.set_tr_duration(tr.duration);
            app.set_tr_exit_time(tr.exit_time);
            app.set_tr_delay_min(tr.delay_min);
            app.set_tr_delay_max(tr.delay_max);
        } else {
            app.set_has_transition(false);
        }

        if let Some(c) = insp.condition {
            app.set_has_condition(true);
            app.set_cond_input_label(c.input_label.into());
            app.set_cond_op(cond_op_to_int(c.op));
            app.set_cond_value(c.value);
        } else {
            app.set_has_condition(false);
        }

        if let Some(h) = insp.hit_area {
            app.set_has_hit_area(true);
            app.set_hit_shape(hit_shape_id(h.shape).into());
            app.set_hit_mesh_label(h.mesh_label.into());
        } else {
            app.set_has_hit_area(false);
        }

        if let Some(ev) = insp.listener_event {
            app.set_has_listener(true);
            app.set_listener_event(pointer_event_to_int(ev));
        } else {
            app.set_has_listener(false);
        }

        if let Some(si) = insp.set_input {
            app.set_has_set_input(true);
            app.set_set_input_label(si.input_label.into());
            app.set_set_input_value(si.value);
        } else {
            app.set_has_set_input(false);
        }

        if let Some(lbl) = insp.fire_trigger_label {
            app.set_has_fire_trigger(true);
            app.set_fire_trigger_label(lbl.into());
        } else {
            app.set_has_fire_trigger(false);
        }

        if let Some(lbl) = insp.emit_event_label {
            app.set_has_emit_event(true);
            app.set_emit_event_label(lbl.into());
        } else {
            app.set_has_emit_event(false);
        }

        if let Some(pf) = insp.pointer_follow {
            app.set_has_pointer_follow(true);
            app.set_pf_origin_label(pf.origin_label.into());
            app.set_pf_input_x_label(pf.input_x_label.into());
            app.set_pf_input_y_label(pf.input_y_label.into());
            app.set_pf_range_x(pf.range_x);
            app.set_pf_range_y(pf.range_y);
            app.set_pf_smoothing(pf.smoothing);
            app.set_pf_active(follow_when_to_int(pf.active));
        } else {
            app.set_has_pointer_follow(false);
        }
    } else {
        app.set_can_delete_selected(false);
        app.set_can_move_up(false);
        app.set_can_move_down(false);
        app.set_can_outdent(false);
        app.set_can_indent(false);
        app.set_has_character(false);
        app.set_has_transform(false);
        app.set_has_sprite(false);
        app.set_has_bone(false);
        app.set_has_soft_body(false);
        app.set_has_bone_dynamics(false);
        app.set_has_clip_mask(false);
        app.set_has_input_number(false);
        app.set_has_input_bool(false);
        app.set_has_event(false);
        app.set_has_state_machine(false);
        app.set_has_layer(false);
        app.set_has_anim_state(false);
        app.set_has_blend1d(false);
        app.set_has_blend_point1d(false);
        app.set_has_blend2d(false);
        app.set_has_blend_point2d(false);
        app.set_has_direct_blend(false);
        app.set_has_direct_entry(false);
        app.set_has_transition(false);
        app.set_has_condition(false);
        app.set_has_hit_area(false);
        app.set_has_listener(false);
        app.set_has_set_input(false);
        app.set_has_fire_trigger(false);
        app.set_has_emit_event(false);
        app.set_has_pointer_follow(false);
    }

    if rebuild_preview_inputs {
        let new_rows: Vec<InputRow> = state
            .runtime
            .as_ref()
            .map(|rt| {
                rt.file
                    .inputs()
                    .map(|(name, kind)| {
                        let (kind_str, value, minimum, maximum) = match kind {
                            InputKind::Bool { default } => {
                                ("bool", f32::from(u8::from(default)), 0.0, 1.0)
                            }
                            InputKind::Trigger => ("trigger", 0.0, 0.0, 1.0),
                            InputKind::Number { default, min, max } => {
                                ("number", default, min.max(-1000.0), max.min(1000.0))
                            }
                        };
                        InputRow {
                            name: name.into(),
                            kind: kind_str.into(),
                            value,
                            minimum,
                            maximum,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        preview_inputs.set_vec(new_rows);
    }

    timeline_ui::show(app, session);
}

fn do_save(state: &mut EditorAppState, force_dialog: bool) {
    let target = if !force_dialog && state.session.project_path().is_some() {
        state.session.project_path().map(PathBuf::from)
    } else {
        let mut dialog = rfd::FileDialog::new().set_title("Save Character Directory");
        if let Some(dir) = state.session.project_path() {
            dialog = dialog.set_directory(dir);
        }
        dialog.pick_folder()
    };
    let Some(dir) = target else {
        return;
    };
    let res = if force_dialog || state.session.project_path().is_none() {
        state.session.save_as(&dir)
    } else {
        state.session.save().map(|_| ())
    };
    if let Err(err) = res {
        state.session.set_error(format!("Save failed: {err:#}"));
    }
}

fn do_open(state: &mut EditorAppState) -> bool {
    let mut dialog = rfd::FileDialog::new().set_title("Open Character Directory");
    if let Some(dir) = state.session.project_path()
        && let Some(parent) = dir.parent()
    {
        dialog = dialog.set_directory(parent);
    }
    let Some(dir) = dialog.pick_folder() else {
        return false;
    };
    match state.session.replace_with_open(&dir) {
        Ok(()) => {
            state.rebuild_runtime();
            state.fit_view();
            true
        }
        Err(err) => {
            state.session.set_error(format!("Open failed: {err:#}"));
            false
        }
    }
}

fn do_import_image(state: &mut EditorAppState) -> bool {
    let mut dialog = rfd::FileDialog::new()
        .set_title("Import Part Image (PNG / JPEG)")
        .add_filter("Images", &["png", "jpg", "jpeg"]);
    if let Some(dir) = state.session.project_path() {
        dialog = dialog.set_directory(dir);
    }
    let Some(path) = dialog.pick_file() else {
        return false;
    };
    match state.session.import_image_sprite(&path) {
        Ok(_) => {
            state.rebuild_runtime();
            true
        }
        Err(err) => {
            state.session.set_error(format!("Import failed: {err:#}"));
            false
        }
    }
}

fn do_export(state: &mut EditorAppState) {
    let default_name = format!(
        "{}.orie",
        state
            .session
            .project()
            .meta
            .name
            .to_lowercase()
            .replace(' ', "-")
    );
    let mut dialog = rfd::FileDialog::new()
        .set_title("Export .orie Runtime File")
        .add_filter("Orie Character", &["orie"])
        .set_file_name(default_name);
    if let Some(dir) = state.session.project_path() {
        dialog = dialog.set_directory(dir);
    }
    let Some(path) = dialog.save_file() else {
        return;
    };
    if let Err(err) = state.session.export_orie(&path) {
        state.session.set_error(format!("Export failed: {err:#}"));
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli_path = std::env::args().nth(1).map(PathBuf::from);
    let paths = AppPaths::resolve();
    let settings_path = paths.as_ref().map(AppPaths::settings_path);
    let settings = settings_path.as_deref().map_or_else(Settings::default, Settings::load_from_file);
    let mut session = EditorSession::open_initial(cli_path.as_deref(), settings.canvas);
    session.set_undo_steps(settings.undo_steps);

    let wgpu_settings = ViewportBridge::recommended_wgpu_settings();
    slint::BackendSelector::new()
        .require_wgpu_30(slint::wgpu_30::WGPUConfiguration::Automatic(wgpu_settings))
        .with_winit_window_attributes_hook(origiri_appearance::window_attributes)
        .select()?;

    let app = MainWindow::new()?;
    let tools = EditTool::ALL.map(|t| ToggleItem {
        id: t.id().into(),
        label: t.name().into(),
        ..Default::default()
    });
    app.set_tools(ModelRc::new(VecModel::from(tools.to_vec())));
    let hex = app.global::<HexColor>();
    hex.on_format(|color| from_slint_color(color).to_string().into());
    hex.on_parse(|text, otherwise| text.parse().map_or(otherwise, to_slint_color));
    let blend_modes: Vec<SharedString> = BlendMode::ALL.iter().map(|m| m.name().into()).collect();
    app.set_blend_modes(ModelRc::new(VecModel::from(blend_modes)));
    let appearance = orie_editor_shell::theme::Appearance::new(settings.theme.to_settings());
    appearance.attach(&app);
    let cells_model: Rc<VecModel<orie_editor_shell::PaneCell>> = Rc::new(VecModel::default());
    if let Some(paths) = &paths
        && let Err(err) = paths.ensure_dirs()
    {
        eprintln!("orie: cannot create the settings directory: {err}");
    }
    let workspace_path = paths.as_ref().map(AppPaths::workspace_path);
    let keymap_path = paths.as_ref().map(AppPaths::keymap_path);
    let pane_state = Rc::new(RefCell::new(
        workspace_path.as_deref().map_or_else(PaneState::new, PaneState::load_from_file),
    ));
    app.set_pane_picker_items(ModelRc::new(VecModel::from(picker_menu_entries(
        &pane_state.borrow().registry,
        &app.global::<MenuIcons>(),
    ))));
    let keymap = Rc::new(RefCell::new(
        keymap_path.as_deref().map_or_else(Keymap::default, Keymap::load_from_file),
    ));
    app.set_main_menus(ModelRc::new(VecModel::from(main_menus(
        &keymap.borrow(),
        &app.global::<MenuIcons>(),
    ))));
    shortcut_editor::attach(&app, keymap.clone(), keymap_path);
    app.set_pane_cells(ModelRc::from(cells_model));
    relayout_panes(&pane_state, &app);

    let preview_inputs = Rc::new(VecModel::<InputRow>::default());
    app.set_preview_inputs(ModelRc::from(preview_inputs.clone()));
    let preview_events = Rc::new(VecModel::<SharedString>::default());
    app.set_preview_events(ModelRc::from(preview_events.clone()));

    let state = Rc::new(RefCell::new(EditorAppState::new(session)));
    let settings = Rc::new(RefCell::new(settings));
    {
        let state = state.clone();
        settings::attach(&app, &appearance, settings.clone(), settings_path, move |settings| {
            state.borrow_mut().session.set_undo_steps(settings.undo_steps);
        });
    }
    sync_ui(&app, &state.borrow(), &preview_inputs, true);

    let gpu: Rc<RefCell<Option<ViewportGpu>>> = Rc::new(RefCell::new(None));
    let mut last_frame = Instant::now();

    // Rendering notifier: wgpu character + 2D editor overlay
    {
        let weak_app = app.as_weak();
        let state = state.clone();
        let gpu = gpu.clone();
        let events_model = preview_events.clone();

        app.window().set_rendering_notifier(move |render_state, api| {
            let slint::GraphicsAPI::WGPU30 { device, queue, .. } = api else {
                return;
            };
            let Some(app) = weak_app.upgrade() else {
                return;
            };

            match render_state {
                slint::RenderingState::RenderingSetup => {
                    let renderer =
                        Renderer::new(device, queue, PixelFormat::default(), Samples::X4);
                    let bridge = ViewportBridge::new(900, 720);
                    *gpu.borrow_mut() = Some(ViewportGpu {
                        renderer,
                        bridge,
                    });
                }
                slint::RenderingState::BeforeRendering => {
                    let mut gpu_guard = gpu.borrow_mut();
                    let Some(g) = gpu_guard.as_mut() else {
                        return;
                    };
                    let dt = last_frame.elapsed().as_secs_f32();
                    last_frame = Instant::now();

                    let mut st = state.borrow_mut();
                    if st.fit_pending {
                        st.fit_view();
                        app.set_status_right(format!("{:.0}%", st.camera.zoom * 100.0).into());
                    }

                    let format = PixelFormat::new(
                        st.runtime
                            .as_ref()
                            .map_or(BlendSpace::default(), |rt| rt.file.blend_space()),
                        Precision::U8,
                    );
                    if g.renderer.format() != format {
                        g.renderer = Renderer::new(device, queue, format, Samples::X4);
                    }

                    let is_preview = st.session.mode() == EditorMode::Preview;
                    let mut keep_animating = is_preview;
                    if is_preview {
                        if let Some(rt) = &mut st.runtime {
                            rt.character.advance(dt);
                            for ev in rt.character.drain_events() {
                                events_model
                                    .insert(0, format!("{} {}", ev.name, ev.payload).trim().into());
                                while events_model.row_count() > EVENT_LOG_LIMIT {
                                    events_model.remove(events_model.row_count() - 1);
                                }
                            }
                        }
                    } else {
                        if st.session.step_timeline_playback(dt) {
                            keep_animating = st.session.is_timeline_playing();
                            timeline_ui::show_playback(&app, &st.session);
                        }
                        let active_anim = st.session.active_runtime_animation();
                        if let Some(rt) = &mut st.runtime {
                            match active_anim {
                                Some((anim_idx, time)) => {
                                    rt.character.evaluate_animation(anim_idx, time);
                                }
                                None => {
                                    rt.character.reset_to_setup_pose();
                                }
                            }
                        }
                    }

                    let size = [g.bridge.width(), g.bridge.height()];
                    let frame = g.bridge.begin_frame(device);
                    let view = frame.view();
                    let mut encoder = device.create_command_encoder(&Default::default());

                    let transform = st.character_transform();
                    let zoom = st.camera.zoom;
                    let overlay = st.session.edit_overlay();
                    let canvas = Guides::canvas(transform, overlay.canvas);
                    let over = Guides::over(
                        transform,
                        &overlay,
                        &GuideState {
                            editing: !is_preview,
                            tool: st.session.tool(),
                            element: st.session.element(),
                            preview: st.hover_screen.and_then(|at| {
                                let at = st.camera.screen_to_character(at, st.viewport_size);
                                st.session.pen_preview(at, st.shift)
                            }),
                            marquee: match st.drag {
                                Some(DragAction::Tool(Gesture::Marquee { from, to, .. })) => {
                                    let at = |p| transform.transform_point2(p);
                                    Some((at(from), at(to)))
                                }
                                _ => None,
                            },
                            brush: st.hover_screen.map(|at| {
                                (at, st.session.pin_brush_radius() * st.camera.zoom)
                            }),
                        },
                    );
                    let mut items: Vec<_> = canvas.items().collect();
                    if let Some(rt) = &mut st.runtime {
                        rt.character.set_scale(zoom);
                        items.extend(rt.character.items(transform));
                    }
                    items.extend(over.items());
                    g.renderer
                        .render_to_screen(&mut encoder, &view, size, BACKGROUND, &items);

                    if let Ok(Some(img)) = frame.submit(encoder, queue) {
                        app.set_viewport_image(img);
                    }

                    if keep_animating {
                        app.window().request_redraw();
                    }
                }
                _ => {}
            }
        })?;
    }

    // Pane layout callbacks
    {
        let pane_state = pane_state.clone();
        let app_weak = app.as_weak();
        app.on_relayout(move |w, h| {
            if let Some(app) = app_weak.upgrade() {
                pane_state.borrow_mut().resize_viewport(w, h);
                relayout_panes(&pane_state, &app);
            }
        });
    }
    {
        let pane_state = pane_state.clone();
        let workspace_path = workspace_path.clone();
        let app_weak = app.as_weak();
        app.on_select_tab(move |group_id, index| {
            if let Some(app) = app_weak.upgrade() {
                pane_state.borrow_mut().select_tab(group_id, index as usize);
                relayout_panes(&pane_state, &app);
                save_workspace(&pane_state.borrow(), workspace_path.as_deref());
            }
        });
    }
    {
        let pane_state = pane_state.clone();
        let workspace_path = workspace_path.clone();
        let app_weak = app.as_weak();
        app.on_toggle_drawer(move |drawer_id| {
            if let Some(app) = app_weak.upgrade() {
                pane_state.borrow_mut().toggle_drawer(drawer_id);
                relayout_panes(&pane_state, &app);
                save_workspace(&pane_state.borrow(), workspace_path.as_deref());
            }
        });
    }
    {
        let pane_state = pane_state.clone();
        let workspace_path = workspace_path.clone();
        let app_weak = app.as_weak();
        app.on_convert_group(move |group_id| {
            if let Some(app) = app_weak.upgrade() {
                pane_state.borrow_mut().convert_group(group_id);
                relayout_panes(&pane_state, &app);
                save_workspace(&pane_state.borrow(), workspace_path.as_deref());
            }
        });
    }
    {
        let pane_state = pane_state.clone();
        let app_weak = app.as_weak();
        app.on_toggle_maximize(move |leaf_id| {
            if let Some(app) = app_weak.upgrade() {
                pane_state.borrow_mut().toggle_maximize(leaf_id);
                relayout_panes(&pane_state, &app);
            }
        });
    }
    {
        let pane_state = pane_state.clone();
        app.on_resize_divider_start(move |split_id, index| {
            pane_state
                .borrow_mut()
                .start_resize_divider(split_id, index as usize);
        });
    }
    {
        let pane_state = pane_state.clone();
        let app_weak = app.as_weak();
        app.on_resize_divider(move |split_id, _index, pair_px, total_delta_px| {
            if let Some(app) = app_weak.upgrade() {
                pane_state
                    .borrow_mut()
                    .resize_divider(split_id, pair_px, total_delta_px);
                relayout_panes(&pane_state, &app);
            }
        });
    }
    {
        let pane_state = pane_state.clone();
        let workspace_path = workspace_path.clone();
        app.on_resize_divider_end(move || {
            pane_state.borrow_mut().end_resize_divider();
            save_workspace(&pane_state.borrow(), workspace_path.as_deref());
        });
    }

    {
        let pane_state = pane_state.clone();
        let workspace_path = workspace_path.clone();
        let app_weak = app.as_weak();
        let close = Rc::new(move |pane: i32, group: Option<i32>| {
            if let Some(app) = app_weak.upgrade()
                && pane_state.borrow_mut().close_pane(pane, group)
            {
                settings::leave(&app);
                relayout_panes(&pane_state, &app);
                save_workspace(&pane_state.borrow(), workspace_path.as_deref());
            }
        });
        let close_tab = close.clone();
        app.on_close_tab(move |group, pane| close_tab(pane, Some(group)));
        app.on_close_leaf(move |pane, group| close(pane, (group >= 0).then_some(group)));
    }

    // Viewport resize
    {
        let gpu = gpu.clone();
        let state = state.clone();
        let weak = app.as_weak();
        app.on_viewport_resized(move |w, h| {
            let width = (w as u32).max(1);
            let height = (h as u32).max(1);
            if let Some(g) = gpu.borrow_mut().as_mut() {
                g.bridge.resize(width, height);
            }
            let mut st = state.borrow_mut();
            st.viewport_size = Vec2::new(width as f32, height as f32);
            if st.fit_pending {
                st.fit_view();
            }
            if let Some(app) = weak.upgrade() {
                app.set_status_right(format!("{:.0}%", st.camera.zoom * 100.0).into());
                app.window().request_redraw();
            }
        });
    }

    // Project / Toolbar actions
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        let events = preview_events.clone();
        app.on_new_project(move || {
            let mut st = state.borrow_mut();
            st.session.replace_with_new(settings.borrow().canvas);
            st.rebuild_runtime();
            st.fit_view();
            events.set_vec(Vec::new());
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, true);
                app.window().request_redraw();
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        let events = preview_events.clone();
        app.on_open_project(move || {
            let mut st = state.borrow_mut();
            let opened = do_open(&mut st);
            if opened {
                events.set_vec(Vec::new());
            }
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, opened);
                app.window().request_redraw();
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_save_project(move || {
            let mut st = state.borrow_mut();
            do_save(&mut st, false);
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, false);
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_save_project_as(move || {
            let mut st = state.borrow_mut();
            do_save(&mut st, true);
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, false);
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_export_orie(move || {
            let mut st = state.borrow_mut();
            do_export(&mut st);
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, false);
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_undo(move || {
            let mut st = state.borrow_mut();
            if st.session.undo() {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, true);
                    app.window().request_redraw();
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_redo(move || {
            let mut st = state.borrow_mut();
            if st.session.redo() {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, true);
                    app.window().request_redraw();
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        let events = preview_events.clone();
        app.on_select_mode(move |id| {
            let mut st = state.borrow_mut();
            if id == mode_id(st.session.mode()) {
                return;
            }
            let mode = st.session.toggle_mode();
            st.drag = None;
            st.reset_preview_instance();
            if mode == EditorMode::Preview {
                events.set_vec(Vec::new());
            }
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, true);
                app.window().request_redraw();
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_select_edit_tool(move |tool_id| {
            let mut st = state.borrow_mut();
            st.session.set_tool(tool_by_id(&tool_id));
            st.drag = None;
            st.rebuild_if_changed();
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, false);
                app.window().request_redraw();
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        app.on_pin_brush_changed(move |radius, value| {
            state.borrow_mut().session.set_pin_brush(radius, value);
            if let Some(app) = weak.upgrade() {
                app.window().request_redraw();
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_fit_view(move || {
            let mut st = state.borrow_mut();
            st.fit_view();
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, false);
                app.window().request_redraw();
            }
        });
    }

    // Outliner & Component Creation callbacks
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_import_image(move || {
            let mut st = state.borrow_mut();
            do_import_image(&mut st);
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, false);
                app.window().request_redraw();
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_add_node(move || {
            let mut st = state.borrow_mut();
            st.session.add_node();
            st.rebuild_runtime();
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, false);
                app.window().request_redraw();
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_add_bone(move || {
            let mut st = state.borrow_mut();
            st.session.add_bone();
            st.rebuild_runtime();
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, false);
                app.window().request_redraw();
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_delete_node(move || {
            let mut st = state.borrow_mut();
            if st.session.delete_selected() {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, true);
                    app.window().request_redraw();
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_move_node_up(move || {
            let mut st = state.borrow_mut();
            if st.session.move_selected_sibling(-1) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                    app.window().request_redraw();
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_move_node_down(move || {
            let mut st = state.borrow_mut();
            if st.session.move_selected_sibling(1) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                    app.window().request_redraw();
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_outdent_node(move || {
            let mut st = state.borrow_mut();
            if st.session.reparent_selected_step(false) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                    app.window().request_redraw();
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_indent_node(move || {
            let mut st = state.borrow_mut();
            if st.session.reparent_selected_step(true) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                    app.window().request_redraw();
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_toggle_node(move |row| {
            let mut st = state.borrow_mut();
            st.session.toggle_row(row as usize);
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, false);
                app.window().request_redraw();
            }
        });
    }
    {
        let state = state.clone();
        app.on_node_accepts(move |from, to, place| {
            let accepts = |st: std::cell::Ref<EditorAppState>| st.session.accepts_row(from as usize, to as usize, tree_place(place));
            state.try_borrow().is_ok_and(accepts)
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_move_node(move |from, to, place| {
            let mut st = state.borrow_mut();
            if st.session.move_row(from as usize, to as usize, tree_place(place)) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                    app.window().request_redraw();
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_select_node(move |idx| {
            let mut st = state.borrow_mut();
            st.timeline_active = false;
            if idx >= 0 {
                st.session.select_row(idx as usize);
            }
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, false);
                app.window().request_redraw();
            }
        });
    }

    // Inspector callbacks
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_name_changed(move |name| {
            let mut st = state.borrow_mut();
            if st.session.set_selected_name(name.into()) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, true);
                    app.window().request_redraw();
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_flags_changed(move |hidden, locked| {
            let mut st = state.borrow_mut();
            if st.session.set_selected_flags(hidden, locked)
                && let Some(app) = weak.upgrade()
            {
                sync_ui(&app, &st, &inputs, false);
                app.window().request_redraw();
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_canvas_changed(move |w, h, ox, oy| {
            let mut st = state.borrow_mut();
            if st.session.set_character_canvas(w, h, ox, oy) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                    app.window().request_redraw();
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_transform_changed(move |x, y, rot, sx, sy, opacity| {
            let mut st = state.borrow_mut();
            if st
                .session
                .set_selected_transform(x, y, rot, sx, sy, opacity)
            {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                    app.window().request_redraw();
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_draw_props_changed(move |order, blend| {
            let mut st = state.borrow_mut();
            if st
                .session
                .set_selected_draw_props(order, int_to_blend(blend))
            {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                    app.window().request_redraw();
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_subdivide_sprite(move |cols, rows| {
            let mut st = state.borrow_mut();
            if st
                .session
                .subdivide_selected_sprite(cols.max(1) as u32, rows.max(1) as u32)
            {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                    app.window().request_redraw();
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_add_soft_body(move || {
            let mut st = state.borrow_mut();
            if st.session.add_soft_body_to_selected().is_some() {
                st.rebuild_runtime();
            }
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, false);
                app.window().request_redraw();
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_auto_bind_skin(move || {
            let mut st = state.borrow_mut();
            match st.session.auto_bind_skin_to_selected() {
                Ok(_) => st.rebuild_runtime(),
                Err(err) => st.session.set_error(format!("{err:#}")),
            }
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, false);
                app.window().request_redraw();
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_add_clip_mask(move || {
            let mut st = state.borrow_mut();
            if st.session.add_clip_mask_to_selected().is_some() {
                st.rebuild_runtime();
            }
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, false);
                app.window().request_redraw();
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_bone_length_changed(move |len| {
            let mut st = state.borrow_mut();
            if st.session.set_selected_bone_length(len) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                    app.window().request_redraw();
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_add_bone_dynamics(move || {
            let mut st = state.borrow_mut();
            if st.session.add_bone_dynamics_to_selected().is_some() {
                st.rebuild_runtime();
            }
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, false);
                app.window().request_redraw();
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_soft_body_changed(move |stiff, damp, iters, anchor, grav, inertia| {
            let mut st = state.borrow_mut();
            if st.session.set_selected_soft_body(
                stiff,
                damp,
                iters.max(1) as u32,
                anchor,
                grav,
                inertia,
            ) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                    app.window().request_redraw();
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_bone_dynamics_changed(move |chain, stiff, damp, grav, inertia, limit_deg| {
            let mut st = state.borrow_mut();
            if st.session.set_selected_bone_dynamics(
                chain.max(1) as u32,
                stiff,
                damp,
                grav,
                inertia,
                limit_deg,
            ) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                    app.window().request_redraw();
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_clip_invert_changed(move |invert| {
            let mut st = state.borrow_mut();
            if st.session.set_selected_clip_mask_invert(invert) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                    app.window().request_redraw();
                }
            }
        });
    }

    // M4: Interactions & StateMachine callbacks
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_cycle_ref(move |slot, step| {
            let mut st = state.borrow_mut();
            if st.session.cycle_selected_ref(&slot, step as isize) {
                st.rebuild_runtime();
            }
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, true);
                app.window().request_redraw();
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_authoring_action(move |action| {
            let mut st = state.borrow_mut();
            if st.session.run_authoring_action(&action) {
                st.rebuild_runtime();
            }
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, true);
                app.window().request_redraw();
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_input_number_changed(move |def, mn, mx| {
            let mut st = state.borrow_mut();
            if st.session.set_selected_input_number(def, mn, mx) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, true);
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_input_bool_changed(move |def| {
            let mut st = state.borrow_mut();
            if st.session.set_selected_input_bool(def) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, true);
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_event_payload_changed(move |payload| {
            let mut st = state.borrow_mut();
            if st.session.set_selected_event_payload(payload.into()) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_layer_changed(move |blend, weight| {
            let mut st = state.borrow_mut();
            if st.session.set_selected_layer(layer_blend_by_id(&blend), weight) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_anim_state_speed_changed(move |speed| {
            let mut st = state.borrow_mut();
            if st.session.set_selected_anim_state_speed(speed) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_blend_point1d_changed(move |val| {
            let mut st = state.borrow_mut();
            if st.session.set_selected_blend_point1d(val) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_blend_point2d_changed(move |x, y| {
            let mut st = state.borrow_mut();
            if st.session.set_selected_blend_point2d(x, y) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_transition_changed(move |dur, exit, dmin, dmax| {
            let mut st = state.borrow_mut();
            if st.session.set_selected_transition(dur, exit, dmin, dmax) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_condition_changed(move |op, val| {
            let mut st = state.borrow_mut();
            if st.session.set_selected_condition(int_to_cond_op(op), val) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_hit_shape_changed(move |shape| {
            let mut st = state.borrow_mut();
            if st.session.set_selected_hit_area_shape(hit_shape_by_id(&shape)) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                    app.window().request_redraw();
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_listener_event_changed(move |ev| {
            let mut st = state.borrow_mut();
            if st.session.set_selected_listener_event(int_to_pointer_event(ev)) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_set_input_value_changed(move |val| {
            let mut st = state.borrow_mut();
            if st.session.set_selected_set_input_value(val) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_pointer_follow_changed(move |rx, ry, sm, act| {
            let mut st = state.borrow_mut();
            if st
                .session
                .set_selected_pointer_follow(rx, ry, sm, int_to_follow_when(act))
            {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                }
            }
        });
    }

    // Preview input callbacks
    {
        let state = state.clone();
        let inputs = preview_inputs.clone();
        app.on_preview_set_bool(move |name, on| {
            if let Some(rt) = &mut state.borrow_mut().runtime {
                let _ = rt.character.set_bool(&name, on);
            }
            if let Some(i) = inputs.iter().position(|r| r.name == name)
                && let Some(mut row) = inputs.row_data(i)
            {
                row.value = f32::from(u8::from(on));
                inputs.set_row_data(i, row);
            }
        });
    }
    {
        let state = state.clone();
        app.on_preview_fire(move |name| {
            if let Some(rt) = &mut state.borrow_mut().runtime {
                let _ = rt.character.fire(&name);
            }
        });
    }
    {
        let state = state.clone();
        let inputs = preview_inputs.clone();
        app.on_preview_set_number(move |name, value| {
            if let Some(rt) = &mut state.borrow_mut().runtime {
                let _ = rt.character.set_number(&name, value);
            }
            if let Some(i) = inputs.iter().position(|r| r.name == name)
                && let Some(mut row) = inputs.row_data(i)
            {
                row.value = value;
                inputs.set_row_data(i, row);
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        app.on_preview_reset_drag(move || {
            if let Some(rt) = &mut state.borrow_mut().runtime {
                rt.preview_offset = Vec2::ZERO;
                rt.character.set_host_position(Vec2::ZERO);
            }
            if let Some(app) = weak.upgrade() {
                app.window().request_redraw();
            }
        });
    }

    timeline_ui::attach(&app, &state, &preview_inputs);

    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_shape_look_changed(move |look| {
            let mut st = state.borrow_mut();
            if st.session.set_selected_shape_style(from_shape_look(&look)) {
                st.rebuild_runtime();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                    app.window().request_redraw();
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_select_reshape_element(move |id| {
            let mut st = state.borrow_mut();
            if let Some((element, _)) = ELEMENTS.iter().find(|(_, of)| id == *of) {
                st.session.set_element(*element);
            }
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, false);
                app.window().request_redraw();
            }
        });
    }

    // Viewport mouse & wheel interaction
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        app.on_viewport_mouse_event(move |kind, x, y, shift, alt| {
            let mut st = state.borrow_mut();
            let st = &mut *st;
            st.shift = shift;
            let pos = Vec2::new(x, y);
            let is_preview = st.session.mode() == EditorMode::Preview;
            let vp = st.viewport_size;
            let zoom = st.camera.zoom;
            let char_pos = st.camera.screen_to_character(pos, vp);
            let mut need_ui_sync = false;
            let pointer = Pointer {
                at: char_pos,
                zoom,
                shift,
                alt,
            };

            match kind {
                // Left down
                0 => {
                    st.timeline_active = false;
                    st.hover_screen = Some(pos);
                    if is_preview {
                        let mut hit = false;
                        let mut base_offset = Vec2::ZERO;
                        if let Some(rt) = &mut st.runtime {
                            let local = char_pos - rt.preview_offset;
                            if rt.character.hit_test(local).is_some() {
                                rt.character.pointer_down(local);
                                hit = true;
                            } else {
                                base_offset = rt.preview_offset;
                            }
                        }
                        if !hit && zoom > 0.0 {
                            st.drag = Some(DragAction::PreviewHost {
                                start_screen: pos,
                                base_offset,
                            });
                        }
                    } else if let Some(gesture) = path_tools::press(&mut st.session, pointer) {
                        st.drag = Some(DragAction::Tool(gesture));
                        st.rebuild_if_changed();
                        need_ui_sync = true;
                    } else {
                        match st.session.tool() {
                            EditTool::Select => {
                                if st.session.hit_selected_bone_tip(char_pos, zoom) {
                                    st.drag = Some(DragAction::BoneTip);
                                } else if let Some(picked) = st.session.pick_at(char_pos, zoom) {
                                    st.session.select_path(picked);
                                    st.drag = Some(DragAction::MoveNode {
                                        last_char: char_pos,
                                    });
                                    need_ui_sync = true;
                                } else {
                                    st.drag = Some(DragAction::Pan { last: pos });
                                }
                            }
                            EditTool::PinPaint => {
                                let radius = st.session.pin_brush_radius();
                                let target = if shift {
                                    1.0 - st.session.pin_brush_value()
                                } else {
                                    st.session.pin_brush_value()
                                };
                                if st.session.paint_pin_weight_at(char_pos, radius, target, 0.5) {
                                    st.rebuild_runtime();
                                    need_ui_sync = true;
                                }
                                st.drag = Some(DragAction::PinPaint { invert: shift });
                            }
                            _ => {}
                        }
                    }
                }
                // Right or middle down: pan camera
                1 | 2 => {
                    st.drag = Some(DragAction::Pan { last: pos });
                }
                // Release
                3 => {
                    let was_drag = st.drag.take();
                    if let Some(DragAction::Tool(gesture)) = was_drag {
                        path_tools::release(&mut st.session, gesture);
                        st.rebuild_if_changed();
                        need_ui_sync = true;
                    }
                    if is_preview && was_drag.is_none() {
                        if let Some(rt) = &mut st.runtime {
                            let local = char_pos - rt.preview_offset;
                            rt.character.pointer_up(local);
                        }
                    } else if matches!(
                        was_drag,
                        Some(
                            DragAction::MoveNode { .. }
                                | DragAction::BoneTip
                                | DragAction::PinPaint { .. }
                        )
                    ) {
                        need_ui_sync = true;
                    }
                }
                // Move
                4 => {
                    st.hover_screen = Some(pos);
                    match st.drag {
                        Some(DragAction::Pan { last }) => {
                            st.camera.pan_by_screen_delta(pos - last);
                            st.drag = Some(DragAction::Pan { last: pos });
                        }
                        Some(DragAction::MoveNode { last_char }) => {
                            let delta = char_pos - last_char;
                            if st.session.translate_selected_by_world_delta(delta) {
                                st.rebuild_runtime();
                                need_ui_sync = true;
                            }
                            st.drag = Some(DragAction::MoveNode {
                                last_char: char_pos,
                            });
                        }
                        Some(DragAction::BoneTip) => {
                            if st.session.drag_selected_bone_tip(char_pos) {
                                st.rebuild_runtime();
                                need_ui_sync = true;
                            }
                        }
                        Some(DragAction::Tool(mut gesture)) => {
                            path_tools::drag(&mut st.session, &mut gesture, pointer);
                            st.drag = Some(DragAction::Tool(gesture));
                            st.rebuild_if_changed();
                        }
                        Some(DragAction::PinPaint { invert }) => {
                            let radius = st.session.pin_brush_radius();
                            let target = if invert {
                                1.0 - st.session.pin_brush_value()
                            } else {
                                st.session.pin_brush_value()
                            };
                            if st.session.paint_pin_weight_at(char_pos, radius, target, 0.35) {
                                st.rebuild_runtime();
                            }
                        }
                        Some(DragAction::PreviewHost {
                            start_screen,
                            base_offset,
                        }) => {
                            let delta_char = (pos - start_screen) / zoom;
                            let next = base_offset + delta_char;
                            if let Some(rt) = &mut st.runtime {
                                rt.preview_offset = next;
                                rt.character.set_host_position(next);
                            }
                        }
                        None if is_preview => {
                            if let Some(rt) = &mut st.runtime {
                                let local = char_pos - rt.preview_offset;
                                rt.character.pointer_move(local);
                            }
                        }
                        None => {}
                    }
                }
                // Double click
                6 if !is_preview && st.session.tool() == EditTool::Reshape => {
                    st.session.double_click_points(char_pos, zoom);
                    st.rebuild_if_changed();
                    need_ui_sync = true;
                }
                // Exit
                5 => {
                    st.hover_screen = None;
                    if is_preview && let Some(rt) = &mut st.runtime {
                        rt.character.pointer_exit();
                    }
                }
                _ => {}
            }

            if let Some(app) = weak.upgrade() {
                if need_ui_sync {
                    sync_ui(&app, st, &inputs, false);
                }
                app.window().request_redraw();
            }
        });
    }
    {
        let state = state.clone();
        let weak = app.as_weak();
        app.on_viewport_wheel_event(move |x, y, delta_y| {
            let mut st = state.borrow_mut();
            let factor = if delta_y > 0.0 { 1.12 } else { 1.0 / 1.12 };
            let vp = st.viewport_size;
            st.camera.zoom_at(Vec2::new(x, y), factor, vp);
            if let Some(app) = weak.upgrade() {
                app.set_status_right(format!("{:.0}%", st.camera.zoom * 100.0).into());
                app.window().request_redraw();
            }
        });
    }

    // Commands: a key press and a menu entry run the same action.
    let run_action: Rc<dyn Fn(OrieAction) -> bool> = {
        let state = state.clone();
        let inputs = preview_inputs.clone();
        let weak = app.as_weak();
        let pane_state = pane_state.clone();
        let workspace_path = workspace_path.clone();
        Rc::new(move |action| {
            let Some(app) = weak.upgrade() else {
                return false;
            };
            if action.edits() && app.get_preview_mode() {
                return false;
            }
            // Commands for the timeline's keys.
            let on_keys = |change: &dyn Fn(&mut EditorSession) -> bool| {
                let mut st = state.borrow_mut();
                if change(&mut st.session) {
                    st.rebuild_runtime();
                }
                sync_ui(&app, &st, &inputs, false);
                app.window().request_redraw();
            };
            match action {
                OrieAction::NewProject => app.invoke_new_project(),
                OrieAction::OpenProject => app.invoke_open_project(),
                OrieAction::SaveProject => app.invoke_save_project(),
                OrieAction::SaveProjectAs => app.invoke_save_project_as(),
                OrieAction::ExportOrie => app.invoke_export_orie(),
                OrieAction::ImportImage => app.invoke_import_image(),
                OrieAction::Undo => app.invoke_undo(),
                OrieAction::Redo => app.invoke_redo(),
                OrieAction::DeleteSelected if state.borrow().timeline_active => {
                    on_keys(&EditorSession::delete_selected_keys);
                }
                OrieAction::DeleteSelected
                    if state.borrow().session.tool() == EditTool::Reshape
                        && !state.borrow().session.selected_points().is_empty() =>
                {
                    on_keys(&EditorSession::delete_points);
                }
                OrieAction::DeleteSelected => app.invoke_delete_node(),
                OrieAction::CopyKeys => on_keys(&|s| {
                    s.copy_keys();
                    false
                }),
                OrieAction::PasteKeys => on_keys(&EditorSession::paste_keys),
                OrieAction::DuplicateKeys => on_keys(&EditorSession::duplicate_keys),
                OrieAction::SelectAllKeys => on_keys(&|s| {
                    s.keyframes_mut().select_all();
                    false
                }),
                OrieAction::NudgeKeysLeft => on_keys(&|s| s.nudge_keys(-1)),
                OrieAction::NudgeKeysRight => on_keys(&|s| s.nudge_keys(1)),
                OrieAction::PreviousFrame => on_keys(&|s| {
                    s.step_playhead(-1);
                    false
                }),
                OrieAction::NextFrame => on_keys(&|s| {
                    s.step_playhead(1);
                    false
                }),
                OrieAction::Settings | OrieAction::KeyboardShortcuts => {
                    if action == OrieAction::KeyboardShortcuts {
                        app.global::<AppSettings>().set_section("shortcuts".into());
                    }
                    pane_state.borrow_mut().open_settings();
                    relayout_panes(&pane_state, &app);
                }
                OrieAction::ToolSelect => {
                    app.invoke_select_edit_tool(EditTool::Select.id().into());
                }
                OrieAction::ToolReshape => {
                    app.invoke_select_edit_tool(EditTool::Reshape.id().into());
                }
                OrieAction::ToolPinPaint => {
                    app.invoke_select_edit_tool(EditTool::PinPaint.id().into());
                }
                OrieAction::ToolPen => {
                    app.invoke_select_edit_tool(EditTool::Pen.id().into());
                }
                OrieAction::ToolRectangle => {
                    app.invoke_select_edit_tool(EditTool::Rectangle.id().into());
                }
                OrieAction::ToolEllipse => {
                    app.invoke_select_edit_tool(EditTool::Ellipse.id().into());
                }
                OrieAction::TogglePreview => app.invoke_select_mode(if app.get_preview_mode() { "edit" } else { "preview" }.into()),
                OrieAction::FitView => app.invoke_fit_view(),
                OrieAction::ResetLayout => {
                    pane_state.borrow_mut().reset_layout();
                    relayout_panes(&pane_state, &app);
                    save_workspace(&pane_state.borrow(), workspace_path.as_deref());
                }
                OrieAction::KeyPose => app.invoke_timeline_key_transform(),
                OrieAction::TogglePlay => app.invoke_timeline_toggle_play(),
            }
            true
        })
    };
    {
        let keymap = keymap.clone();
        let run_action = run_action.clone();
        let (state, inputs, weak) = (state.clone(), preview_inputs.clone(), app.as_weak());
        let pane_state = pane_state.clone();
        app.on_shortcut_key(move |key, ctrl, shift, alt, meta| {
            // Nothing of the character is in sight while the settings fill
            // the window: no key may change it.
            let filling = pane_state.borrow().filling_settings();
            if let Some(id) = filling {
                if key == SharedString::from(slint::platform::Key::Escape) {
                    if let Some(app) = weak.upgrade() {
                        app.invoke_close_leaf(id, -1);
                    }
                    return true;
                }
                let action = keymap.borrow().match_key(&key, Modifiers::new(ctrl, shift, alt, meta));
                return action
                    .filter(|a| matches!(a, OrieAction::Settings | OrieAction::KeyboardShortcuts))
                    .is_some_and(|action| run_action(action));
            }
            if key == SharedString::from(slint::platform::Key::Escape) {
                let mut st = state.borrow_mut();
                let before = st.session.revision();
                let cancelled = st.session.finish_pen()
                    || (st.session.tool() == EditTool::Reshape && st.session.clear_points())
                    || st.session.cancel_keys();
                if st.session.revision() != before {
                    st.rebuild_runtime();
                }
                if let Some(app) = weak.upgrade().filter(|_| cancelled) {
                    sync_ui(&app, &st, &inputs, false);
                    app.window().request_redraw();
                }
                return cancelled;
            }
            if key == SharedString::from(slint::platform::Key::Return)
                && state.borrow().session.pen_is_drawing()
            {
                let mut st = state.borrow_mut();
                st.session.finish_pen();
                st.rebuild_if_changed();
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &st, &inputs, false);
                    app.window().request_redraw();
                }
                return true;
            }
            let action = keymap.borrow().match_key(&key, Modifiers::new(ctrl, shift, alt, meta));
            action.is_some_and(|action| run_action(action))
        });
    }
    {
        let run_action = run_action.clone();
        app.on_menu_triggered(move |_menu, item| {
            if let Some(action) = OrieAction::from_id(item.as_str()) {
                run_action(action);
            }
        });
    }
    {
        let weak = app.as_weak();
        let pane_state = pane_state.clone();
        let workspace_path = workspace_path.clone();
        app.on_pane_picker_picked(move |kind, target, view| {
            let changed = match kind.as_str() {
                "change-type" => pane_state.borrow_mut().switch_pane_view(target, view.as_str()),
                "add-tab" => pane_state.borrow_mut().add_tab_view(target, view.as_str()),
                _ => false,
            };
            if changed && let Some(app) = weak.upgrade() {
                relayout_panes(&pane_state, &app);
                save_workspace(&pane_state.borrow(), workspace_path.as_deref());
            }
        });
    }

    app.run()?;
    Ok(())
}

/// Saves the pane layout, when there is a place to save it.
fn save_workspace(pane_state: &PaneState, path: Option<&std::path::Path>) {
    if let Some(path) = path
        && let Err(err) = pane_state.save_to_file(path)
    {
        eprintln!("orie: cannot save the pane layout: {err}");
    }
}
