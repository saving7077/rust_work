//! Process entry point for the NativeActivity glue.

use android_activity::AndroidApp;

use crate::ui::App;

// SAFETY: `android-activity`'s NativeActivity glue declares `extern "Rust" { fn android_main(..) }`
// and resolves it by this exact, unmangled name at link time, so `no_mangle` is required.
// This is the only definition of that symbol in the program, and the signature matches the
// glue's declaration (`fn(AndroidApp)`).
#[unsafe(no_mangle)]
pub fn android_main(app: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default().with_max_level(log::LevelFilter::Info),
    );
    let app_for_ui = app.clone();
    let options = eframe::NativeOptions {
        android_app: Some(app),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    if let Err(e) = eframe::run_native(
        "QR Scanner",
        options,
        Box::new(|cc| {
            crate::ui::install_fonts(&cc.egui_ctx);
            Ok(Box::new(App::new(app_for_ui)))
        }),
    ) {
        log::error!("eframe error: {e}");
    }
    // The activity is gone (e.g. Back pressed). winit/eframe's event loop can only be created
    // once per process, so a relaunch in this same process would hang on the splash screen.
    // Ending the process makes the next launch start from scratch.
    std::process::exit(0);
}
