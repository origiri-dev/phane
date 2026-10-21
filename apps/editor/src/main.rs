#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::cell::RefCell;
use std::rc::Rc;

use orie_viewport::{MeshRenderer, VulkanContext};
use origiri_panes::edit::DividerDragBaseline;
use origiri_panes::layout::{CellKind, LayoutMetrics, PaneRect, Rect, layout_tree};
use origiri_panes::pane_tree::{PaneNode, PaneTree, SplitChild};
use origiri_viewport::ViewportBridge;
use serde_json::json;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

slint::include_modules!();

struct ViewportGpu {
    renderer: MeshRenderer,
    bridge: ViewportBridge,
}

fn kind_str(kind: CellKind) -> &'static str {
    match kind {
        CellKind::Content => "content",
        CellKind::TabLabel => "tab-label",
        CellKind::TabAdd => "tab-add",
        CellKind::DrawerRail => "drawer-rail",
        CellKind::Divider => "divider",
        CellKind::GroupFrame => "group-frame",
        CellKind::Leaf => "leaf",
        CellKind::Header => "header",
    }
}

fn snap_px(v: f32) -> f32 {
    v.round()
}

fn menus_for(_view_type: &str) -> Vec<MenuBarMenu> {
    // Orie has no per-pane menus yet; return empty list.
    Vec::new()
}

fn to_cell(r: &PaneRect) -> PaneCell {
    let x0 = snap_px(r.rect.x);
    let y0 = snap_px(r.rect.y);
    let x1 = snap_px(r.rect.x + r.rect.w);
    let y1 = snap_px(r.rect.y + r.rect.h);
    PaneCell {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
        z: r.z,
        kind: SharedString::from(kind_str(r.kind)),
        id: r.id,
        child_id: r.child_id,
        index: r.index,
        extra: r.extra,
        view_type: SharedString::from(r.view_type.as_str()),
        title: SharedString::from(r.title.as_str()),
        active: r.active,
        menus: ModelRc::new(VecModel::from(menus_for(r.view_type.as_str()))),
    }
}

fn create_orie_tree() -> PaneNode {
    PaneNode::Split {
        id: Some(1),
        orientation: "horizontal".into(),
        children: vec![
            SplitChild {
                size: 0.72,
                node: PaneNode::Pane {
                    id: 2,
                    title: "Viewport".into(),
                    view_type: "viewport".into(),
                    props: json!({}),
                },
            },
            SplitChild {
                size: 0.28,
                node: PaneNode::Split {
                    id: Some(3),
                    orientation: "vertical".into(),
                    children: vec![
                        SplitChild {
                            size: 0.40,
                            node: PaneNode::Pane {
                                id: 4,
                                title: "Outliner".into(),
                                view_type: "outliner".into(),
                                props: json!({}),
                            },
                        },
                        SplitChild {
                            size: 0.60,
                            node: PaneNode::Pane {
                                id: 5,
                                title: "Properties".into(),
                                view_type: "properties".into(),
                                props: json!({}),
                            },
                        },
                    ],
                },
            },
        ],
    }
}

struct PaneState {
    tree: PaneTree,
    viewport: Rect,
    metrics: LayoutMetrics,
    maximized_leaf_id: Option<i32>,
    cells_model: Rc<VecModel<PaneCell>>,
    divider_drag: Option<DividerDragBaseline>,
}

fn relayout_panes(state: &Rc<RefCell<PaneState>>, app: &MainWindow) {
    let st = state.borrow();
    let rects = match &st.tree.root {
        Some(root) => layout_tree(root, st.viewport, &st.metrics, None, st.maximized_leaf_id),
        None => Vec::new(),
    };
    let cells: Vec<PaneCell> = rects.iter().map(to_cell).collect();
    let model = st.cells_model.clone();
    app.set_maximized_leaf_id(st.maximized_leaf_id.unwrap_or(-1));
    drop(st);

    let new_len = cells.len();
    for (i, cell) in cells.into_iter().enumerate() {
        if i < model.row_count() {
            model.set_row_data(i, cell);
        } else {
            model.push(cell);
        }
    }
    while model.row_count() > new_len {
        model.remove(model.row_count() - 1);
    }
}

fn sync_ui_state(app: &MainWindow, renderer: &MeshRenderer) {
    app.set_edit_mode(renderer.edit_mode());
    app.set_add_vertex_mode(renderer.add_vertex_mode());

    let labels: Vec<slint::SharedString> = renderer
        .node_labels()
        .into_iter()
        .map(slint::SharedString::from)
        .collect();
    app.set_node_labels(ModelRc::new(VecModel::from(labels)));

    if let Some(idx) = renderer.selected_node_index() {
        app.set_selected_node_index(idx as i32);
        let (x, y, rot, s) = renderer.node_transform();
        app.set_node_x(x);
        app.set_node_y(y);
        app.set_node_rotation(rot);
        app.set_node_scale(s);

        if let Some((damping, anchor, iterations)) = renderer.selected_node_physics() {
            app.set_damping(damping);
            app.set_anchor_strength(anchor);
            app.set_solver_iterations(iterations as i32);
        }
    } else {
        app.set_selected_node_index(-1);
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let settings = ViewportBridge::recommended_wgpu_settings();
    slint::BackendSelector::new()
        .require_wgpu_30(slint::wgpu_30::WGPUConfiguration::Automatic(settings))
        .select()?;

    let app = MainWindow::new()?;
    let cells_model = Rc::new(VecModel::default());
    let pane_state = Rc::new(RefCell::new(PaneState {
        tree: PaneTree::new(Some(create_orie_tree())),
        viewport: Rect::new(0.0, 0.0, 1280.0, 748.0),
        metrics: LayoutMetrics::default(),
        maximized_leaf_id: None,
        cells_model: cells_model.clone(),
        divider_drag: None,
    }));
    app.set_pane_cells(ModelRc::from(cells_model));
    relayout_panes(&pane_state, &app);

    let gpu: Rc<RefCell<Option<ViewportGpu>>> = Rc::new(RefCell::new(None));

    let weak_app = app.as_weak();
    let gpu_for_render = gpu.clone();

    app.window().set_rendering_notifier(move |state, api| {
        let slint::GraphicsAPI::WGPU30 { device, queue, .. } = api else {
            return;
        };
        let Some(app) = weak_app.upgrade() else {
            return;
        };

        match state {
            slint::RenderingState::RenderingSetup => {
                let ctx = unsafe {
                    VulkanContext::from_wgpu(device, queue)
                        .expect("failed to initialize Vulkan context from wgpu")
                };
                let renderer =
                    unsafe { MeshRenderer::new(&ctx).expect("failed to initialize MeshRenderer") };

                let mut bridge = ViewportBridge::new(1280, 800);
                let _ = bridge.ensure_texture(device);
                if let Ok(img) = bridge.to_slint_image() {
                    app.set_viewport_image(img);
                }
                sync_ui_state(&app, &renderer);

                *gpu_for_render.borrow_mut() = Some(ViewportGpu { renderer, bridge });
            }
            slint::RenderingState::BeforeRendering => {
                let mut guard = gpu_for_render.borrow_mut();
                let Some(g) = guard.as_mut() else {
                    return;
                };

                let width = g.bridge.width();
                let height = g.bridge.height();
                if let Ok((texture, recreated)) = g.bridge.ensure_texture(device) {
                    unsafe {
                        let _ = g
                            .renderer
                            .render_to_texture(device, queue, texture, width, height);
                    }
                    if recreated {
                        if let Ok(img) = g.bridge.to_slint_image() {
                            app.set_viewport_image(img);
                        }
                    }
                }

                // Update box select overlay
                if let Some((rx, ry, rw, rh)) = g.renderer.box_select_rect() {
                    app.set_box_select_active(true);
                    app.set_box_select_x(rx);
                    app.set_box_select_y(ry);
                    app.set_box_select_w(rw);
                    app.set_box_select_h(rh);
                } else {
                    app.set_box_select_active(false);
                }

                app.window().request_redraw();
            }
            _ => {}
        }
    })?;

    // Pane Callbacks
    {
        let pane_state = pane_state.clone();
        let app_weak = app.as_weak();
        app.on_relayout(move |w, h| {
            if let Some(app) = app_weak.upgrade() {
                {
                    let mut st = pane_state.borrow_mut();
                    st.viewport = Rect::new(0.0, 0.0, w, h);
                }
                relayout_panes(&pane_state, &app);
            }
        });
    }

    {
        let pane_state = pane_state.clone();
        let app_weak = app.as_weak();
        app.on_select_tab(move |group_id, index| {
            if let Some(app) = app_weak.upgrade() {
                {
                    let mut st = pane_state.borrow_mut();
                    if let Some(root) = st.tree.root.as_mut() {
                        if let Some(PaneNode::Tabs { current_index, .. }) =
                            root.find_node_mut(group_id)
                        {
                            *current_index = index as usize;
                        }
                    }
                }
                relayout_panes(&pane_state, &app);
            }
        });
    }

    {
        let pane_state = pane_state.clone();
        let app_weak = app.as_weak();
        app.on_toggle_drawer(move |drawer_id| {
            if let Some(app) = app_weak.upgrade() {
                pane_state
                    .borrow_mut()
                    .tree
                    .toggle_drawer_expanded(drawer_id);
                relayout_panes(&pane_state, &app);
            }
        });
    }

    {
        let pane_state = pane_state.clone();
        let app_weak = app.as_weak();
        app.on_convert_group(move |group_id| {
            if let Some(app) = app_weak.upgrade() {
                pane_state.borrow_mut().tree.convert_group(group_id);
                relayout_panes(&pane_state, &app);
            }
        });
    }

    {
        let pane_state = pane_state.clone();
        let app_weak = app.as_weak();
        app.on_toggle_maximize(move |leaf_id| {
            if let Some(app) = app_weak.upgrade() {
                {
                    let mut st = pane_state.borrow_mut();
                    st.maximized_leaf_id = if st.maximized_leaf_id == Some(leaf_id) {
                        None
                    } else {
                        Some(leaf_id)
                    };
                }
                relayout_panes(&pane_state, &app);
            }
        });
    }

    {
        let pane_state = pane_state.clone();
        app.on_resize_divider_start(move |split_id, index| {
            let mut st = pane_state.borrow_mut();
            st.divider_drag = st.tree.divider_baseline(split_id, index as usize);
        });
    }

    {
        let pane_state = pane_state.clone();
        let app_weak = app.as_weak();
        app.on_resize_divider(move |split_id, _index, pair_px, total_delta_px| {
            if let Some(app) = app_weak.upgrade() {
                let mut st = pane_state.borrow_mut();
                let baseline = st.divider_drag.filter(|b| b.split_id == split_id);
                if let Some(baseline) = baseline {
                    st.tree.resize_pair(baseline, pair_px, total_delta_px);
                }
                drop(st);
                relayout_panes(&pane_state, &app);
            }
        });
    }

    {
        let pane_state = pane_state.clone();
        app.on_resize_divider_end(move || {
            let mut st = pane_state.borrow_mut();
            st.divider_drag = None;
        });
    }

    {
        let gpu_for_viewport_resize = gpu.clone();
        let app_weak = app.as_weak();
        app.on_viewport_resized(move |w, h| {
            let width = (w as u32).max(1);
            let height = (h as u32).max(1);
            let mut guard = gpu_for_viewport_resize.borrow_mut();
            if let Some(g) = guard.as_mut() {
                g.bridge.resize(width, height);
            }
            if let Some(app) = app_weak.upgrade() {
                app.window().request_redraw();
            }
        });
    }

    // Connect UI callbacks
    let gpu_for_toggle_edit = gpu.clone();
    let weak = app.as_weak();
    app.on_toggle_edit_mode(move || {
        let mut guard = gpu_for_toggle_edit.borrow_mut();
        if let Some(g) = guard.as_mut() {
            let next = !g.renderer.edit_mode();
            g.renderer.set_edit_mode(next);
            if let Some(app) = weak.upgrade() {
                app.set_edit_mode(next);
            }
        }
    });

    let gpu_for_toggle_vertex = gpu.clone();
    let weak = app.as_weak();
    app.on_toggle_add_vertex_mode(move || {
        let mut guard = gpu_for_toggle_vertex.borrow_mut();
        if let Some(g) = guard.as_mut() {
            let next = !g.renderer.add_vertex_mode();
            g.renderer.set_add_vertex_mode(next);
            if let Some(app) = weak.upgrade() {
                app.set_add_vertex_mode(next);
            }
        }
    });

    let gpu_for_add_node = gpu.clone();
    let weak = app.as_weak();
    app.on_add_node(move || {
        let mut guard = gpu_for_add_node.borrow_mut();
        if let Some(g) = guard.as_mut() {
            g.renderer.add_mesh_node();
            if let Some(app) = weak.upgrade() {
                sync_ui_state(&app, &g.renderer);
            }
        }
    });

    let gpu_for_delete_node = gpu.clone();
    let weak = app.as_weak();
    app.on_delete_node(move || {
        let mut guard = gpu_for_delete_node.borrow_mut();
        if let Some(g) = guard.as_mut() {
            if g.renderer.remove_selected_node() {
                if let Some(app) = weak.upgrade() {
                    sync_ui_state(&app, &g.renderer);
                }
            }
        }
    });

    let gpu_for_select_node = gpu.clone();
    let weak = app.as_weak();
    app.on_select_node(move |idx| {
        let mut guard = gpu_for_select_node.borrow_mut();
        if let Some(g) = guard.as_mut() {
            if idx >= 0 {
                g.renderer.select_node(idx as u32);
            }
            if let Some(app) = weak.upgrade() {
                sync_ui_state(&app, &g.renderer);
            }
        }
    });

    let gpu_for_transform = gpu.clone();
    app.on_transform_changed(move |x, y, rot, s| {
        let mut guard = gpu_for_transform.borrow_mut();
        if let Some(g) = guard.as_mut() {
            g.renderer.set_node_transform(x, y, rot, s);
        }
    });

    let gpu_for_physics = gpu.clone();
    app.on_physics_changed(move |damping, anchor, iterations| {
        let mut guard = gpu_for_physics.borrow_mut();
        if let Some(g) = guard.as_mut() {
            g.renderer
                .set_selected_node_physics(damping, anchor, iterations as u32);
        }
    });

    let gpu_for_pluck = gpu.clone();
    app.on_pluck_node(move || {
        let mut guard = gpu_for_pluck.borrow_mut();
        if let Some(g) = guard.as_mut() {
            g.renderer.pluck_selected_node();
        }
    });

    let gpu_for_mouse = gpu.clone();
    let weak = app.as_weak();
    app.on_viewport_mouse_event(move |kind, x, y, shift| {
        let mut guard = gpu_for_mouse.borrow_mut();
        let Some(g) = guard.as_mut() else { return };
        match kind {
            0 => g.renderer.on_mouse_press(x, y, shift),
            1 => g.renderer.on_mouse_right_press(x, y),
            2 => g.renderer.on_mouse_middle_press(x, y),
            3 => {
                g.renderer.on_mouse_release();
                if let Some(app) = weak.upgrade() {
                    sync_ui_state(&app, &g.renderer);
                }
            }
            4 => g.renderer.on_mouse_move(x, y),
            _ => {}
        }
    });

    let gpu_for_wheel = gpu.clone();
    app.on_viewport_wheel_event(move |delta_y| {
        let mut guard = gpu_for_wheel.borrow_mut();
        if let Some(g) = guard.as_mut() {
            g.renderer.on_wheel(delta_y);
        }
    });

    let gpu_for_key = gpu.clone();
    let weak = app.as_weak();
    app.on_viewport_key_press(move |key| {
        let mut guard = gpu_for_key.borrow_mut();
        let Some(g) = guard.as_mut() else { return };

        let action = match key.as_str() {
            "g" | "G" => Some(0), // Grab
            "x" | "X" => {
                if !g.renderer.edit_mode() {
                    g.renderer.remove_selected_node();
                    if let Some(app) = weak.upgrade() {
                        sync_ui_state(&app, &g.renderer);
                    }
                    return;
                }
                Some(1) // Delete vertex in edit mode
            }
            "\u{7f}" | "\u{8}" => {
                // Delete or Backspace key
                if !g.renderer.edit_mode() {
                    g.renderer.remove_selected_node();
                    if let Some(app) = weak.upgrade() {
                        sync_ui_state(&app, &g.renderer);
                    }
                    return;
                }
                Some(1)
            }
            "\u{1b}" => Some(2),    // Escape
            "\n" | "\r" => Some(3), // Return / Enter
            _ => None,
        };

        if let Some(a) = action {
            g.renderer.on_key_press(a);
            if let Some(app) = weak.upgrade() {
                sync_ui_state(&app, &g.renderer);
            }
        }
    });

    app.run()?;
    Ok(())
}
