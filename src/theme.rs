//! Material 3 theme for Kiria. The seed colour is red; every other
//! colour role is generated from it.

use eframe::egui::{self, Color32, Stroke};
use egui_material3::{color::Variant, fonts, ColorRole, MaterialTheme};


/// Installs Roboto + Material Symbols, then applies the theme.
pub fn install(ctx: &egui::Context, dark: bool, seed: [u8; 3]) {
    fonts::install(ctx);
    apply(ctx, dark, seed);
}

/// Builds the Material theme from the seed colour and maps it onto egui's visuals.
pub fn apply(ctx: &egui::Context, dark: bool, seed: [u8; 3]) {
    let seed = Color32::from_rgb(seed[0], seed[1], seed[2]);
    let theme = MaterialTheme::from_seed(seed, Variant::Vibrant, dark, 0.0);
    let c = |role: ColorRole| theme.color(role);

    let mut v = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    v.panel_fill = c(ColorRole::Surface);
    v.window_fill = c(ColorRole::SurfaceContainerHigh);
    v.faint_bg_color = c(ColorRole::SurfaceContainerLow);
    v.extreme_bg_color = c(ColorRole::SurfaceContainerLowest);
    v.window_stroke = Stroke::new(1.0, c(ColorRole::OutlineVariant));
    v.hyperlink_color = c(ColorRole::Primary);
    v.selection.bg_fill = c(ColorRole::PrimaryContainer).gamma_multiply(0.75);
    v.selection.stroke = Stroke::new(1.0, c(ColorRole::Primary));
    v.text_cursor.stroke = Stroke::new(2.0, c(ColorRole::Primary));
    v.weak_text_color = Some(c(ColorRole::OnSurfaceVariant));
    v.error_fg_color = c(ColorRole::Error);

    v.widgets.noninteractive.bg_fill = c(ColorRole::Surface);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, c(ColorRole::OutlineVariant));
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, c(ColorRole::OnSurface));
    v.widgets.inactive.weak_bg_fill = c(ColorRole::SurfaceContainerHigh);
    v.widgets.inactive.bg_fill = c(ColorRole::SurfaceContainerHigh);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, c(ColorRole::OnSurface));
    v.widgets.hovered.weak_bg_fill = c(ColorRole::SurfaceContainerHighest);
    v.widgets.hovered.bg_fill = c(ColorRole::SurfaceContainerHighest);
    v.widgets.active.weak_bg_fill = c(ColorRole::PrimaryContainer);
    v.widgets.active.bg_fill = c(ColorRole::PrimaryContainer);

    MaterialTheme::set(ctx, theme);
    ctx.set_visuals(v);
}

/// Colour of a Material role in the active theme.
pub fn color(ctx: &egui::Context, role: ColorRole) -> Color32 {
    MaterialTheme::of(ctx).color(role)
}
