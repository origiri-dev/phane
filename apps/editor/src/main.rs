#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod camera2d;
mod overlay;
mod session;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use glam::{Affine2, Vec2};
use orie_editor_shell::{InputRow, MainWindow, OutlinerItem, relayout_panes};
use orie_render_wgpu::{CharacterGpu, FileGpu, Renderer};
use orie_runtime::{Character, File, InputKind};
use orie_shell_state::PaneState;
use origiri_viewport::ViewportBridge;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use camera2d::Camera2D;
use overlay::OverlayRenderer;
use session::{EditorMode, EditorSession};

const EVENT_LOG_LIMIT: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq)]
enum DragAction {
    Pan { last: Vec2 },
    PreviewHost { start_screen: Vec2, base_offset: Vec2 },
}

struct RuntimeState {
    file: Arc<File>,
    character: Character,
    /// Visual/host drag offset in character pixels while in Preview mode.
    preview_offset: Vec2,
    revision: u64,
}

struct EditorAppState {
    session: EditorSession,
    camera: Camera2D,
    viewport_size: Vec2,
    fit_pending: bool,
    drag: Option<DragAction>,
    runtime: Option<RuntimeState>,
    runtime_dirty: bool,
}

impl EditorAppState {
    fn new(session: EditorSession) -> Self {
        let mut state = Self {
            session,
            camera: Camera2D::default(),
            viewport_size: Vec2::new(900.0, 720.0),
            fit_pending: true,
            drag: None,
            runtime: None,
            runtime_dirty: true,
        };
        state.rebuild_runtime();
        state
    }

    fn rebuild_runtime(&mut self) {
        let rev = self.session.revision();
        match self.session.compile_runtime() {
            Ok(file) => {
                let character = file.instantiate();
                self.runtime = Some(RuntimeState {
                    file,
                    character,
                    preview_offset: Vec2::ZERO,
                    revision: rev,
                });
                self.runtime_dirty = true;
            }
            Err(err) => {
                self.session.set_error(format!("Compile error: {err:#}"));
            }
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
    overlay: OverlayRenderer,
    file_gpu: Option<FileGpu>,
    character_gpu: Option<CharacterGpu>,
    uploaded_revision: u64,
    bridge: ViewportBridge,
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
    app.set_preview_mode(session.mode() == EditorMode::Preview);

    app.set_status_text(session.status_text().into());
    app.set_status_type(if session.status_is_error() {
        "error".into()
    } else {
        "normal".into()
    });
    app.set_status_center(match session.mode() {
        EditorMode::Edit => "Edit".into(),
        EditorMode::Preview => "Preview".into(),
    });
    app.set_status_right(format!("{:.0}%", state.camera.zoom * 100.0).into());

    // Outliner rows
    let items: Vec<OutlinerItem> = session
        .outliner_rows()
        .into_iter()
        .map(|row| OutlinerItem {
            label: row.label.into(),
            kind: row.kind.into(),
            depth: row.depth as i32,
            hidden: row.hidden,
            locked: row.locked,
        })
        .collect();
    app.set_outliner_items(ModelRc::new(VecModel::from(items)));
    app.set_selected_node_index(session.selected_row_index().map_or(-1, |i| i as i32));

    // Inspector
    if let Some(insp) = session.selected_inspector() {
        app.set_can_delete_selected(insp.can_delete);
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

        if let Some(order) = insp.sprite_draw_order {
            app.set_has_sprite(true);
            app.set_draw_order(order as f32);
        } else {
            app.set_has_sprite(false);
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
    } else {
        app.set_can_delete_selected(false);
        app.set_has_character(false);
        app.set_has_transform(false);
        app.set_has_sprite(false);
        app.set_has_soft_body(false);
    }

    // Preview inputs contract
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
    let session = EditorSession::open_initial(cli_path.as_deref());

    let settings = ViewportBridge::recommended_wgpu_settings();
    slint::BackendSelector::new()
        .require_wgpu_30(slint::wgpu_30::WGPUConfiguration::Automatic(settings))
        .select()?;

    let app = MainWindow::new()?;
    let cells_model: Rc<VecModel<orie_editor_shell::PaneCell>> = Rc::new(VecModel::default());
    let pane_state = Rc::new(RefCell::new(PaneState::new()));
    app.set_pane_cells(ModelRc::from(cells_model));
    relayout_panes(&pane_state, &app);

    let preview_inputs = Rc::new(VecModel::<InputRow>::default());
    app.set_preview_inputs(ModelRc::from(preview_inputs.clone()));
    let preview_events = Rc::new(VecModel::<SharedString>::default());
    app.set_preview_events(ModelRc::from(preview_events.clone()));

    let state = Rc::new(RefCell::new(EditorAppState::new(session)));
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
                    let format = slint::wgpu_30::wgpu::TextureFormat::Rgba8Unorm;
                    let renderer = Renderer::new(device, format);
                    let overlay = OverlayRenderer::new(device, format);
                    let bridge = ViewportBridge::new(900, 720);
                    *gpu.borrow_mut() = Some(ViewportGpu {
                        renderer,
                        overlay,
                        file_gpu: None,
                        character_gpu: None,
                        uploaded_revision: 0,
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

                    // Upload GPU assets whenever the compiled runtime file changed.
                    if let Some(rt) = &st.runtime
                        && (st.runtime_dirty || g.uploaded_revision != rt.revision)
                    {
                        let file_gpu = FileGpu::new(&g.renderer, device, queue, &rt.file);
                        let char_gpu = CharacterGpu::new(&g.renderer, device, &file_gpu);
                        g.file_gpu = Some(file_gpu);
                        g.character_gpu = Some(char_gpu);
                        g.uploaded_revision = rt.revision;
                        st.runtime_dirty = false;
                    }

                    // Advance simulation only in Preview mode.
                    let is_preview = st.session.mode() == EditorMode::Preview;
                    if is_preview && let Some(rt) = &mut st.runtime {
                        rt.character.advance(dt);
                        for ev in rt.character.drain_events() {
                            events_model
                                .insert(0, format!("{} {}", ev.name, ev.payload).trim().into());
                            while events_model.row_count() > EVENT_LOG_LIMIT {
                                events_model.remove(events_model.row_count() - 1);
                            }
                        }
                    }

                    let size = (g.bridge.width(), g.bridge.height());
                    let frame = g.bridge.begin_frame(device);
                    let view = frame.view();
                    let mut encoder = device.create_command_encoder(&Default::default());

                    let char_xform = st.character_transform();
                    let overlay_data = st.session.edit_overlay();

                    g.overlay.render_backdrop(
                        device,
                        queue,
                        &mut encoder,
                        &view,
                        size,
                        char_xform,
                        overlay_data.canvas,
                    );

                    if let (Some(rt), Some(file_gpu), Some(char_gpu)) =
                        (&st.runtime, &g.file_gpu, &mut g.character_gpu)
                    {
                        char_gpu.render(
                            &g.renderer,
                            file_gpu,
                            device,
                            queue,
                            &mut encoder,
                            &view,
                            size,
                            char_xform,
                            &rt.character.draw_list(),
                            false,
                        );
                    }

                    g.overlay.render_overlay(
                        device,
                        queue,
                        &mut encoder,
                        &view,
                        size,
                        char_xform,
                        &overlay_data,
                        !is_preview,
                    );

                    if let Ok(Some(img)) = frame.submit(encoder, queue) {
                        app.set_viewport_image(img);
                    }

                    if is_preview {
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
        let app_weak = app.as_weak();
        app.on_select_tab(move |group_id, index| {
            if let Some(app) = app_weak.upgrade() {
                pane_state.borrow_mut().select_tab(group_id, index as usize);
                relayout_panes(&pane_state, &app);
            }
        });
    }
    {
        let pane_state = pane_state.clone();
        let app_weak = app.as_weak();
        app.on_toggle_drawer(move |drawer_id| {
            if let Some(app) = app_weak.upgrade() {
                pane_state.borrow_mut().toggle_drawer(drawer_id);
                relayout_panes(&pane_state, &app);
            }
        });
    }
    {
        let pane_state = pane_state.clone();
        let app_weak = app.as_weak();
        app.on_convert_group(move |group_id| {
            if let Some(app) = app_weak.upgrade() {
                pane_state.borrow_mut().convert_group(group_id);
                relayout_panes(&pane_state, &app);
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
        app.on_resize_divider_end(move || {
            pane_state.borrow_mut().end_resize_divider();
        });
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
            st.session.replace_with_new();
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
        app.on_toggle_preview_mode(move || {
            let mut st = state.borrow_mut();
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
        app.on_fit_view(move || {
            let mut st = state.borrow_mut();
            st.fit_view();
            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, false);
                app.window().request_redraw();
            }
        });
    }

    // Outliner & Inspector callbacks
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
        app.on_select_node(move |idx| {
            let mut st = state.borrow_mut();
            if idx >= 0 {
                st.session.select_row(idx as usize);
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
        app.on_draw_order_changed(move |order| {
            let mut st = state.borrow_mut();
            if st.session.set_selected_sprite_draw_order(order) {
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

    // Viewport mouse & wheel interaction
    {
        let state = state.clone();
        let weak = app.as_weak();
        app.on_viewport_mouse_event(move |kind, x, y, _shift| {
            let mut st = state.borrow_mut();
            let pos = Vec2::new(x, y);
            let is_preview = st.session.mode() == EditorMode::Preview;
            let vp = st.viewport_size;

            match kind {
                // Left down
                0 => {
                    if is_preview {
                        let zoom = st.camera.zoom;
                        let char_pos = st.camera.screen_to_character(pos, vp);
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
                    } else {
                        // In Edit mode, left-drag also pans if no tool captures it yet (M2 adds gizmos).
                        st.drag = Some(DragAction::Pan { last: pos });
                    }
                }
                // Right or middle down: pan camera
                1 | 2 => {
                    st.drag = Some(DragAction::Pan { last: pos });
                }
                // Release
                3 => {
                    let was_drag = st.drag.take();
                    if is_preview && was_drag.is_none() {
                        let char_pos = st.camera.screen_to_character(pos, vp);
                        if let Some(rt) = &mut st.runtime {
                            let local = char_pos - rt.preview_offset;
                            rt.character.pointer_up(local);
                        }
                    }
                }
                // Move
                4 => match st.drag {
                    Some(DragAction::Pan { last }) => {
                        st.camera.pan_by_screen_delta(pos - last);
                        st.drag = Some(DragAction::Pan { last: pos });
                    }
                    Some(DragAction::PreviewHost {
                        start_screen,
                        base_offset,
                    }) => {
                        let delta_char = (pos - start_screen) / st.camera.zoom;
                        let next = base_offset + delta_char;
                        if let Some(rt) = &mut st.runtime {
                            rt.preview_offset = next;
                            rt.character.set_host_position(next);
                        }
                    }
                    None if is_preview => {
                        let char_pos = st.camera.screen_to_character(pos, vp);
                        if let Some(rt) = &mut st.runtime {
                            let local = char_pos - rt.preview_offset;
                            rt.character.pointer_move(local);
                        }
                    }
                    None => {}
                },
                // Exit
                5 => {
                    if is_preview && let Some(rt) = &mut st.runtime {
                        rt.character.pointer_exit();
                    }
                }
                _ => {}
            }

            if let Some(app) = weak.upgrade() {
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

    // Keyboard shortcuts
    {
        let state = state.clone();
        let weak = app.as_weak();
        let inputs = preview_inputs.clone();
        let events = preview_events.clone();
        app.on_shortcut_key(move |key, ctrl, shift| {
            let mut st = state.borrow_mut();
            let mut rebuild_inputs = false;
            let mut redraw = false;

            match (ctrl, shift, key.as_str()) {
                (true, false, "z" | "Z" | "\u{1a}") => {
                    if st.session.undo() {
                        st.rebuild_runtime();
                        rebuild_inputs = true;
                        redraw = true;
                    }
                }
                (true, true, "z" | "Z" | "\u{1a}") | (true, false, "y" | "Y" | "\u{19}") => {
                    if st.session.redo() {
                        st.rebuild_runtime();
                        rebuild_inputs = true;
                        redraw = true;
                    }
                }
                (true, false, "s" | "S" | "\u{13}") => {
                    do_save(&mut st, false);
                }
                (true, true, "s" | "S" | "\u{13}") => {
                    do_save(&mut st, true);
                }
                (true, false, "o" | "O" | "\u{0f}") => {
                    if do_open(&mut st) {
                        events.set_vec(Vec::new());
                        rebuild_inputs = true;
                        redraw = true;
                    }
                }
                (false, false, "f" | "F") => {
                    st.fit_view();
                    redraw = true;
                }
                (false, false, "\u{7f}" | "\u{8}") => {
                    if st.session.mode() == EditorMode::Edit && st.session.delete_selected() {
                        st.rebuild_runtime();
                        rebuild_inputs = true;
                        redraw = true;
                    }
                }
                _ => return false,
            }

            if let Some(app) = weak.upgrade() {
                sync_ui(&app, &st, &inputs, rebuild_inputs);
                if redraw {
                    app.window().request_redraw();
                }
            }
            true
        });
    }

    app.run()?;
    Ok(())
}
