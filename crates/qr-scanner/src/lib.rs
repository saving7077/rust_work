//! Rust-only Android QR scanner. All code is Android-only.
#![cfg(target_os = "android")]

use eframe::egui;

#[unsafe(no_mangle)]
fn android_main(app: android_activity::AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default().with_max_level(log::LevelFilter::Info),
    );
    let options = eframe::NativeOptions {
        android_app: Some(app),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    if let Err(e) = eframe::run_native(
        "QR Scanner",
        options,
        Box::new(|_cc| Ok(Box::new(App::default()))),
    ) {
        log::error!("eframe error: {e}");
    }
}

#[derive(Default)]
struct App;

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ui.heading("QR Scanner");
        ui.label("Hello from Rust (NativeActivity + egui)");
    }
}
