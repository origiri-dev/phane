fn main() {
    let config = origiri_build::configure(slint_build::CompilerConfiguration::new());
    // What only the main window shows.
    let own = ["viewport-image"];
    origiri_build::compile_mirrored("ui/main.slint", "MainWindow", &own, config).unwrap();
}
