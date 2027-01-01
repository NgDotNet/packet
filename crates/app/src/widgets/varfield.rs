//! {{variable}} hover and autocomplete shared by single-line fields and the code editor.
use super::highlight::{self, Lang, Style, VarCtx};
use crate::theme::{self, pal};
use eframe::egui::{self, Id, Key, Modifiers, Response, RichText, Sense, Ui, text::{CCursor, CCursorRange}, vec2};

#[derive(Clone, Default)]
struct Popup { open: bool, selected: usize, dismissed_at: Option<usize> }

#[derive(Clone, Copy, PartialEq)]
enum Cmd { None, Up, Down, Accept, Close }

/// Call before adding the TextEdit so list navigation wins over cursor movement.
pub struct Completer { id: Id, cmd: Cmd, /** offer the `pm.` script API */ pub script: bool }

impl Completer {
    pub fn begin(ui: &mut Ui, id: Id) -> Self {
        let st: Popup = ui.data(|d| d.get_temp(id.with("ac"))).unwrap_or_default();
        let mut cmd = Cmd::None;
        // egui drops focus on Escape before widgets run; dismissing the list must keep the caret.
        if st.open && ui.memory(|m| m.had_focus_last_frame(id)) && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            cmd = Cmd::Close;
            ui.memory_mut(|m| m.request_focus(id));
        }
        if st.open && ui.memory(|m| m.has_focus(id)) {
            ui.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::ArrowDown) { cmd = Cmd::Down }
                if i.consume_key(Modifiers::NONE, Key::ArrowUp) { cmd = Cmd::Up }
                if i.consume_key(Modifiers::NONE, Key::Enter) || i.consume_key(Modifiers::NONE, Key::Tab) { cmd = Cmd::Accept }
            });
        }
        Self { id, cmd, script: false }
    }

    /// Returns true when a completion changed the text.
    pub fn end(self, ui: &mut Ui, out: &egui::text_edit::TextEditOutput, text: &mut String, vars: Option<&VarCtx>, words: &[&str]) -> bool {
        let key = self.id.with("ac");
        let mut st: Popup = ui.data(|d| d.get_temp(key)).unwrap_or_default();
        let resp: &Response = &out.response.response;
        let mut changed = false;
        if let Some(v) = vars { hover(ui, out, text, v); }
        let was_hovered: bool = ui.data(|d| d.get_temp(key.with("hover"))).unwrap_or(false);
        let cursor = out.cursor_range.map(|r| r.primary.index.0);
        let ctx_cursor = cursor.or_else(|| ui.data(|d| d.get_temp(key.with("cursor"))));
        if let Some(c) = cursor { ui.data_mut(|d| d.insert_temp(key.with("cursor"), c)); }
        let active = resp.has_focus() || (st.open && was_hovered);
        let mut items: Vec<(String, String)> = vec![];
        let mut replace = 0..0;
        let mut braces = false;
        let mut api = false;
        if let (true, Some(c)) = (active, ctx_cursor) {
            let at = text.char_indices().nth(c).map_or(text.len(), |x| x.0);
            let before = &text[..at];
            if let (Some(v), Some(open)) = (vars.filter(|v| v.autocomplete), before.rfind("{{")) {
                let partial = &before[open + 2..];
                if !partial.contains(['}', '{', '\n']) {
                    let q = partial.trim().to_lowercase();
                    items = v.names().into_iter().filter(|(n, _)| n.to_lowercase().contains(&q)).take(40).map(|(n, s)| (n, s.to_string())).collect();
                    replace = open + 2..at;
                    braces = true;
                }
            }
            if !braces && self.script {
                let from = script_token(before);
                let token = &before[from..];
                if token.starts_with("pm.") {
                    items = packet_script::api().iter().filter(|i| i.name.starts_with(token) && i.name != token).take(40).map(|i| (i.name.to_string(), i.signature.to_string())).collect();
                    replace = from..at;
                    api = true;
                }
            }
            if !braces && !self.script && !words.is_empty() && !text.is_empty() {
                let q = text.to_lowercase();
                items = words.iter().filter(|w| w.to_lowercase().contains(&q) && !w.eq_ignore_ascii_case(text)).take(12).map(|w| (w.to_string(), String::new())).collect();
                replace = 0..text.len();
            }
        }
        // Only open in response to typing, not merely by focusing an existing value.
        if resp.changed() { st.open = true; st.dismissed_at = None; st.selected = 0; }
        if !active || items.is_empty() { st.open = false; }
        match self.cmd {
            Cmd::Down if !items.is_empty() => st.selected = (st.selected + 1) % items.len(),
            Cmd::Up if !items.is_empty() => st.selected = (st.selected + items.len() - 1) % items.len(),
            Cmd::Close => st.open = false,
            _ => {}
        }
        let mut accept = (self.cmd == Cmd::Accept && st.open).then_some(st.selected);
        let mut hovered = false;
        if st.open {
            st.selected = st.selected.min(items.len() - 1);
            let p = pal(ui.ctx());
            let at = out.cursor_range.map(|r| out.galley.pos_from_cursor(r.primary)).map_or(resp.rect.left_bottom(), |r| out.galley_pos + r.left_bottom().to_vec2());
            let area = egui::Area::new(key.with("area")).order(egui::Order::Foreground).fixed_pos(at + vec2(0.0, 6.0)).constrain(true).show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).inner_margin(4).show(ui, |ui| {
                    let w = if api { 420.0 } else { 300.0 };
                    ui.set_width(w);
                    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                        for (i, (name, note)) in items.iter().enumerate() {
                            let (rect, r) = ui.allocate_exact_size(vec2(w, 24.0), Sense::click());
                            if i == st.selected || r.hovered() { ui.painter().rect_filled(rect, theme::RADIUS_SMALL, p.hover); }
                            if i == st.selected && matches!(self.cmd, Cmd::Up | Cmd::Down) { ui.scroll_to_rect(rect, None); }
                            super::paint_text(ui.painter(), rect.left_center() + vec2(8.0, 0.0), w - 100.0, name, theme::mono(12.0), p.text);
                            ui.painter().text(rect.right_center() - vec2(8.0, 0.0), egui::Align2::RIGHT_CENTER, note, theme::ui_font(11.0), p.faint);
                            if r.clicked() { accept = Some(i); }
                        }
                    });
                });
            });
            hovered = area.response.contains_pointer();
        }
        if let Some((name, _)) = accept.and_then(|i| items.get(i)) {
            let mut insert = name.clone();
            if braces && !text[replace.end..].starts_with("}}") { insert.push_str("}}"); }
            let mut caret = text[..replace.start].chars().count() + insert.chars().count();
            let open = api && accept.and_then(|i| items.get(i)).is_some_and(|x| !x.1.is_empty()) && !text[replace.end..].starts_with('(');
            if open {
                insert.push_str("()");
                if items.get(accept.unwrap_or(0)).is_some_and(|x| x.1 == "()") { caret += 2; } else { caret += 1; }
            }
            text.replace_range(replace, &insert);
            if braces && !insert.ends_with("}}") { caret += 2; }
            let mut state = out.state.clone();
            state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(caret))));
            state.store(ui.ctx(), self.id);
            resp.request_focus();
            st.open = false;
            changed = true;
        }
        ui.data_mut(|d| { d.insert_temp(key, st); d.insert_temp(key.with("hover"), hovered); });
        changed
    }
}

/// Start of the dotted identifier that ends at the caret.
fn script_token(before: &str) -> usize {
    before.char_indices().rev().take_while(|(_, c)| c.is_ascii_alphanumeric() || *c == '_' || *c == '.').last().map_or(before.len(), |x| x.0)
}

fn hover(ui: &mut Ui, out: &egui::text_edit::TextEditOutput, text: &str, vars: &VarCtx) {
    let Some(pos) = ui.ctx().pointer_hover_pos().filter(|p| out.text_clip_rect.contains(*p) && out.response.response.contains_pointer()) else { return };
    let rel = pos - out.galley_pos;
    let c = out.galley.cursor_from_pos(rel);
    // cursor_from_pos clamps to line ends; require the pointer to be near the glyph.
    if (out.galley.pos_from_cursor(c).center() - rel.to_pos2()).length() > 16.0 { return; }
    let at = text.char_indices().nth(c.index.0).map_or(text.len(), |x| x.0);
    let Some((_, name)) = highlight::var_spans(text).into_iter().find(|(r, _)| r.contains(&at)) else { return };
    let (ok, body) = vars.describe(name);
    let p = pal(ui.ctx());
    egui::Tooltip::always_open(ui.ctx().clone(), ui.layer_id(), out.response.response.id.with("var"), egui::PopupAnchor::Pointer).gap(12.0).show(|ui| {
        ui.label(theme::semibold(name).color(if ok { p.info } else { p.error }));
        ui.label(RichText::new(body).monospace().size(12.0));
    });
}

pub struct Field<'a> {
    pub id: Id,
    pub hint: &'a str,
    pub vars: Option<&'a VarCtx>,
    pub words: &'a [&'a str],
    pub width: f32,
    pub framed: bool,
    pub size: f32,
    pub password: bool,
}
impl<'a> Field<'a> {
    pub fn new(id: Id) -> Self { Self { id, hint: "", vars: None, words: &[], width: f32::INFINITY, framed: true, size: 12.5, password: false } }
    pub fn vars(mut self, v: &'a VarCtx) -> Self { self.vars = Some(v); self }
    pub fn hint(mut self, h: &'a str) -> Self { self.hint = h; self }
    pub fn width(mut self, w: f32) -> Self { self.width = w; self }
    pub fn words(mut self, w: &'a [&'a str]) -> Self { self.words = w; self }
    pub fn bare(mut self) -> Self { self.framed = false; self }
    pub fn size(mut self, s: f32) -> Self { self.size = s; self }
    pub fn password(mut self, p: bool) -> Self { self.password = p; self }

    /// Single-line editor with variable colouring. `response.changed()` covers typing;
    /// completion acceptance is reported in the bool.
    pub fn show(self, ui: &mut Ui, text: &mut String) -> (Response, bool) {
        let p = pal(ui.ctx());
        let completer = Completer::begin(ui, self.id);
        let font = theme::mono(self.size);
        let style = Style { palette: p, font: font.clone(), lang: Lang::Text, vars: self.vars, matches: &[], current: None };
        let password = self.password;
        let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, _w: f32| {
            let mut job = if password { highlight::layout(&"•".repeat(buf.as_str().chars().count()), &Style { vars: None, font: style.font.clone(), ..style }) } else { highlight::layout(buf.as_str(), &style) };
            job.wrap.max_width = f32::INFINITY;
            ui.fonts_mut(|f| f.layout_job(job))
        };
        let mut te = egui::TextEdit::singleline(text).id(self.id).font(font.clone()).layouter(&mut layouter).desired_width(self.width)
            .hint_text(RichText::new(self.hint.to_owned()).color(p.faint).font(font.clone())).margin(egui::Margin::symmetric(8, 5));
        if !self.framed { te = te.frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(8, 5))); }
        let out = te.show(ui);
        let changed = completer.end(ui, &out, text, self.vars, self.words) || out.response.response.changed();
        (out.response.response.clone(), changed)
    }
}
