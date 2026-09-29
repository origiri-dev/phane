use std::cell::RefCell;
use std::rc::Rc;

use nidi_viewport::{MeshRenderer, VulkanContext};
use origami_viewport::ViewportBridge;
use slint::{ComponentHandle, ModelRc, VecModel};

slint::include_modules!();

struct ViewportGpu {
    renderer: MeshRenderer,
    bridge: ViewportBridge,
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
                let renderer = unsafe {
                    MeshRenderer::new(&ctx).expect("failed to initialize MeshRenderer")
                };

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
                if let Ok((texture, _)) = g.bridge.ensure_texture(device) {
                    unsafe {
                        let _ = g.renderer.render_to_texture(
                            device,
                            queue,
                            texture,
                            width,
                            height,
                        );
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
            g.renderer.set_selected_node_physics(damping, anchor, iterations as u32);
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
            "\u{1b}" => Some(2),  // Escape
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
