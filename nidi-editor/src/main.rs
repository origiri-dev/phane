use ash::vk::Handle;
use cxx_qt_lib::QGuiApplication;
use std::ffi::CString;

// Neither crate is otherwise referenced from safe Rust here (only through
// cxx_qt::init_crate!, an FFI-only reference), so without this rustc treats
// them as unused and drops their rlibs before linking -- silently breaking
// QML type registration. See cettila's apps/desktop-qml/src/lib.rs.
extern crate ayame;
extern crate origami;

unsafe extern "C" {
    // cpp/app_bootstrap.h で宣言されている、C++側でQQmlApplicationEngineを
    // 生成・load・ルートウィンドウ取得までを行う薄いブリッジ。
    // (cxx_qt_libのQQmlApplicationEngineにはrootObjects()相当のメソッドが
    // ないため、この経路はC++に閉じ込める必要がある)
    fn createEngine() -> u64;
    fn loadQml(engine_ptr: u64, qml_url_utf8: *const std::os::raw::c_char) -> bool;
    fn rootWindowOf(engine_ptr: u64) -> u64;
    fn destroyEngine(engine_ptr: u64);
}

fn main() {
    cxx_qt::init_crate!(ayame);
    cxx_qt::init_crate!(origami);

    // -----------------------------------------------------------------
    // ステップ1: QGuiApplication構築より「前」に、Qt QuickのRHIバックエンドを
    // Vulkanに固定し、Vulkanオブジェクト一式をRust(wgpu-hal)側で作成する。
    // -----------------------------------------------------------------
    nidi_viewport::vulkan_setup::configure_quick_graphics_api_vulkan();

    let vulkan_ctx = unsafe {
        origami_vulkan_bridge::vulkan_bridge::SharedVulkanContext::new()
            .expect("failed to initialize shared Vulkan context")
    };
    origami_vulkan_bridge::vulkan_bridge::install_shared(vulkan_ctx);

    let mesh_renderer = unsafe {
        nidi_viewport::MeshRenderer::new(origami_vulkan_bridge::vulkan_bridge::shared())
            .expect("failed to initialize MeshRenderer")
    };
    nidi_viewport::render_bridge::install(mesh_renderer);

    let mut app = QGuiApplication::new();

    // No-op unless the "Ayame" QQC2 style is active; keeps startup simple
    // for now rather than pulling in origami-config's vault-based settings.
    ayame::apply_theme("system", "");

    nidi_viewport::vulkan_setup::register_qml_types();

    // -----------------------------------------------------------------
    // ステップ2: QQmlApplicationEngineを生成してQMLをロードし、
    // ルートウィンドウ(QQC2.ApplicationWindow)を取得する。
    // -----------------------------------------------------------------
    let qml_url =
        CString::new("qrc:/qt/qml/dev/nidi/App/qml/main.qml").expect("qml_url contains null byte");
    let engine_ptr = unsafe { createEngine() };
    let load_ok = unsafe { loadQml(engine_ptr, qml_url.as_ptr()) };
    if !load_ok {
        panic!("loadQml failed. Check stderr for QML load errors.");
    }

    let window_ptr = unsafe { rootWindowOf(engine_ptr) };
    if window_ptr == 0 {
        panic!("rootWindowOf: root object is not a QQuickWindow");
    }

    // -----------------------------------------------------------------
    // ステップ3: Vulkanインスタンスを注入し、ルートウィンドウに適用する。
    // どちらもapp.exec()より前、シーングラフ初期化前に完了させる。
    // -----------------------------------------------------------------
    {
        let vulkan_ctx = origami_vulkan_bridge::vulkan_bridge::shared();
        let vk_instance_handle = vulkan_ctx.raw_instance.handle().as_raw();
        if !nidi_viewport::vulkan_setup::initialize_shared_vulkan_instance(vk_instance_handle) {
            panic!(
                "initialize_shared_vulkan_instance failed. Check that required \
                 Vulkan instance extensions (VK_KHR_surface, VK_KHR_wayland_surface) \
                 were enabled when the VkInstance was created."
            );
        }

        let vk_physical_device_handle = vulkan_ctx.raw_physical_device.as_raw();
        let vk_device_handle = vulkan_ctx.raw_device_handle.as_raw();
        if !nidi_viewport::vulkan_setup::apply_to_window(
            window_ptr,
            vk_physical_device_handle,
            vk_device_handle,
            vulkan_ctx.queue_family_index,
            vulkan_ctx.queue_index,
        ) {
            panic!("apply_to_window failed. Check stderr for details.");
        }
    }

    if let Some(app) = app.as_mut() {
        app.exec();
    }

    // -----------------------------------------------------------------
    // 終了処理: Qt側の参照を切り離し、QQmlApplicationEngineを破棄する。
    // -----------------------------------------------------------------
    nidi_viewport::vulkan_setup::release_shared_vulkan_instance();
    unsafe {
        destroyEngine(engine_ptr);
    }
}
