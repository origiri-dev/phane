//! Plain `extern "C"` functions called from C++
//! (`ViewportRenderNode::render()`, Qt's render thread). Same thin-bridge
//! convention as `cpp/vulkan_window_bridge.h`/`.cpp`, just in the opposite
//! direction (Rust implementation, C++ declaration in
//! `cpp/viewport_render_bridge.h`).

use crate::mesh_render::MeshRenderer;
use ash::vk;
use ash::vk::Handle;
use std::sync::{Mutex, OnceLock};

static MESH_RENDERER: OnceLock<Mutex<MeshRenderer>> = OnceLock::new();

/// Call once from the app's `main()`, before any `QQuickWindow` (and so
/// Qt's render thread) can exist -- avoids racing a later
/// `MESH_RENDERER.get()` from `viewportRenderNodeRecord` on that thread.
pub fn install(renderer: MeshRenderer) {
    if MESH_RENDERER.set(Mutex::new(renderer)).is_err() {
        panic!("render_bridge::install called more than once");
    }
}

/// # Safety
/// `cmd` must be actively recording `render_pass`. `mvp_ptr` must point to
/// 16 valid, readable `f32`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn viewportRenderNodeRecord(
    cmd: u64,
    render_pass: u64,
    viewport_width: f32,
    viewport_height: f32,
    sample_count: u32,
    mvp_ptr: *const f32,
    scissor_x: i32,
    scissor_y: i32,
    scissor_width: u32,
    scissor_height: u32,
    item_ptr: u64,
) -> bool {
    let Some(renderer) = MESH_RENDERER.get() else {
        return false;
    };
    let mvp: [f32; 16] = unsafe { std::slice::from_raw_parts(mvp_ptr, 16) }
        .try_into()
        .unwrap();
    let ok = {
        let mut renderer = renderer.lock().unwrap();
        unsafe {
            renderer
                .record(
                    vk::CommandBuffer::from_raw(cmd),
                    vk::RenderPass::from_raw(render_pass),
                    viewport_width,
                    viewport_height,
                    sample_count,
                    &mvp,
                    (scissor_x, scissor_y, scissor_width, scissor_height),
                )
                .is_ok()
        }
    };
    // The mesh animates on its own (physics, not QML property bindings),
    // so nothing else will ask Qt to repaint next frame unless this does.
    crate::vulkan_setup::request_render_item_update(item_ptr);
    ok
}

/// Called from `ViewportRenderItem`'s C++ destructor. No live-item
/// registry exists yet (single static viewport for now), so this is
/// currently a no-op kept for parity with the C++ side's call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn viewportItemUnregister(_item_ptr: u64) {}

/// Called from `ViewportRenderItem::mousePressEvent` (GUI thread). No-op
/// if the renderer hasn't been installed yet.
#[unsafe(no_mangle)]
pub extern "C" fn viewportMousePress(_item_ptr: u64, x: f32, y: f32) {
    if let Some(renderer) = MESH_RENDERER.get() {
        renderer.lock().unwrap().on_mouse_press(x, y);
    }
}

/// Called from `ViewportRenderItem::mouseMoveEvent` (GUI thread).
#[unsafe(no_mangle)]
pub extern "C" fn viewportMouseMove(_item_ptr: u64, x: f32, y: f32) {
    if let Some(renderer) = MESH_RENDERER.get() {
        renderer.lock().unwrap().on_mouse_move(x, y);
    }
}

/// Called from `ViewportRenderItem::mousePressEvent` (GUI thread) on a
/// right-click.
#[unsafe(no_mangle)]
pub extern "C" fn viewportMouseRightPress(_item_ptr: u64, x: f32, y: f32) {
    if let Some(renderer) = MESH_RENDERER.get() {
        renderer.lock().unwrap().on_mouse_right_press(x, y);
    }
}

/// Called from `ViewportRenderItem::mouseReleaseEvent` (GUI thread).
#[unsafe(no_mangle)]
pub extern "C" fn viewportMouseRelease(_item_ptr: u64) {
    if let Some(renderer) = MESH_RENDERER.get() {
        renderer.lock().unwrap().on_mouse_release();
    }
}

/// Called from `ViewportRenderItem::wheelEvent` (GUI thread).
#[unsafe(no_mangle)]
pub extern "C" fn viewportWheel(_item_ptr: u64, angle_delta_y: f32) {
    if let Some(renderer) = MESH_RENDERER.get() {
        renderer.lock().unwrap().on_wheel(angle_delta_y);
    }
}

/// Called from `ViewportRenderItem::nodeX()`/etc. (GUI thread, but also
/// safe from any thread -- just reads a plain struct behind the same
/// `Mutex` as everything else here). Leaves the out-params at their
/// caller-provided defaults if the renderer hasn't been installed yet.
///
/// # Safety
/// `x`/`y`/`rotation_degrees`/`scale` must each point to a valid, writable
/// `f32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn viewportGetNodeTransform(
    _item_ptr: u64,
    x: *mut f32,
    y: *mut f32,
    rotation_degrees: *mut f32,
    scale: *mut f32,
) {
    if let Some(renderer) = MESH_RENDERER.get() {
        let (tx, ty, rot, s) = renderer.lock().unwrap().node_transform();
        unsafe {
            *x = tx;
            *y = ty;
            *rotation_degrees = rot;
            *scale = s;
        }
    }
}

/// Called from `ViewportRenderItem::setNodeX()`/etc. (GUI thread).
#[unsafe(no_mangle)]
pub extern "C" fn viewportSetNodeTransform(
    _item_ptr: u64,
    x: f32,
    y: f32,
    rotation_degrees: f32,
    scale: f32,
) {
    if let Some(renderer) = MESH_RENDERER.get() {
        renderer
            .lock()
            .unwrap()
            .set_node_transform(x, y, rotation_degrees, scale);
    }
}

/// Called from `ViewportRenderItem::nodeLabels()`. Returns 0 if the
/// renderer hasn't been installed yet.
#[unsafe(no_mangle)]
pub extern "C" fn viewportNodeCount(_item_ptr: u64) -> u32 {
    MESH_RENDERER
        .get()
        .map(|r| r.lock().unwrap().node_count())
        .unwrap_or(0)
}

/// Called from `ViewportRenderItem::selectedNodeIndex()`. Returns -1 if
/// nothing is selected (or the renderer hasn't been installed yet).
#[unsafe(no_mangle)]
pub extern "C" fn viewportSelectedNodeIndex(_item_ptr: u64) -> i32 {
    MESH_RENDERER
        .get()
        .and_then(|r| r.lock().unwrap().selected_node_index())
        .map(|i| i as i32)
        .unwrap_or(-1)
}

/// Called from `ViewportRenderItem::selectNode()`.
#[unsafe(no_mangle)]
pub extern "C" fn viewportSelectNode(_item_ptr: u64, index: u32) {
    if let Some(renderer) = MESH_RENDERER.get() {
        renderer.lock().unwrap().select_node(index);
    }
}

/// Called from `ViewportRenderItem::addNode()`.
#[unsafe(no_mangle)]
pub extern "C" fn viewportAddNode(_item_ptr: u64) {
    if let Some(renderer) = MESH_RENDERER.get() {
        renderer.lock().unwrap().add_mesh_node();
    }
}

/// Called from `ViewportRenderItem::editMode()`. Returns `false` if the
/// renderer hasn't been installed yet.
#[unsafe(no_mangle)]
pub extern "C" fn viewportGetEditMode(_item_ptr: u64) -> bool {
    MESH_RENDERER
        .get()
        .map(|r| r.lock().unwrap().edit_mode())
        .unwrap_or(false)
}

/// Called from `ViewportRenderItem::setEditMode()`.
#[unsafe(no_mangle)]
pub extern "C" fn viewportSetEditMode(_item_ptr: u64, on: bool) {
    if let Some(renderer) = MESH_RENDERER.get() {
        renderer.lock().unwrap().set_edit_mode(on);
    }
}
