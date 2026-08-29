//! Safe Rust wrappers over the raw `extern "C"` functions in
//! `cpp/vulkan_window_bridge.h`/`cpp/viewport_render_item.h`. See
//! `cpp/vulkan_window_bridge.h`'s doc comment for the call-order contract.

unsafe extern "C" {
    fn configureQuickGraphicsApiVulkan();
    fn initializeSharedVulkanInstance(vk_instance_handle: u64) -> bool;
    fn applyVulkanToWindow(
        window_ptr: u64,
        vk_physical_device: u64,
        vk_device: u64,
        queue_family_index: u32,
        queue_index: u32,
    ) -> bool;
    fn releaseSharedVulkanInstance();
    fn registerViewportItemQmlType();
    fn viewportItemRequestUpdate(item_ptr: u64);
    fn viewportWaitIdle(item_ptr: u64);
}

/// Call once, before `QGuiApplication::new()`. Pins Qt Quick's RHI backend
/// to Vulkan.
pub fn configure_quick_graphics_api_vulkan() {
    unsafe { configureQuickGraphicsApiVulkan() }
}

/// Call after `QGuiApplication::new()`, before QML loads. Registers
/// `ViewportRenderItem` as a QML type.
pub fn register_qml_types() {
    unsafe { registerViewportItemQmlType() }
}

/// Wraps an already-created `VkInstance` in a process-wide shared
/// `QVulkanInstance`. Call once.
pub fn initialize_shared_vulkan_instance(vk_instance_handle: u64) -> bool {
    unsafe { initializeSharedVulkanInstance(vk_instance_handle) }
}

/// Applies the Vulkan instance and graphics device to an existing
/// `QQuickWindow*`. Call before that window's scene graph has initialized.
pub fn apply_to_window(
    window_ptr: u64,
    vk_physical_device: u64,
    vk_device: u64,
    queue_family_index: u32,
    queue_index: u32,
) -> bool {
    unsafe {
        applyVulkanToWindow(
            window_ptr,
            vk_physical_device,
            vk_device,
            queue_family_index,
            queue_index,
        )
    }
}

/// Call at shutdown, right before dropping the Rust-side Vulkan objects.
pub fn release_shared_vulkan_instance() {
    unsafe { releaseSharedVulkanInstance() }
}

/// Schedules a repaint for the item at `item_ptr`
/// (`ViewportRenderItem::nativeHandle()`). No-op if `item_ptr` is 0.
pub fn request_render_item_update(item_ptr: u64) {
    if item_ptr != 0 {
        unsafe { viewportItemRequestUpdate(item_ptr) }
    }
}

/// Blocks until the GPU has finished this item's window's prior draw
/// commands. Call before overwriting a GPU-visible buffer from the CPU.
/// No-op if `item_ptr` is 0.
pub fn wait_render_idle(item_ptr: u64) {
    if item_ptr != 0 {
        unsafe { viewportWaitIdle(item_ptr) }
    }
}
