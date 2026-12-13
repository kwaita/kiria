#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod docs;
mod editor;
mod explorer;
mod search;
mod theme;
mod topbar;

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Kiria")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([760.0, 420.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Kiria",
        options,
        Box::new(|cc| {
            egui_extras::install_image_loaders(&cc.egui_ctx);
            theme::install(&cc.egui_ctx, true);
            let mut app = app::App::new();
            if let Some(arg) = std::env::args_os().nth(1) {
                let path = std::fs::canonicalize(&arg).unwrap_or_else(|_| arg.into());
                app.open_arg(&path);
            }
            Ok(Box::new(app))
        }),
    )
}
