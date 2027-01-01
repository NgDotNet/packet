//! Code editor: highlighting, line numbers, search, {{variable}} marks and completion.
use super::{Icon, editing::{self, Sel}, folding::{self, Folds}, highlight::{self, Lang, Style, VarCtx}, icon_button, icons, varfield::Completer};
use crate::theme::{self, pal};
use eframe::egui::{self, Id, Key, Modifiers, RichText, Sense, Stroke, Ui, vec2};

/// Editor behaviour from the settings, published through egui's data store so callers need not pass it.
#[derive(Clone, Debug)]
pub struct Prefs { pub indent: String, pub auto_close: bool }
impl Default for Prefs { fn default() -> Self { Self { indent: "    ".into(), auto_close: true } } }
pub fn set_prefs(ctx: &egui::Context, p: Prefs) { ctx.data_mut(|d| d.insert_temp(Id::unique("editor-prefs"), p)); }

/// True while a code editor has the keyboard, so that it gets its own shortcuts.
pub fn has_focus(ctx: &egui::Context) -> bool {
    let code: Option<Id> = ctx.data(|d| d.get_temp(Id::unique("code-focused")));
    code.is_some() && ctx.memory(|m| m.focused()) == code
}

fn comment_tokens(lang: Lang) -> (&'static str, &'static str) {
    match lang { Lang::Yaml | Lang::GraphQl => ("#", ""), Lang::Xml | Lang::Html | Lang::Markdown => ("<!--", "-->"), Lang::Css => ("/*", "*/"), _ => ("//", "") }
}

const FOLD: Modifiers = if cfg!(target_os = "macos") { Modifiers::ALT } else { Modifiers { alt: true, ctrl: false, shift: false, mac_cmd: false, command: true } };

fn selection(ui: &Ui, id: Id, text: &str) -> Option<Sel> {
    let r = egui::TextEdit::load_state(ui.ctx(), id)?.cursor.char_range()?;
    let n = text.chars().count();
    let (a, b) = (r.primary.index.0.min(n), r.secondary.index.0.min(n));
    Some((a.min(b), a.max(b)))
}
fn set_selection(ui: &Ui, id: Id, (a, b): Sel) {
    let mut st = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(a), egui::text::CCursor::new(b))));
    egui::TextEdit::store_state(ui.ctx(), id, st);
}

/// Keys that edit the text before the text field sees them.
fn edit_keys(ui: &mut Ui, id: Id, lang: Lang, text: &mut String, prefs: &Prefs) {
    let Some(mut sel) = selection(ui, id, text) else { return };
    let before = sel;
    let (open, close) = comment_tokens(lang);
    ui.input_mut(|i| {
        const CS: Modifiers = Modifiers { alt: false, ctrl: false, shift: true, mac_cmd: false, command: true };
        if i.consume_key(CS, Key::D) { sel = editing::duplicate_lines(text, sel); }
        if i.consume_key(Modifiers::COMMAND, Key::D) { sel = editing::delete_lines(text, sel); }
        if i.consume_key(Modifiers::COMMAND, Key::Slash) { sel = editing::toggle_comment(text, sel, open, close); }
        if i.consume_key(Modifiers::COMMAND, Key::B) {
            match lang { Lang::Json => *text = format_json(text, &prefs.indent), Lang::Xml => *text = crate::views::response::format_xml(text), _ => {} }
        }
        if i.consume_key(Modifiers::SHIFT, Key::Tab) { sel = editing::indent(text, sel, &prefs.indent, true); }
        if i.consume_key(Modifiers::NONE, Key::Tab) { sel = editing::indent(text, sel, &prefs.indent, false); }
        if i.consume_key(Modifiers::NONE, Key::Enter) { sel = editing::enter(text, sel, &prefs.indent); }
        if prefs.auto_close {
            if i.events.iter().any(|e| matches!(e, egui::Event::Key { key: Key::Backspace, pressed: true, modifiers, .. } if modifiers.is_none()))
                && let Some(s) = editing::backspace(text, sel)
            {
                sel = s;
                i.consume_key(Modifiers::NONE, Key::Backspace);
            }
            i.events.retain(|e| {
                let egui::Event::Text(t) = e else { return true };
                let mut c = t.chars();
                match (c.next(), c.next()) {
                    (Some(c), None) => match editing::type_char(text, sel, c) { Some(s) => { sel = s; false } None => true },
                    _ => true,
                }
            });
        }
    });
    if sel != before { set_selection(ui, id, sel); }
}

#[derive(Clone, Default)]
struct Search { open: bool, query: String, current: usize, jump: bool }

pub struct Code<'a> {
    pub id: Id,
    pub lang: Lang,
    pub vars: Option<&'a VarCtx>,
    pub wrap: bool,
    pub hint: &'a str,
    pub height: f32,
    /// (1-based line, message) to highlight.
    pub marks: Vec<(u32, String)>,
    pub goto: Option<u32>,
}

impl<'a> Code<'a> {
    pub fn new(id: Id, lang: Lang) -> Self { Self { id, lang, vars: None, wrap: true, hint: "", height: f32::INFINITY, marks: vec![], goto: None } }
    pub fn vars(mut self, v: &'a VarCtx) -> Self { self.vars = Some(v); self }
    pub fn wrap(mut self, w: bool) -> Self { self.wrap = w; self }
    pub fn hint(mut self, h: &'a str) -> Self { self.hint = h; self }
    pub fn height(mut self, h: f32) -> Self { self.height = h; self }
    pub fn marks(mut self, m: Vec<(u32, String)>) -> Self { self.marks = m; self }
    pub fn goto(mut self, line: Option<u32>) -> Self { self.goto = line; self }

    pub fn show(self, ui: &mut Ui, outer: &mut String) -> bool {
        let text = &mut *outer;
        let p = pal(ui.ctx());
        let skey = self.id.with("search");
        let mut search: Search = ui.data(|d| d.get_temp(skey)).unwrap_or_default();
        let focused = ui.memory(|m| m.has_focus(self.id) || m.has_focus(skey.with("q")));
        let height = self.height.min(ui.available_height() - 8.0).max(80.0);
        if focused && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) {
            search.open = true;
            ui.memory_mut(|m| m.request_focus(skey.with("q")));
        }
        let mut completer = Completer::begin(ui, self.id);
        completer.script = self.lang == Lang::JavaScript;
        let fkey = self.id.with("folds");
        let mut folds: Folds = ui.data(|d| d.get_temp(fkey)).unwrap_or_default();
        // An outside change (format, snippet, reload) invalidates the folded view.
        if folds.active() && folding::expand(&folds.view, &folds.hidden) != *text { folds = Default::default(); }
        let original = text.clone();
        let mut view = if folds.active() { std::mem::take(&mut folds.view) } else { std::mem::take(text) };
        let by_indent = matches!(self.lang, Lang::Xml | Lang::Html | Lang::Yaml);
        if ui.memory(|m| m.has_focus(self.id)) {
            ui.data_mut(|d| d.insert_temp(Id::unique("code-focused"), self.id));
            let prefs: Prefs = ui.data(|d| d.get_temp(Id::unique("editor-prefs"))).unwrap_or_default();
            let line = selection(ui, self.id, &view).map(|s| view.chars().take(s.0).filter(|&c| c == '\n').count());
            let folded_keys = ui.input_mut(|i| {
                let shift = FOLD | Modifiers::SHIFT;
                let k = if i.consume_key(shift, Key::Num0) { folds.unfold_all(&mut view); true }
                    else if i.consume_key(FOLD, Key::Num0) { folds.fold_all(&mut view, by_indent); true }
                    else if i.consume_key(shift, Key::L) { if let Some(l) = line { folds.unfold_line(&mut view, l); } true }
                    else if i.consume_key(FOLD, Key::L) {
                        // The innermost block around the caret.
                        if let Some(l) = line && let Some((_, r)) = folding::regions(&view, by_indent).into_iter().rfind(|(n, r)| *n <= l && view[..r.end].matches('\n').count() >= l) { folds.fold(&mut view, r); }
                        true
                    } else { false };
                // Option+key also types a character on macOS.
                if k { i.events.retain(|e| !matches!(e, egui::Event::Text(_))); }
                k
            });
            if !folded_keys { edit_keys(ui, self.id, self.lang, &mut view, &prefs); }
        }
        if (search.open || self.goto.is_some()) && folds.active() { folds.unfold_all(&mut view); }
        if let Some(target) = self.goto {
            // The caret goes to the start of the line so typing continues there.
            let at = view.split('\n').take(target.saturating_sub(1) as usize).map(|l| l.chars().count() + 1).sum::<usize>().min(view.chars().count());
            set_selection(ui, self.id, (at, at));
            ui.memory_mut(|m| m.request_focus(self.id));
        }
        let text = &mut view;
        let mut changed = false;
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        egui::Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.border)).corner_radius(theme::RADIUS).inner_margin(1).show(ui, |ui| {
            let mut used = 0.0;
            let matches = if search.open { highlight::find_all(text, &search.query) } else { vec![] };
            if search.open {
                search.current = search.current.min(matches.len().saturating_sub(1));
                used = search_bar(ui, skey, &mut search, matches.len());
            }
            let lines = text.bytes().filter(|&b| b == b'\n').count() + 1 + if folds.active() { folds.extra_lines(text) } else { 0 };
            let gutter = 30.0 + 7.5 * (lines.to_string().len().max(2) as f32);
            let inner = height - used - 4.0;
            egui::ScrollArea::both().id_salt(self.id).max_height(inner).auto_shrink(false).show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let (grect, _) = ui.allocate_exact_size(vec2(gutter, inner), Sense::hover());
                    let current = (!matches.is_empty()).then_some(search.current);
                    let style = Style { palette: p, font: font.clone(), lang: self.lang, vars: self.vars, matches: &matches, current };
                    let wrap = self.wrap;
                    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, w: f32| {
                        let mut job = highlight::layout(buf.as_str(), &style);
                        job.wrap.max_width = if wrap { w } else { f32::INFINITY };
                        ui.fonts_mut(|f| f.layout_job(job))
                    };
                    let row_h = ui.fonts_mut(|f| f.row_height(&font));
                    let out = egui::TextEdit::multiline(text).id(self.id).font(font.clone()).code_editor().layouter(&mut layouter)
                        .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(6, 6)))
                        .hint_text(RichText::new(self.hint.to_owned()).color(p.faint).monospace())
                        .desired_width(if wrap { ui.available_width() } else { f32::INFINITY })
                        .desired_rows(((inner - 12.0) / row_h).floor().max(1.0) as usize)
                        .show(ui);
                    changed |= out.response.response.changed();
                    let clip = ui.clip_rect();
                    let regions = folding::regions(text, by_indent);
                    let mut toggle = None;
                    let mut line = 1;
                    let mut view_line = 0;
                    let mut first = true;
                    let view_lines: Vec<&str> = text.split('\n').collect();
                    let pointer_in_gutter = ui.rect_contains_pointer(egui::Rect::from_x_y_ranges(grect.x_range(), clip.y_range()));
                    for row in &out.galley.rows {
                        let y = out.galley_pos.y + row.pos.y;
                        let source = view_lines.get(view_line).copied().unwrap_or("");
                        let mark = self.marks.iter().find(|m| m.0 as usize == line);
                        if first && self.goto.is_some_and(|g| g as usize == line) { ui.scroll_to_rect(egui::Rect::from_min_size(egui::pos2(grect.left(), y), vec2(1.0, row_h)), Some(egui::Align::Center)); }
                        if first && y + row_h >= clip.top() && y <= clip.bottom() {
                            if let Some((_, message)) = mark {
                                let band = egui::Rect::from_min_max(egui::pos2(grect.left(), y), egui::pos2(clip.right(), y + row_h));
                                ui.painter().rect_filled(band, 0, theme::alpha(p.error, 34));
                                ui.interact(egui::Rect::from_min_size(band.min, vec2(grect.width() - 16.0, row_h)), self.id.with(("mark", line)), Sense::hover()).on_hover_text(message);
                            }
                            ui.painter().text(egui::pos2(grect.right() - 18.0, y + row_h / 2.0), egui::Align2::RIGHT_CENTER, line, theme::mono(11.0), if mark.is_some() { p.error } else { p.faint });
                            let folded = folds.is_folded(source);
                            let region = regions.iter().find(|r| r.0 == view_line);
                            if folded || region.is_some() {
                                let hit = egui::Rect::from_min_size(egui::pos2(grect.right() - 15.0, y), vec2(13.0, row_h));
                                let r = ui.interact(hit, self.id.with(("fold", view_line)), Sense::click()).on_hover_text(if folded { "Unfold" } else { "Fold" });
                                if folded || pointer_in_gutter {
                                    icons::paint(ui.painter(), egui::Rect::from_center_size(hit.center(), vec2(10.0, 10.0)), if folded { Icon::ChevronRight } else { Icon::ChevronDown }, if r.hovered() { p.text } else { p.faint });
                                }
                                if r.clicked() { toggle = Some((view_line, folded, region.map(|r| r.1.clone()))); }
                            }
                        }
                        first = row.ends_with_newline;
                        if first {
                            line += 1 + if folds.active() { folds.extra_lines(source) } else { 0 };
                            view_line += 1;
                        }
                    }
                    ui.painter().line_segment([egui::pos2(grect.right() - 1.0, clip.top()), egui::pos2(grect.right() - 1.0, clip.bottom())], Stroke::new(1.0, p.border));
                    if search.jump && let Some(m) = matches.get(search.current) {
                        let c = egui::text::CCursor::new(text[..m.start].chars().count());
                        let r = out.galley.pos_from_cursor(c).translate(out.galley_pos.to_vec2());
                        ui.scroll_to_rect(r, Some(egui::Align::Center));
                        search.jump = false;
                    }
                    changed |= completer.end(ui, &out, text, self.vars, &[]);
                    match toggle {
                        Some((l, true, _)) => { folds.unfold_line(text, l); ui.ctx().request_repaint(); }
                        Some((_, false, Some(r))) => { folds.fold(text, r); ui.ctx().request_repaint(); }
                        _ => {}
                    }
                });
            });
        });
        ui.data_mut(|d| d.insert_temp(skey, search));
        let full = if folds.active() { folding::expand(&view, &folds.hidden) } else { view.clone() };
        if folds.active() { folds.view = view; }
        let changed = changed || full != original;
        *outer = full;
        ui.data_mut(|d| d.insert_temp(fkey, folds));
        changed
    }
}

fn search_bar(ui: &mut Ui, key: Id, s: &mut Search, count: usize) -> f32 {
    let p = pal(ui.ctx());
    let r = ui.horizontal(|ui| {
        ui.add_space(6.0);
        let q = ui.add(egui::TextEdit::singleline(&mut s.query).id(key.with("q")).hint_text("Find").desired_width(220.0));
        if q.changed() { s.current = 0; s.jump = true; }
        let enter = q.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let back = ui.input(|i| i.modifiers.shift);
        ui.label(RichText::new(if count == 0 { "No results".into() } else { format!("{} / {count}", s.current + 1) }).size(12.0).color(p.dim));
        let prev = icon_button(ui, Icon::ChevronRight, "Next match").clicked();
        if count > 0 && (prev || enter) { s.current = (s.current + if back && enter { count - 1 } else { 1 }) % count; s.jump = true; }
        if enter { q.request_focus(); }
        if icon_button(ui, Icon::Close, "Close").clicked() || (q.has_focus() || q.lost_focus()) && ui.input(|i| i.key_pressed(Key::Escape)) { s.open = false; }
    });
    r.response.rect.height() + 4.0
}

/// Opens the editor's find bar from a toolbar button.
pub fn open_search(ui: &Ui, id: Id) {
    let key = id.with("search");
    ui.data_mut(|d| { let mut s: Search = d.get_temp(key).unwrap_or_default(); s.open = !s.open; d.insert_temp(key, s); });
    ui.memory_mut(|m| m.request_focus(key.with("q")));
}

/// Re-indents JSON-like text without parsing, so `{{variables}}` and comments survive.
pub fn format_json(src: &str, unit: &str) -> String {
    let mut out = String::with_capacity(src.len() * 2);
    let mut it = src.chars().peekable();
    let mut depth = 0usize;
    let nl = |out: &mut String, depth: usize| { out.push('\n'); for _ in 0..depth { out.push_str(unit); } };
    while let Some(c) = it.next() {
        match c {
            '"' => {
                out.push(c);
                while let Some(d) = it.next() {
                    out.push(d);
                    if d == '\\' { if let Some(e) = it.next() { out.push(e); } } else if d == '"' { break; }
                }
            }
            '{' | '[' if c == '{' && it.peek() == Some(&'{') => {
                out.push(c);
                let mut closes = 0;
                for d in it.by_ref() { out.push(d); closes = if d == '}' { closes + 1 } else { 0 }; if closes == 2 { break; } }
            }
            '{' | '[' => {
                out.push(c);
                while it.peek().is_some_and(|d| d.is_whitespace()) { it.next(); }
                if it.peek() == Some(&if c == '{' { '}' } else { ']' }) { out.push(it.next().unwrap()); } else { depth += 1; nl(&mut out, depth); }
            }
            '}' | ']' => { depth = depth.saturating_sub(1); nl(&mut out, depth); out.push(c); }
            ',' => { out.push(c); nl(&mut out, depth); }
            ':' => out.push_str(": "),
            '/' if it.peek() == Some(&'/') => {
                out.push(c);
                while let Some(&d) = it.peek() { if d == '\n' { break; } out.push(d); it.next(); }
                nl(&mut out, depth);
            }
            c if c.is_whitespace() => {
                while it.peek().is_some_and(|d| d.is_whitespace()) { it.next(); }
                let word = |d: char| d.is_alphanumeric() || d == '}';
                if out.chars().last().is_some_and(word) && it.peek().is_some_and(|&d| d.is_alphanumeric()) { out.push(' '); }
            }
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::format_json;
    #[test] fn formats_and_keeps_variables() {
        assert_eq!(format_json(r#"{"a":[1,2],"b":{},"c":{{v}},"d":"x, y"}"#, "  "), "{\n  \"a\": [\n    1,\n    2\n  ],\n  \"b\": {},\n  \"c\": {{v}},\n  \"d\": \"x, y\"\n}");
    }
}
