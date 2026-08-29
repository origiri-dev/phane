use cxx_qt_build::CxxQtBuilder;
use std::path::{Path, PathBuf};
use std::process::Command;

/// `QtGui/rhi/qrhi.h` (needed for the QSGRenderNode implementation to get
/// native VkCommandBuffer/etc. handles) only exists under Qt's *versioned*
/// header path, which cxx-qt-build's automatically-added include dirs
/// don't cover. Ask qmake for it and add both required dirs ourselves.
fn query_qt_gui_rhi_include_dirs() -> Option<Vec<PathBuf>> {
    let qmake = ["qmake6", "qmake"].into_iter().find(|bin| {
        Command::new(bin)
            .arg("-v")
            .output()
            .is_ok_and(|o| o.status.success())
    })?;

    let query = |var: &str| -> Option<String> {
        let output = Command::new(qmake).args(["-query", var]).output().ok()?;
        if !output.status.success() {
            return None;
        }
        Some(String::from_utf8(output.stdout).ok()?.trim().to_string())
    };

    let headers_dir = query("QT_INSTALL_HEADERS")?;
    let version = query("QT_VERSION")?;
    let versioned_module_dir = Path::new(&headers_dir).join("QtGui").join(version);
    Some(vec![
        versioned_module_dir.join("QtGui"),
        versioned_module_dir,
    ])
}

fn main() {
    println!("cargo:rerun-if-changed=cpp");

    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let cpp_dir = Path::new(&manifest_dir).join("cpp");

    let builder = CxxQtBuilder::new()
        .cpp_file(cpp_dir.join("vulkan_window_bridge.h"))
        .cpp_file(cpp_dir.join("vulkan_window_bridge.cpp"))
        .cpp_file(cpp_dir.join("viewport_render_item.h"))
        .cpp_file(cpp_dir.join("viewport_render_item.cpp"))
        .qt_module("Quick");

    let qt_rhi_include_dirs = query_qt_gui_rhi_include_dirs().unwrap_or_default();
    let builder = unsafe {
        builder.cc_builder(|cc| {
            cc.define("_FORTIFY_SOURCE", Some("0"));
            for dir in &qt_rhi_include_dirs {
                cc.include(dir);
            }
        })
    };

    builder.build();

    println!("cargo:rustc-link-lib=vulkan");
}
