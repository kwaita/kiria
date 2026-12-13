use eframe::egui::{
    self, text::{CCursor, CCursorRange}, text_edit::TextEditState, Align, Align2, Context,
    FontId, Id, Margin, Rect, Shape, Stroke, Ui,
};
use egui_material3::ColorRole;

use crate::docs::Doc;
use crate::theme;

const FONT_SIZE: f32 = 14.5;
const GUTTER_PAD: f32 = 14.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditCommand {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
}

pub struct EditorOutput {
    pub changed: bool,
}

pub fn editor_id(doc: &Doc) -> Id {
    Id::unique(("hac_editor", doc.id))
}

pub fn show(
    ui: &mut Ui,
    doc: &mut Doc,
    command: Option<EditCommand>,
    grab_focus: bool,
) -> EditorOutput {
    let ctx = ui.ctx().clone();
    let id = editor_id(doc);

    let c_editor_bg = theme::color(&ctx, ColorRole::SurfaceContainerLowest);
    let c_gutter_bg = theme::color(&ctx, ColorRole::SurfaceContainerLow);
    let c_line = theme::color(&ctx, ColorRole::OutlineVariant);
    let c_text = theme::color(&ctx, ColorRole::OnSurface);
    let c_num = theme::color(&ctx, ColorRole::OnSurfaceVariant).gamma_multiply(0.7);
    let c_num_active = theme::color(&ctx, ColorRole::Primary);
    let c_current_line = theme::color(&ctx, ColorRole::SurfaceContainer);

    let font = FontId::monospace(FONT_SIZE);
    let (char_w, row_h) = ctx.fonts_mut(|f| (f.glyph_width(&font, '0'), f.row_height(&font)));
    let mut jump_target: Option<usize> = None;
    if let Some(cmd) = command {
        apply_command(&ctx, id, &mut doc.text, cmd);
        ctx.memory_mut(|m| m.request_focus(id));
        if cmd != EditCommand::SelectAll && cmd != EditCommand::Copy {
            doc.dirty = true;
        }
    }
    if let Some(jump) = doc.jump.take() {
        let mut state = TextEditState::load(&ctx, id).unwrap_or_default();
        state.cursor.set_char_range(Some(CCursorRange::two(
            CCursor::new(jump.start),
            CCursor::new(jump.end),
        )));
        state.store(&ctx, id);
        ctx.memory_mut(|m| m.request_focus(id));
        jump_target = Some(jump.start);
    }
    if grab_focus {
        ctx.memory_mut(|m| m.request_focus(id));
    }

    let line_count = doc.text.bytes().filter(|b| *b == b'\n').count() + 1;
    let digits = line_count.to_string().len().max(3);
    let gutter_w = digits as f32 * char_w + GUTTER_PAD * 2.0;

    let max_cols = doc
        .text
        .split('\n')
        .map(|l| l.chars().count())
        .max()
        .unwrap_or(0);

    let mut changed = false;
    let panel_rect = ui.available_rect_before_wrap();
    ui.painter().rect_filled(panel_rect, 0.0, c_editor_bg);

    egui::ScrollArea::both()
        .id_salt(("hac_scroll", doc.id))
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, viewport| {
            let origin = ui.cursor().min;
            let wanted_w = (max_cols as f32 + 6.0) * char_w + 24.0;
            let text_w = wanted_w.max(viewport.width() - gutter_w);
            let rows_to_fill = (viewport.height() / row_h).ceil() as usize;

            let highlight_slot = ui.painter().add(Shape::Noop);

            let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, _wrap: f32| {
                let job = egui::text::LayoutJob::simple(
                    buf.as_str().to_owned(),
                    font.clone(),
                    c_text,
                    f32::INFINITY,
                );
                ui.fonts_mut(|f| f.layout_job(job))
            };

            let output = ui
                .horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.add_space(gutter_w);
                    egui::TextEdit::multiline(&mut doc.text)
                        .id(id)
                        .font(font.clone())
                        .frame(egui::Frame::NONE)
                        .margin(Margin::symmetric(8, 6))
                        .lock_focus(true)
                        .desired_width(text_w)
                        .desired_rows(rows_to_fill.max(4))
                        .layouter(&mut layouter)
                        .show(ui)
                })
                .inner;

            changed = output.response.response.changed();

            let caret_rect = output
                .cursor_range
                .map(|r| output.galley.pos_from_cursor(r.primary).translate(output.galley_pos.to_vec2()));

            if let Some(cr) = caret_rect {
                let rect = Rect::from_min_max(
                    egui::pos2(origin.x + gutter_w + viewport.min.x, cr.min.y),
                    egui::pos2(origin.x + viewport.max.x.max(text_w + gutter_w), cr.min.y + row_h),
                );
                ui.painter().set(
                    highlight_slot,
                    Shape::rect_filled(rect, 0.0, c_current_line),
                );
            }

            let g_left = origin.x + viewport.min.x;
            let g_top = origin.y + viewport.min.y;
            let g_bottom = origin.y + viewport.max.y;
            let gutter = Rect::from_min_max(
                egui::pos2(g_left, g_top),
                egui::pos2(g_left + gutter_w, g_bottom),
            );
            let painter = ui.painter();
            painter.rect_filled(gutter, 0.0, c_gutter_bg);
            painter.line_segment(
                [gutter.right_top(), gutter.right_bottom()],
                Stroke::new(1.0, c_line),
            );

            let num_font = FontId::monospace(FONT_SIZE - 1.0);
            let mut line_no = 1usize;
            for placed in &output.galley.rows {
                let y = output.galley_pos.y + placed.pos.y;
                let h = placed.rect().height();
                if y + h >= g_top && y <= g_bottom {
                    let active = caret_rect.is_some_and(|c| (c.min.y - y).abs() < 1.0);
                    painter.text(
                        egui::pos2(gutter.right() - GUTTER_PAD, y + h / 2.0),
                        Align2::RIGHT_CENTER,
                        line_no.to_string(),
                        num_font.clone(),
                        if active { c_num_active } else { c_num },
                    );
                }
                if placed.ends_with_newline {
                    line_no += 1;
                }
            }

            if let Some(start) = jump_target {
                let r = output
                    .galley
                    .pos_from_cursor(CCursor::new(start))
                    .translate(output.galley_pos.to_vec2());
                ui.scroll_to_rect(r.expand2(egui::vec2(40.0, row_h * 3.0)), Some(Align::Center));
            }
        });

    EditorOutput { changed }
}

fn byte_index(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

fn apply_command(ctx: &Context, id: Id, text: &mut String, cmd: EditCommand) {
    let mut state = TextEditState::load(ctx, id).unwrap_or_default();
    let current = state
        .cursor
        .char_range()
        .unwrap_or_else(|| CCursorRange::one(CCursor::new(text.chars().count())));
    let [lo, hi] = current.sorted_cursors();
    let (lo, hi) = (lo.index.0, hi.index.0);

    match cmd {
        EditCommand::SelectAll => {
            state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(0),
                CCursor::new(text.chars().count()),
            )));
        }
        EditCommand::Copy => {
            if lo != hi {
                let (a, b) = (byte_index(text, lo), byte_index(text, hi));
                ctx.copy_text(text[a..b].to_owned());
            }
        }
        EditCommand::Cut => {
            if lo != hi {
                let (a, b) = (byte_index(text, lo), byte_index(text, hi));
                ctx.copy_text(text[a..b].to_owned());
                text.replace_range(a..b, "");
                state
                    .cursor
                    .set_char_range(Some(CCursorRange::one(CCursor::new(lo))));
            }
        }
        EditCommand::Paste => {
            let clip = arboard::Clipboard::new()
                .and_then(|mut c| c.get_text())
                .unwrap_or_default();
            if !clip.is_empty() {
                let clip = clip.replace("\r\n", "\n");
                let (a, b) = (byte_index(text, lo), byte_index(text, hi));
                text.replace_range(a..b, &clip);
                state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(
                    lo + clip.chars().count(),
                ))));
            }
        }
        EditCommand::Undo | EditCommand::Redo => {
            let mut undoer = state.undoer();
            let now = (current, text.clone());
            let target = if cmd == EditCommand::Undo {
                undoer.undo(&now).cloned()
            } else {
                undoer.redo(&now).cloned()
            };
            if let Some((range, previous)) = target {
                *text = previous;
                state.cursor.set_char_range(Some(range));
            }
            state.set_undoer(undoer);
        }
    }
    state.store(ctx, id);
}

pub fn line_start_char(text: &str, line: usize) -> usize {
    let mut chars = 0usize;
    for (i, l) in text.split('\n').enumerate() {
        if i == line {
            return chars;
        }
        chars += l.chars().count() + 1;
    }
    chars.saturating_sub(1)
}
