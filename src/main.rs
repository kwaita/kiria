// Hide the console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod diff;
mod diffview;
mod diagnostics;
mod debugger;
mod discord;
mod docs;
mod editing;
mod emmet;
mod editor;
mod explorer;
mod find;
mod format;
mod fsutil;
mod git;
mod gitview;
mod highlight;
mod hold;
mod layout;
mod lsp;
mod md;
mod mdutil;
mod merge;
mod media;
mod palette;
mod panel;
mod run;
mod search;
mod storage;
mod symbols;
mod terminal;
mod theme;
mod topbar;
mod workspace_search;

use eframe::egui;

fn main() -> eframe::Result {
    let settings = storage::Settings::load();
    let session = storage::Session::load();

    // Window size and position from the last run.
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Kiria")
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([760.0, 420.0]);
    if settings.restore_session {
        if let Some(w) = &session.window {
            if w.size[0] >= 760.0 && w.size[1] >= 420.0 {
                viewport = viewport.with_inner_size(w.size);
            }
            if let Some(p) = w.pos.filter(|p| p[0] > -2000.0 && p[1] > -2000.0) {
                viewport = viewport.with_position(p);
            }
            if w.maximized {
                viewport = viewport.with_maximized(true);
            }
        }
    }

    // `kiria [folder-or-file]`
    let cli_path = std::env::args_os().nth(1).map(|arg| {
        std::fs::canonicalize(&arg).unwrap_or_else(|_| arg.into())
    });

    eframe::run_native(
        "Kiria",
        eframe::NativeOptions {
            viewport,
            ..Default::default()
        },
        Box::new(move |cc| {
            // Lets `egui::Image` draw assets/logo.svg.
            egui_extras::install_image_loaders(&cc.egui_ctx);
            theme::install(&cc.egui_ctx, settings.dark, settings.seed);
            Ok(Box::new(app::App::new(settings, session, cli_path)))
        }),
    )
}
