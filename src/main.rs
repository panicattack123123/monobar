#![windows_subsystem = "windows"]

mod calc;
mod clipboard;
mod i18n;
mod model;
mod timer;
mod tray;
mod ui;
mod win_api;

use std::sync::Arc;

use clipboard::SharedState;
use eframe::egui;
use model::BarData;
use ui::MonobarApp;
use win_api::SingleInstanceGuard;

fn main() -> eframe::Result<()> {
    mono_core::updater::cleanup_old_update_files();
    mono_core::win::enable_per_monitor_dpi();

    let guard = match SingleInstanceGuard::acquire() {
        Some(g) => g,
        None => return Ok(()),
    };

    let start_minimized = std::env::args().any(|a| a == "--minimized");

    let data = BarData::load();
    let shared = SharedState::new(data, !start_minimized);

    let app_icon = Arc::new(egui::IconData {
        rgba: include_bytes!("../assets/icon_64.rgba").to_vec(),
        width: 64,
        height: 64,
    });

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("mono.bar")
            .with_icon(app_icon)
            .with_inner_size([840.0, 560.0])
            .with_min_inner_size([680.0, 460.0])
            .with_decorations(false)
            .with_transparent(false)
            .with_taskbar(false)
            .with_active(!start_minimized)
            .with_visible(false),
        ..Default::default()
    };

    eframe::run_native(
        "mono.bar",
        options,
        Box::new(move |cc| Ok(Box::new(MonobarApp::new(cc, shared, guard, start_minimized)))),
    )
}
