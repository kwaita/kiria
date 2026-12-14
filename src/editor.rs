//! The code editor: syntax-coloured monospace text with a sticky
//! line-number gutter, find-match highlighting and edit commands.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use eframe::egui::{
    self,
    text::{CCursor, CCursorRange, LayoutJob},
    text_edit::TextEditState,
    Align, Align2, Context, FontId, Id, Margin, Rect, Shape, Stroke, Ui,
};
use egui_material3::ColorRole;

use crate::docs::Doc;
use crate::highlight::{self, Palette};
use crate::theme;

const GUTTER_PAD: f32 = 14.0;
const MAX_PAINTED_MATCHES: usize = 800;

/// Edit-menu operations that act on the editor's text and selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditCommand {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
}

pub struct Params<'a> {
    pub font_size: f32,
    pub highlight: bool,
    pub dark: bool,
    /// Find matches as char ranges, and which one is the current one.
    pub matches: &'a [(usize, usize)],
    pub current_match: Option<usize>,
}

pub struct EditorOutput {
    /// The text was modified this frame.
    pub changed: bool,
    /// 1-based caret position.
    pub line: usize,
    pub col: usize,
    /// Number of selected characters.
    pub selected: usize,
    pub lines: usize,
}

pub fn editor_id(doc: &Doc) -> Id {
    Id::unique(("kiria_editor", doc.id))
}

/// The selected text, if any.
pub fn selected_text(ctx: &Context, doc: &Doc) -> Option<String> {
    let state = TextEditState::load(ctx, editor_id(doc))?;
    let range = state.cursor.char_range()?;
    let [lo, hi] = range.sorted_cursors();
    let (lo, hi) = (lo.index.0, hi.index.0);
    if lo == hi {
        return None;
    }
    let (a, b) = (byte_index(&doc.text, lo), byte_index(&doc.text, hi));
    Some(doc.text[a..b].to_owned())
}

/// Draws the editor for `doc`, filling the available space.
pub fn show(
    ui: &mut Ui,
    doc: &mut Doc,
    params: &Params,
    command: Option<EditCommand>,
    grab_focus: bool,
) -> EditorOutput {
    let ctx = ui.ctx().clone();
    let id = editor_id(doc);

    let c_editor_bg = theme::color(&ctx, ColorRole::SurfaceContainerLowest);
    let c_gutter_bg = theme::color(&ctx, ColorRole::SurfaceContainerLow);
    let c_line = theme::color(&ctx, ColorRole::OutlineVariant);
    let c_num = theme::color(&ctx, ColorRole::OnSurfaceVariant).gamma_multiply(0.7);
    let c_num_active = theme::color(&ctx, ColorRole::Primary);
    let c_current_line = theme::color(&ctx, ColorRole::SurfaceContainer);
    let c_primary = theme::color(&ctx, ColorRole::Primary);
    let pal = Palette::from_theme(&ctx, params.dark);

    let font = FontId::monospace(params.font_size);
    let (char_w, row_h) = ctx.fonts_mut(|f| (f.glyph_width(&font, '0'), f.row_height(&font)));

    // Commands and jumps act on the stored text-edit state before the
    // widget runs, so the widget sees the result this very frame.
    let mut jump_target: Option<usize> = None;
    if let Some(cmd) = command {
        let edited = apply_command(&ctx, id, &mut doc.text, cmd);
        ctx.memory_mut(|m| m.request_focus(id));
        if edited {
            doc.touch();
        }
    }
    if let Some(jump) = doc.jump.take() {
        if jump.select {
            let mut state = TextEditState::load(&ctx, id).unwrap_or_default();
            state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(jump.start),
                CCursor::new(jump.end),
            )));
            state.store(&ctx, id);
        }
        if jump.focus {
            ctx.memory_mut(|m| m.request_focus(id));
        }
        jump_target = Some(jump.start);
    }
    if grab_focus {
        ctx.memory_mut(|m| m.request_focus(id));
    }

    // Gutter width follows the number of digits in the last line number.
    let line_count = doc.text.bytes().filter(|b| *b == b'\n').count() + 1;
    let digits = line_count.to_string().len().max(3);
    let gutter_w = digits as f32 * char_w + GUTTER_PAD * 2.0;

    // The widest line decides how wide the (non-wrapping) text area is.
    let max_cols = doc
        .text
        .split('\n')
        .map(|l| l.chars().count())
        .max()
        .unwrap_or(0);

    let lang = if params.highlight { doc.lang } else { highlight::Lang::None };
    let cache_id = Id::unique(("kiria_hl", doc.id));

    let mut changed = false;
    let mut info = (0usize, 0usize, 0usize);
    let panel_rect = ui.available_rect_before_wrap();
    ui.painter().rect_filled(panel_rect, 0.0, c_editor_bg);

    egui::ScrollArea::both()
        .id_salt(("kiria_scroll", doc.id))
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, viewport| {
            let origin = ui.cursor().min;
            let wanted_w = (max_cols as f32 + 6.0) * char_w + 24.0;
            let text_w = wanted_w.max(viewport.width() - gutter_w);
            let rows_to_fill = (viewport.height() / row_h).ceil() as usize;

            // Paint slots behind the text: current line, then find matches.
            let line_slot = ui.painter().add(Shape::Noop);
            let match_slot = ui.painter().add(Shape::Noop);

            let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, _wrap: f32| {
                let text = buf.as_str();
                let mut h = DefaultHasher::new();
                text.hash(&mut h);
                (lang, pal, params.font_size.to_bits()).hash(&mut h);
                let key = h.finish();
                let cached = ui.data_mut(|d| d.get_temp::<(u64, Arc<LayoutJob>)>(cache_id));
                let job = match cached {
                    Some((k, job)) if k == key => job,
                    _ => {
                        let job = highlight::build_job(text, lang, &pal, &font);
                        ui.data_mut(|d| d.insert_temp(cache_id, (key, job.clone())));
                        job
                    }
                };
                ui.fonts_mut(|f| f.layout_job((*job).clone()))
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
            let galley = &output.galley;
            let off = output.galley_pos.to_vec2();

            // Caret position for the status bar.
            let caret_rect = output.cursor_range.map(|r| {
                let lc = galley.layout_from_cursor(r.primary);
                info = (
                    lc.row + 1,
                    lc.column.0 + 1,
                    r.primary.index.0.abs_diff(r.secondary.index.0),
                );
                doc.cursor_char = r.primary.index.0;
                galley.pos_from_cursor(r.primary).translate(off)
            });

            // Current-line highlight.
            if let Some(cr) = caret_rect {
                let rect = Rect::from_min_max(
                    egui::pos2(origin.x + gutter_w + viewport.min.x, cr.min.y),
                    egui::pos2(origin.x + viewport.max.x.max(text_w + gutter_w), cr.min.y + row_h),
                );
                ui.painter()
                    .set(line_slot, Shape::rect_filled(rect, 0.0, c_current_line));
            }

            // Find matches (only the ones on screen).
            if !params.matches.is_empty() {
                let top = galley
                    .cursor_from_pos(egui::vec2(0.0, origin.y + viewport.min.y - output.galley_pos.y))
                    .index
                    .0;
                let bottom = galley
                    .cursor_from_pos(egui::vec2(1.0e6, origin.y + viewport.max.y - output.galley_pos.y))
                    .index
                    .0;
                let lo = params.matches.partition_point(|m| m.1 < top);
                let hi = params.matches.partition_point(|m| m.0 <= bottom);
                let mut shapes = Vec::new();
                for i in lo..hi.min(lo + MAX_PAINTED_MATCHES) {
                    let (s, e) = params.matches[i];
                    let a = galley.pos_from_cursor(CCursor::new(s)).translate(off);
                    let b = galley.pos_from_cursor(CCursor::new(e)).translate(off);
                    let right = if (a.min.y - b.min.y).abs() < 1.0 {
                        b.min.x
                    } else {
                        a.min.x + char_w * (e - s) as f32
                    };
                    let rect = Rect::from_min_max(a.min, egui::pos2(right, a.max.y));
                    let current = params.current_match == Some(i);
                    let color = c_primary.gamma_multiply(if current { 0.55 } else { 0.26 });
                    shapes.push(Shape::rect_filled(rect, 2.0, color));
                    if current {
                        shapes.push(Shape::rect_stroke(
                            rect,
                            2.0,
                            Stroke::new(1.0, c_primary),
                            egui::StrokeKind::Outside,
                        ));
                    }
                }
                ui.painter().set(match_slot, Shape::Vec(shapes));
            }

            // Sticky gutter: pinned to the left edge of the visible area.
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

            let num_font = FontId::monospace((params.font_size - 1.0).max(8.0));
            let mut line_no = 1usize;
            for placed in &galley.rows {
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

            // Scroll the jump target into view (centred).
            if let Some(start) = jump_target {
                let r = galley.pos_from_cursor(CCursor::new(start)).translate(off);
                ui.scroll_to_rect(r.expand2(egui::vec2(40.0, row_h * 3.0)), Some(Align::Center));
            }
        });

    EditorOutput {
        changed,
        line: info.0.max(1),
        col: info.1.max(1),
        selected: info.2,
        lines: line_count,
    }
}

fn byte_index(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

/// Applies an edit command; returns true when the text was changed.
fn apply_command(ctx: &Context, id: Id, text: &mut String, cmd: EditCommand) -> bool {
    let mut state = TextEditState::load(ctx, id).unwrap_or_default();
    let current = state
        .cursor
        .char_range()
        .unwrap_or_else(|| CCursorRange::one(CCursor::new(text.chars().count())));
    let [lo, hi] = current.sorted_cursors();
    let (lo, hi) = (lo.index.0, hi.index.0);
    let mut edited = false;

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
                edited = true;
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
                edited = true;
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
                edited = true;
            }
            state.set_undoer(undoer);
        }
    }
    state.store(ctx, id);
    edited
}

/// Char index where 0-based `line` starts.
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
