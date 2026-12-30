//! The code editor: syntax-coloured monospace text with a sticky line-number
//! gutter (change markers included), find-match highlighting, multiple
//! cursors, auto-indent and bracket pairing.

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use eframe::egui::{
    self,
    text::{CCursor, CCursorRange, LayoutJob},
    text_edit::TextEditState,
    Align, Align2, Color32, Context, Event, FontId, Id, Key, Margin, Modifiers, PointerButton,
    Pos2, Rect, Shape, Stroke, Ui,
};
use egui_material3::ColorRole;

use crate::docs::Doc;
use crate::editing::{self, Cfg, Cur, Op};
use crate::highlight::{self, Palette};
use crate::lsp::Mark;
use crate::theme;

const GUTTER_PAD: f32 = 16.0;
const MAX_PAINTED_MATCHES: usize = 800;

const ADDED: Color32 = Color32::from_rgb(0x4C, 0xAF, 0x50);
const MODIFIED: Color32 = Color32::from_rgb(0xF0, 0xA0, 0x30);
const REMOVED: Color32 = Color32::from_rgb(0xE5, 0x39, 0x35);
const INFO: Color32 = Color32::from_rgb(0x42, 0x99, 0xE1);

/// Edit-menu operations that act on the editor's text and selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditCommand {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    AddCursorAbove,
    AddCursorBelow,
}

pub struct Params<'a> {
    pub font_size: f32,
    pub highlight: bool,
    pub dark: bool,
    pub word_wrap: bool,
    pub edit: Cfg,
    /// Find matches as char ranges, and which one is the current one.
    pub matches: &'a [(usize, usize)],
    pub current_match: Option<usize>,
    /// Scroll to this vertical offset (used to follow a Markdown preview).
    pub set_scroll: Option<f32>,
    pub show_line_numbers: bool,
    pub highlight_line: bool,
    pub indent_guides: bool,
    pub bracket_match: bool,
    pub show_markers: bool,
    pub show_diagnostics: bool,
    /// Language-server problems in this document, sorted by position.
    pub lsp: &'a [Mark],
    /// 1-based lines with a breakpoint; `None` hides them.
    pub breakpoints: Option<&'a BTreeSet<usize>>,
}

pub struct EditorOutput {
    /// The text was modified this frame (by anything except `Doc::touch` callers).
    pub changed: bool,
    /// 1-based caret position.
    pub line: usize,
    pub col: usize,
    /// Number of selected characters.
    pub selected: usize,
    pub lines: usize,
    pub cursors: usize,
    /// Vertical scroll offset and the largest possible offset.
    pub scroll: (f32, f32),
    /// Message of the syntax problem under the caret, if any.
    pub problem: Option<String>,
    /// 1-based line whose gutter was clicked.
    pub gutter_clicked: Option<usize>,
}

enum ExtraUpdate {
    Keep,
    Clear,
    Set(Vec<Cur>, Cur),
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

fn range_of(c: Cur) -> CCursorRange {
    CCursorRange::two(CCursor::new(c.anchor), CCursor::new(c.head))
}

/// The primary cursor (from egui's widget state) plus the extra cursors.
fn gather(ctx: &Context, id: Id, doc: &Doc) -> (TextEditState, Vec<Cur>) {
    let state = TextEditState::load(ctx, id).unwrap_or_default();
    let end = doc.text.chars().count();
    let (a, h) = state
        .cursor
        .char_range()
        .map(|r| (r.secondary.index.0, r.primary.index.0))
        .unwrap_or((end, end));
    let mut curs = vec![Cur::new(a, h, true)];
    curs.extend(doc.extra.iter().map(|c| Cur { primary: false, ..*c }));
    (state, curs)
}

/// Writes the cursors back: the primary into egui's state, the rest into the doc.
fn scatter(ctx: &Context, id: Id, doc: &mut Doc, mut state: TextEditState, curs: &[Cur]) {
    let p = curs.iter().find(|c| c.primary).copied().unwrap_or(curs[0]);
    state.cursor.set_char_range(Some(range_of(p)));
    state.store(ctx, id);
    doc.extra = curs.iter().filter(|c| !c.primary).copied().collect();
}

fn add_cursor(ctx: &Context, id: Id, doc: &mut Doc, up: bool) {
    let (state, mut curs) = gather(ctx, id, doc);
    editing::add_cursor_vertical(&doc.text, &mut curs, up);
    scatter(ctx, id, doc, state, &curs);
}

/// Handles typing, Enter, Tab, Backspace/Delete (and arrows while several
/// cursors exist) ourselves, so every cursor is edited and the editing
/// helpers (indent, bracket pairing) apply. Returns true if the text changed.
fn intercept(ctx: &Context, id: Id, doc: &mut Doc, cfg: &Cfg) -> bool {
    if !ctx.memory(|m| m.has_focus(id)) {
        return false;
    }
    let multi = !doc.extra.is_empty();
    let mut ops: Vec<Op> = Vec::new();
    let mut clear_extras = false;
    let mut copy_selection = false;

    ctx.input_mut(|i| {
        i.events.retain(|e| match e {
            Event::Text(s) if !s.is_empty() && !s.chars().any(|c| c.is_control()) => {
                ops.push(Op::Text(s.clone()));
                false
            }
            Event::Key { key, pressed, modifiers, .. } => {
                let m: &Modifiers = modifiers;
                let plain = !m.command && !m.alt && !m.ctrl && !m.mac_cmd;
                let sel = m.shift;
                let mut push = |op: Op| {
                    if *pressed {
                        ops.push(op);
                    }
                    false
                };
                match key {
                    Key::Enter if plain => push(Op::Enter),
                    Key::Tab if !m.command && !m.alt && !m.ctrl => push(Op::Tab { shift: m.shift }),
                    Key::Backspace if plain && !m.shift => push(Op::Backspace),
                    Key::Delete if plain && !m.shift => push(Op::Delete),
                    Key::ArrowLeft if multi && !m.command && !m.alt => push(Op::Left { sel }),
                    Key::ArrowRight if multi && !m.command && !m.alt => push(Op::Right { sel }),
                    Key::ArrowUp if multi && !m.command && !m.alt => push(Op::Up { sel }),
                    Key::ArrowDown if multi && !m.command && !m.alt => push(Op::Down { sel }),
                    Key::Home if multi && !m.command => push(Op::Home { sel }),
                    Key::End if multi && !m.command => push(Op::End { sel }),
                    Key::Escape if multi => {
                        clear_extras = true;
                        true
                    }
                    _ => true,
                }
            }
            Event::Paste(s) if multi => {
                ops.push(Op::Paste(s.replace("\r\n", "\n")));
                false
            }
            Event::Copy if multi => {
                copy_selection = true;
                false
            }
            Event::Cut if multi => {
                copy_selection = true;
                ops.push(Op::Text(String::new()));
                false
            }
            _ => true,
        });
    });

    if clear_extras {
        doc.extra.clear();
    }
    if ops.is_empty() && !copy_selection {
        return false;
    }
    let (state, mut curs) = gather(ctx, id, doc);
    if copy_selection {
        let t = editing::selected_text(&doc.text, &curs);
        if !t.is_empty() {
            ctx.copy_text(t);
        }
    }
    let mut changed = false;
    for op in &ops {
        changed |= editing::apply(op, &mut doc.text, &mut curs, cfg);
    }
    scatter(ctx, id, doc, state, &curs);
    if changed {
        doc.touch();
    }
    changed
}

/// A wavy underline from `x0` to `x1`.
fn squiggle(painter: &egui::Painter, x0: f32, x1: f32, y: f32, color: Color32) {
    let mut pts = Vec::new();
    let mut x = x0;
    let mut up = false;
    while x < x1 {
        pts.push(egui::pos2(x, if up { y - 1.5 } else { y + 0.5 }));
        x += 2.0;
        up = !up;
    }
    pts.push(egui::pos2(x1, if up { y - 1.5 } else { y + 0.5 }));
    painter.add(Shape::line(pts, Stroke::new(1.2, color)));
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

    // Commands, cursor shortcuts and jumps act on the stored text-edit state
    // before the widget runs, so the widget sees the result this very frame.
    let mut jump_target: Option<usize> = None;
    let mut edited_by_us = false;
    if let Some(cmd) = command {
        match cmd {
            EditCommand::AddCursorAbove => add_cursor(&ctx, id, doc, true),
            EditCommand::AddCursorBelow => add_cursor(&ctx, id, doc, false),
            _ => {
                let edited = apply_command(&ctx, id, &mut doc.text, cmd);
                if edited {
                    doc.touch();
                    edited_by_us = true;
                }
            }
        }
        ctx.memory_mut(|m| m.request_focus(id));
    }
    if let Some(jump) = doc.jump.take() {
        if jump.select {
            let mut state = TextEditState::load(&ctx, id).unwrap_or_default();
            state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(jump.start),
                CCursor::new(jump.end),
            )));
            state.store(&ctx, id);
            doc.extra.clear();
        }
        if jump.focus {
            ctx.memory_mut(|m| m.request_focus(id));
        }
        jump_target = Some(jump.start);
    }
    if grab_focus {
        ctx.memory_mut(|m| m.request_focus(id));
    }
    if ctx.memory(|m| m.has_focus(id)) {
        let m = Modifiers { shift: true, command: true, ..Modifiers::NONE };
        let (up, down) = ctx.input_mut(|i| (i.consume_key(m, Key::ArrowUp), i.consume_key(m, Key::ArrowDown)));
        if up {
            add_cursor(&ctx, id, doc, true);
        }
        if down {
            add_cursor(&ctx, id, doc, false);
        }
        // Ctrl+V with an image on the clipboard: save it next to the file and link it.
        if doc.lang == highlight::Lang::Markdown && ctx.input(|i| i.modifiers.command && i.key_pressed(Key::V)) {
            match crate::mdutil::paste_image(doc.path.as_deref()) {
                Ok(Some(link)) => {
                    ctx.input_mut(|i| {
                        i.events.retain(|e| !matches!(e, egui::Event::Paste(_)));
                        i.events.push(egui::Event::Text(link));
                    });
                    doc.notice = Some("Pasted image saved in assets/".into());
                }
                Ok(None) => {}
                Err(e) => doc.notice = Some(e),
            }
        }
    }
    edited_by_us |= intercept(&ctx, id, doc, &params.edit);

    // Gutter width follows the number of digits in the last line number.
    let line_count = doc.text.bytes().filter(|b| *b == b'\n').count() + 1;
    let digits = line_count.to_string().len().max(3);
    let gutter_w = if params.show_line_numbers {
        digits as f32 * char_w + GUTTER_PAD * 2.0
    } else {
        16.0
    };

    // The widest line decides how wide the (non-wrapping) text area is.
    let max_cols = if params.word_wrap {
        0
    } else {
        doc.text.split('\n').map(|l| l.chars().count()).max().unwrap_or(0)
    };

    let lang = if params.highlight { doc.lang } else { highlight::Lang::None };
    let cache_id = Id::unique(("kiria_hl", doc.id));
    let diff = if params.show_markers { doc.line_diff() } else { None };
    let diags = if params.show_diagnostics && lang != highlight::Lang::None {
        doc.diagnostics(lang)
    } else {
        Arc::new(Vec::new())
    };
    let extra: Vec<Cur> = doc.extra.clone();

    let mut changed = false;
    let mut info = (1usize, 1usize, 0usize);
    let mut new_extra = ExtraUpdate::Keep;
    let mut gutter_clicked = None;
    let panel_rect = ui.available_rect_before_wrap();
    ui.painter().rect_filled(panel_rect, 0.0, c_editor_bg);

    let mut area = egui::ScrollArea::both()
        .id_salt(("kiria_scroll", doc.id))
        .auto_shrink([false, false])
        .scroll([!params.word_wrap, true]);
    if let Some(y) = params.set_scroll {
        area = area.vertical_scroll_offset(y.max(0.0));
    }
    let sa = area.show_viewport(ui, |ui, viewport| {
            let origin = ui.cursor().min;
            let text_w = if params.word_wrap {
                (viewport.width() - gutter_w).max(120.0)
            } else {
                ((max_cols as f32 + 6.0) * char_w + 24.0).max(viewport.width() - gutter_w)
            };
            let rows_to_fill = (viewport.height() / row_h).ceil() as usize;

            // Paint slots behind the text: current line, then find matches.
            let line_slot = ui.painter().add(Shape::Noop);
            let match_slot = ui.painter().add(Shape::Noop);

            let wrap_on = params.word_wrap;
            let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap: f32| {
                let text = buf.as_str();
                let w = if wrap_on { wrap } else { f32::INFINITY };
                let mut h = DefaultHasher::new();
                text.hash(&mut h);
                (lang, pal, params.font_size.to_bits(), w.to_bits()).hash(&mut h);
                let key = h.finish();
                let cached = ui.data_mut(|d| d.get_temp::<(u64, Arc<LayoutJob>)>(cache_id));
                let job = match cached {
                    Some((k, job)) if k == key => job,
                    _ => {
                        let job = highlight::build_job(text, lang, &pal, &font, w);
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
            let text_rect = output.response.response.rect;

            // Primary caret (status bar + current line).
            let caret_rect = output.cursor_range.map(|r| {
                info = (r.primary.index.0, r.secondary.index.0, 0);
                galley.pos_from_cursor(r.primary).translate(off)
            });

            // Extra cursors: selections and carets.
            let mut shapes = Vec::new();
            for c in &extra {
                let (lo, hi) = (c.lo(), c.hi());
                if lo != hi {
                    let a = galley.pos_from_cursor(CCursor::new(lo)).translate(off);
                    let b = galley.pos_from_cursor(CCursor::new(hi)).translate(off);
                    if (a.min.y - b.min.y).abs() < 1.0 {
                        let r = Rect::from_min_max(a.min, egui::pos2(b.min.x, a.max.y));
                        shapes.push(Shape::rect_filled(r, 0.0, c_primary.gamma_multiply(0.35)));
                    } else {
                        let r = Rect::from_min_max(a.min, egui::pos2(a.min.x + 600.0, a.max.y));
                        shapes.push(Shape::rect_filled(r, 0.0, c_primary.gamma_multiply(0.35)));
                    }
                }
                let p = galley.pos_from_cursor(CCursor::new(c.head)).translate(off);
                shapes.push(Shape::line_segment(
                    [p.left_top(), p.left_bottom()],
                    Stroke::new(2.0, c_primary),
                ));
            }
            if !shapes.is_empty() {
                ui.painter().extend(shapes);
            }

            // Clicking elsewhere drops the extra cursors.
            let (primary_pressed, mid_pressed, mid_down, pointer) = ui.input(|i| {
                (
                    i.pointer.primary_pressed(),
                    i.pointer.button_pressed(PointerButton::Middle),
                    i.pointer.button_down(PointerButton::Middle),
                    i.pointer.interact_pos().or(i.pointer.hover_pos()),
                )
            });
            if primary_pressed && output.response.response.hovered() && !extra.is_empty() {
                new_extra = ExtraUpdate::Clear;
            }

            // Middle-button swipe: one cursor per row (column selection).
            let mid_id = Id::unique(("kiria_mid", doc.id));
            if mid_pressed {
                if let Some(p) = pointer.filter(|p| text_rect.contains(*p)) {
                    ui.data_mut(|d| d.insert_temp(mid_id, p));
                }
            }
            if mid_down {
                let start: Option<Pos2> = ui.data(|d| d.get_temp(mid_id));
                if let (Some(start), Some(cur)) = (start, pointer) {
                    if (cur - start).length() > 4.0 {
                        let (y0, y1) = (start.y.min(cur.y), start.y.max(cur.y));
                        let mut ranges: Vec<Cur> = Vec::new();
                        for placed in &galley.rows {
                            let ry = output.galley_pos.y + placed.pos.y;
                            let mid = ry + placed.rect().height() / 2.0;
                            if mid >= y0 - 1.0 && mid <= y1 + 1.0 {
                                let at = |x: f32| {
                                    galley
                                        .cursor_from_pos(egui::vec2(x - output.galley_pos.x, mid - output.galley_pos.y))
                                        .index
                                        .0
                                };
                                ranges.push(Cur::new(at(start.x), at(cur.x), false));
                            }
                        }
                        if !ranges.is_empty() {
                            let pi = if cur.y >= start.y { ranges.len() - 1 } else { 0 };
                            let mut p = ranges.remove(pi);
                            p.primary = true;
                            new_extra = ExtraUpdate::Set(ranges, p);
                        }
                    }
                }
            } else {
                ui.data_mut(|d| d.remove::<Pos2>(mid_id));
            }

            // Current-line highlight.
            if let Some(cr) = caret_rect.filter(|_| params.highlight_line) {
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

            // Indent guides: a faint line at every indent level of each row.
            if params.indent_guides {
                let tw = params.edit.tab_width.max(1);
                let faint = ui.visuals().text_color().gamma_multiply(0.24);
                let clip = ui.clip_rect();
                let mut guide = Vec::new();
                for placed in &galley.rows {
                    let ry = output.galley_pos.y + placed.pos.y;
                    if ry + row_h < clip.top() || ry > clip.bottom() {
                        continue;
                    }
                    let mut cols = 0usize;
                    for g in &placed.row.glyphs {
                        match g.chr {
                            ' ' => cols += 1,
                            '\t' => cols += tw - cols % tw,
                            _ => break,
                        }
                    }
                    let mut k = 0;
                    while k < cols {
                        let x = output.galley_pos.x + placed.pos.x + k as f32 * char_w;
                        guide.push(Shape::line_segment([egui::pos2(x, ry), egui::pos2(x, ry + row_h)], Stroke::new(1.0, faint)));
                        k += tw;
                    }
                }
                ui.painter().extend(guide);
            }

            // Matching bracket of the one next to the caret.
            if params.bracket_match {
                if let Some(idx) = output.cursor_range.filter(|r| r.is_empty()).map(|r| r.primary.index.0) {
                    if let Some((a, b)) = matching_bracket(&doc.text, idx) {
                        let mut boxes = Vec::new();
                        for at in [a, b] {
                            let r = galley.pos_from_cursor(CCursor::new(at)).translate(off);
                            let rr = Rect::from_min_size(r.min, egui::vec2(char_w, r.height()));
                            boxes.push(Shape::rect_filled(rr, 2.0, c_primary.gamma_multiply(0.22)));
                            boxes.push(Shape::rect_stroke(rr, 2.0, Stroke::new(1.0, c_primary.gamma_multiply(0.8)), egui::StrokeKind::Inside));
                        }
                        ui.painter().extend(boxes);
                    }
                }
            }

            // Wavy red lines under syntax problems.
            if !diags.is_empty() {
                let top_y = origin.y + viewport.min.y - row_h;
                let bot_y = origin.y + viewport.max.y + row_h;
                for d in diags.iter() {
                    let a = galley.pos_from_cursor(CCursor::new(d.start)).translate(off);
                    if a.min.y < top_y || a.min.y > bot_y {
                        continue;
                    }
                    let b = galley.pos_from_cursor(CCursor::new(d.end)).translate(off);
                    let same_row = (a.min.y - b.min.y).abs() < 1.0;
                    let x1 = if same_row { b.min.x.max(a.min.x + char_w) } else { a.min.x + char_w * (d.end - d.start).min(40) as f32 };
                    squiggle(ui.painter(), a.min.x, x1, a.max.y - 1.5, REMOVED);
                }
                if let Some(p) = pointer.filter(|p| text_rect.contains(*p)) {
                    let idx = galley.cursor_from_pos(p.to_vec2() - off).index.0;
                    if let Some(d) = diags.iter().find(|d| idx >= d.start && idx <= d.end && (d.end > d.start)) {
                        // Only while the pointer really is on the underlined text.
                        let a = galley.pos_from_cursor(CCursor::new(d.start)).translate(off);
                        if (p.y - a.min.y).abs() < row_h * 1.2 {
                            output.response.response.clone().on_hover_text(d.message.clone());
                        }
                    }
                }
            }

            // Language-server problems: underline, message after the line, hover.
            if !params.lsp.is_empty() {
                let top_y = origin.y + viewport.min.y - row_h;
                let bot_y = origin.y + viewport.max.y + row_h;
                let color = |severity: u8| match severity {
                    1 => REMOVED,
                    2 => MODIFIED,
                    _ => INFO,
                };
                let mut hover = Vec::new();
                let pointed = pointer
                    .filter(|p| text_rect.contains(*p))
                    .map(|p| (p, galley.cursor_from_pos(p.to_vec2() - off).index.0));
                for m in params.lsp {
                    let a = galley.pos_from_cursor(CCursor::new(m.start)).translate(off);
                    if a.min.y < top_y || a.min.y > bot_y {
                        continue;
                    }
                    let b = galley.pos_from_cursor(CCursor::new(m.end)).translate(off);
                    let same_row = (a.min.y - b.min.y).abs() < 1.0;
                    let x1 = if same_row { b.min.x.max(a.min.x + char_w) } else { a.min.x + char_w * 8.0 };
                    squiggle(ui.painter(), a.min.x, x1, a.max.y - 1.5, color(m.severity));
                    if let Some((p, idx)) = pointed {
                        if idx >= m.start && idx <= m.end.max(m.start + 1) && p.y >= a.min.y && p.y <= a.max.y {
                            hover.push(m.message.as_str());
                        }
                    }
                }
                if !hover.is_empty() {
                    output.response.response.clone().on_hover_text(hover.join("\n\n"));
                }
                // The worst problem of each line, written after its text.
                let mut worst: BTreeMap<usize, &Mark> = BTreeMap::new();
                for m in params.lsp {
                    let w = worst.entry(m.line).or_insert(m);
                    if m.severity < w.severity {
                        *w = m;
                    }
                }
                let note_font = FontId::proportional((params.font_size - 1.5).max(8.0));
                let mut line = 0usize;
                for placed in &galley.rows {
                    let y = output.galley_pos.y + placed.pos.y;
                    let last_row_of_line = placed.ends_with_newline || std::ptr::eq(placed, galley.rows.last().unwrap());
                    if last_row_of_line {
                        if let Some(m) = worst.get(&line).filter(|_| y >= top_y && y <= bot_y) {
                            let x = output.galley_pos.x + placed.pos.x + placed.row.size.x + char_w * 3.0;
                            ui.painter().text(
                                egui::pos2(x, y + row_h / 2.0),
                                Align2::LEFT_CENTER,
                                m.message.lines().next().unwrap_or_default(),
                                note_font.clone(),
                                color(m.severity).gamma_multiply(0.85),
                            );
                        }
                    }
                    if placed.ends_with_newline {
                        line += 1;
                    }
                }
            }

            // Sticky gutter: pinned to the left edge of the visible area.
            let g_left = origin.x + viewport.min.x;
            let g_top = origin.y + viewport.min.y;
            let g_bottom = origin.y + viewport.max.y;
            let gutter = Rect::from_min_max(
                egui::pos2(g_left, g_top),
                egui::pos2(g_left + gutter_w, g_bottom),
            );
            // Registered after the text so that it wins the click when they overlap.
            let hovered_line = params.breakpoints.and_then(|_| {
                let r = ui
                    .interact(gutter, id.with("gutter"), egui::Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                let p = r.hover_pos().or(r.interact_pointer_pos())?;
                let mut line = 1;
                for placed in &galley.rows {
                    let y = output.galley_pos.y + placed.pos.y;
                    if p.y >= y && p.y < y + placed.rect().height() {
                        if r.clicked() {
                            gutter_clicked = Some(line);
                        }
                        return Some(line);
                    }
                    line += usize::from(placed.ends_with_newline);
                }
                None
            });
            let painter = ui.painter();
            painter.rect_filled(gutter, 0.0, c_gutter_bg);
            painter.line_segment(
                [gutter.right_top(), gutter.right_bottom()],
                Stroke::new(1.0, c_line),
            );

            let num_font = FontId::monospace((params.font_size - 1.0).max(8.0));
            let mut line_idx = 0usize; // 0-based line of the current row
            let mut first_row_of_line = true;
            let rows = &galley.rows;
            for (ri, placed) in rows.iter().enumerate() {
                let y = output.galley_pos.y + placed.pos.y;
                let h = placed.rect().height();
                if y + h >= g_top && y <= g_bottom {
                    let active = caret_rect.is_some_and(|c| (c.min.y - y).abs() < 1.0);
                    if let Some(points) = params.breakpoints.filter(|_| first_row_of_line) {
                        let set = points.contains(&(line_idx + 1));
                        if set || hovered_line == Some(line_idx + 1) {
                            let alpha = if set { 1.0 } else { 0.4 };
                            let dot = egui::pos2(gutter.left() + 8.0, y + h / 2.0);
                            painter.circle_filled(dot, 4.5, REMOVED.gamma_multiply(alpha));
                        }
                    }
                    if first_row_of_line && params.show_line_numbers {
                        painter.text(
                            egui::pos2(gutter.right() - GUTTER_PAD, y + h / 2.0),
                            Align2::RIGHT_CENTER,
                            (line_idx + 1).to_string(),
                            num_font.clone(),
                            if active { c_num_active } else { c_num },
                        );
                    }
                    if let Some(d) = &diff {
                        let color = match d.marks.get(line_idx) {
                            Some(1) => Some(ADDED),
                            Some(2) => Some(MODIFIED),
                            _ => None,
                        };
                        if let Some(col) = color {
                            let bar = Rect::from_min_max(
                                egui::pos2(gutter.right() - 6.0, y),
                                egui::pos2(gutter.right() - 3.0, y + h),
                            );
                            painter.rect_filled(bar, 1.0, col);
                        }
                        if first_row_of_line && d.removed.contains(&line_idx) {
                            let x = gutter.right() - 1.0;
                            painter.add(Shape::convex_polygon(
                                vec![egui::pos2(x - 6.0, y - 3.5), egui::pos2(x - 6.0, y + 3.5), egui::pos2(x, y)],
                                REMOVED,
                                Stroke::NONE,
                            ));
                        }
                    }
                }
                first_row_of_line = placed.ends_with_newline;
                if placed.ends_with_newline {
                    line_idx += 1;
                }
                // A deletion at the very end of the file.
                if ri + 1 == rows.len() {
                    if let Some(d) = &diff {
                        if d.removed.contains(&line_count) && y <= g_bottom {
                            let x = gutter.right() - 1.0;
                            let yb = y + h;
                            painter.add(Shape::convex_polygon(
                                vec![egui::pos2(x - 6.0, yb - 3.5), egui::pos2(x - 6.0, yb + 3.5), egui::pos2(x, yb)],
                                REMOVED,
                                Stroke::NONE,
                            ));
                        }
                    }
                }
            }

            // Scroll the jump target into view (centred).
            if let Some(start) = jump_target {
                let r = galley.pos_from_cursor(CCursor::new(start)).translate(off);
                ui.scroll_to_rect(r.expand2(egui::vec2(40.0, row_h * 3.0)), Some(Align::Center));
            }
        });

    // Anything the widget changed itself (undo, OS paste, ...) invalidates extra cursors.
    if changed && !edited_by_us && !doc.extra.is_empty() {
        doc.extra.clear();
    }
    match new_extra {
        ExtraUpdate::Keep => {}
        ExtraUpdate::Clear => doc.extra.clear(),
        ExtraUpdate::Set(rest, primary) => {
            let mut st = TextEditState::load(&ctx, id).unwrap_or_default();
            st.cursor.set_char_range(Some(range_of(primary)));
            st.store(&ctx, id);
            doc.extra = rest;
            ctx.memory_mut(|m| m.request_focus(id));
        }
    }

    let (cur_char, other, _) = info;
    let problem = diags
        .iter()
        .find(|d| cur_char >= d.start && cur_char <= d.end.max(d.start))
        .map(|d| d.message.clone());
    let scroll = (sa.state.clamped_offset().y, (sa.content_size.y - sa.inner_rect.height()).max(0.0));
    doc.cursor_char = cur_char;
    let (line, col) = doc.line_col(cur_char);
    EditorOutput {
        changed: changed && !edited_by_us,
        line,
        col,
        selected: cur_char.abs_diff(other),
        lines: line_count,
        cursors: 1 + doc.extra.len(),
        scroll,
        problem,
        gutter_clicked,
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
        EditCommand::AddCursorAbove | EditCommand::AddCursorBelow => {}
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

/// The bracket pair at / just before char index `idx`: (this one, its partner), as char indexes.
fn matching_bracket(text: &str, idx: usize) -> Option<(usize, usize)> {
    // Only a window around the caret is looked at, so huge files stay cheap.
    const WINDOW: usize = 20_000;
    let start = idx.saturating_sub(WINDOW);
    let chars: Vec<char> = text.chars().skip(start).take(WINDOW * 2).collect();
    let at = |i: usize| i.checked_sub(start).and_then(|k| chars.get(k)).copied();
    let (pos, ch) = [idx, idx.wrapping_sub(1)]
        .into_iter()
        .filter(|p| *p != usize::MAX)
        .find_map(|p| at(p).filter(|c| "()[]{}".contains(*c)).map(|c| (p, c)))?;
    let (partner, forward) = match ch {
        '(' => (')', true),
        '[' => (']', true),
        '{' => ('}', true),
        ')' => ('(', false),
        ']' => ('[', false),
        _ => ('{', false),
    };
    let mut depth = 0i32;
    if forward {
        let mut i = pos;
        while let Some(c) = at(i) {
            if c == ch {
                depth += 1;
            } else if c == partner {
                depth -= 1;
                if depth == 0 {
                    return Some((pos, i));
                }
            }
            i += 1;
        }
    } else {
        let mut i = pos;
        loop {
            let c = at(i)?;
            if c == ch {
                depth += 1;
            } else if c == partner {
                depth -= 1;
                if depth == 0 {
                    return Some((pos, i));
                }
            }
            if i == 0 || i <= start {
                return None;
            }
            i -= 1;
        }
    }
    None
}

#[cfg(test)]
mod bracket_tests {
    use super::*;

    #[test]
    fn finds_partners_in_both_directions() {
        let t = "f(a[1], {b})";
        assert_eq!(matching_bracket(t, 1), Some((1, 11))); // caret right before '('
        assert_eq!(matching_bracket(t, 12), Some((11, 1))); // caret right after ')'
        assert_eq!(matching_bracket(t, 6), Some((5, 3)), "caret after the ']'");
        assert_eq!(matching_bracket("(((", 0), None);
        assert_eq!(matching_bracket("abc", 1), None);
        assert_eq!(matching_bracket("{ é }", 4), Some((4, 0)));
    }
}
