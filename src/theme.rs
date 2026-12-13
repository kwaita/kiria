use eframe::egui::{self, Color32, Stroke};
use egui_material3::{color::Variant, fonts, ColorRole, MaterialTheme};

pub const SEED_RED: Color32 = Color32::from_rgb(0xD3, 0x2F, 0x2F);

pub fn install(ctx: &egui::Context, dark: bool) {
    fonts::install(ctx);
    apply(ctx, dark);
}

pub fn apply(ctx: &egui::Context, dark: bool) {
    let theme = MaterialTheme::from_seed(SEED_RED, Variant::Vibrant, dark, 0.0);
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

pub fn color(ctx: &egui::Context, role: ColorRole) -> Color32 {
    MaterialTheme::of(ctx).color(role)
}
