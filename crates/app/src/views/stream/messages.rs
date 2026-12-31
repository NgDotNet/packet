//! The message timeline shared by every protocol: bounded log, filters, expandable rows, export.
use crate::{state::AppState, theme::{self, pal}, widgets::{self, Icon, highlight::{self, Lang, Style}}};
use packet_core::*;
use eframe::egui::{self, Color32, Id, Rect, RichText, Sense, Stroke, Ui, UiBuilder, pos2, vec2};
use std::collections::{HashMap, HashSet, VecDeque};

pub const MAX_ENTRIES: usize = 5000;
pub const MAX_BYTES: usize = 32 << 20;
const ROW_H: f32 = 30.0;
/// Expanded rows lay out at most this much; Copy and Export keep everything.
const SHOWN_CHARS: usize = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { Sent, Received, Info, Error, Open, Closed }

#[derive(Clone, Debug)]
pub struct Entry { pub seq: u64, pub at_ms: i64, pub kind: Kind, pub label: String, pub text: String, pub binary: Option<Vec<u8>>, pub meta: Vec<KeyValue> }

impl Entry {
    fn size(&self) -> usize { 96 + self.label.len() + self.text.len() + self.binary.as_ref().map_or(0, Vec::len) + self.meta.iter().map(|m| m.key.len() + m.value.len()).sum::<usize>() }
    fn matches(&self, needle: &str) -> bool {
        needle.is_empty() || [&self.label, &self.text].into_iter().chain(self.meta.iter().flat_map(|m| [&m.key, &m.value])).any(|s| s.to_lowercase().contains(needle))
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Filter { #[default] All, Sent, Received, System }

#[derive(Default)]
pub struct Log {
    pub entries: VecDeque<Entry>,
    bytes: usize,
    pub dropped: usize,
    next: u64,
    pub filter: Filter,
    pub search: String,
    pub expanded: HashSet<u64>,
    heights: HashMap<u64, f32>,
    /// Indices of the visible entries, recomputed when `key` changes.
    shown: Vec<usize>,
    key: (u64, usize, usize, u8, String),
    jump: bool,
}

impl Log {
    pub fn push(&mut self, kind: Kind, at_ms: i64, label: impl Into<String>, text: impl Into<String>, binary: Option<Vec<u8>>, meta: Vec<KeyValue>) {
        self.next += 1;
        let e = Entry { seq: self.next, at_ms, kind, label: label.into(), text: text.into(), binary, meta };
        self.bytes += e.size();
        self.entries.push_back(e);
        while self.entries.len() > 1 && (self.entries.len() > MAX_ENTRIES || self.bytes > MAX_BYTES) {
            if let Some(old) = self.entries.pop_front() {
                self.bytes -= old.size();
                self.expanded.remove(&old.seq);
                self.heights.remove(&old.seq);
                self.dropped += 1;
            }
        }
    }

    pub fn event(&mut self, event: &SessionEvent) {
        let now = chrono::Utc::now().timestamp_millis();
        match event {
            SessionEvent::Connected { detail } => self.push(Kind::Open, now, "connected", detail.clone(), None, vec![]),
            SessionEvent::Sent(m) => self.push(Kind::Sent, m.at_ms, m.label.clone(), m.text.clone(), m.binary.clone(), m.meta.clone()),
            SessionEvent::Received(m) => self.push(Kind::Received, m.at_ms, m.label.clone(), m.text.clone(), m.binary.clone(), m.meta.clone()),
            SessionEvent::Info(s) => self.push(Kind::Info, now, "info", s.clone(), None, vec![]),
            SessionEvent::Error(s) => self.push(Kind::Error, now, "error", s.clone(), None, vec![]),
            SessionEvent::Closed { reason } => self.push(Kind::Closed, now, "closed", reason.clone(), None, vec![]),
        }
    }

    pub fn clear(&mut self) {
        let (filter, search, next) = (self.filter, std::mem::take(&mut self.search), self.next);
        *self = Log { filter, search, next, ..Default::default() };
    }

    fn refresh(&mut self) {
        let key = (self.next, self.dropped, self.entries.len(), self.filter as u8, self.search.to_lowercase());
        if key == self.key { return; }
        let needle = &key.4;
        self.shown = self.entries.iter().enumerate().filter(|(_, e)| match self.filter {
            Filter::All => true,
            Filter::Sent => e.kind == Kind::Sent,
            Filter::Received => e.kind == Kind::Received,
            Filter::System => !matches!(e.kind, Kind::Sent | Kind::Received),
        } && e.matches(needle)).map(|(i, _)| i).collect();
        self.key = key;
    }

    pub fn export_json(&self) -> String {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let rows: Vec<serde_json::Value> = self.entries.iter().map(|e| {
            let mut v = serde_json::json!({
                "time": time_text(e.at_ms, true), "direction": format!("{:?}", e.kind).to_lowercase(), "label": e.label, "text": e.text,
            });
            if let Some(b) = &e.binary { v["binary_base64"] = STANDARD.encode(b).into(); }
            if !e.meta.is_empty() { v["meta"] = e.meta.iter().map(|m| (m.key.clone(), serde_json::Value::from(m.value.clone()))).collect::<serde_json::Map<_, _>>().into(); }
            v
        }).collect();
        serde_json::to_string_pretty(&rows).unwrap_or_default()
    }
}

pub fn time_text(at_ms: i64, date: bool) -> String {
    let t = chrono::DateTime::from_timestamp_millis(at_ms).unwrap_or_default().with_timezone(&chrono::Local);
    t.format(if date { "%Y-%m-%dT%H:%M:%S%.3f%:z" } else { "%H:%M:%S%.3f" }).to_string()
}

pub fn hex_dump(b: &[u8]) -> String {
    let mut out = String::new();
    for (i, row) in b.chunks(16).take(256).enumerate() {
        let hex: Vec<String> = row.iter().map(|x| format!("{x:02x}")).collect();
        let text: String = row.iter().map(|&x| if (32..127).contains(&x) { x as char } else { '.' }).collect();
        out.push_str(&format!("{:08x}  {:<47}  {text}\n", i * 16, hex.join(" ")));
    }
    if b.len() > 4096 { out.push_str(&format!("… {} more bytes\n", b.len() - 4096)); }
    out.pop();
    out
}

/// Pretty form when the text is a JSON object or array.
pub fn pretty_json(text: &str) -> Option<String> {
    let t = text.trim_start();
    if !(t.starts_with('{') || t.starts_with('[')) { return None; }
    serde_json::from_str::<serde_json::Value>(t).ok().and_then(|v| serde_json::to_string_pretty(&v).ok())
}

pub fn code_block(ui: &mut Ui, text: &str, lang: Lang) {
    let p = pal(ui.ctx());
    let font = theme::mono(12.0);
    let style = Style { palette: p, font, lang, vars: None, matches: &[], current: None };
    let mut job = highlight::layout(text, &style);
    job.wrap.max_width = ui.available_width();
    job.wrap.break_anywhere = false;
    ui.add(egui::Label::new(job).selectable(true));
}

fn arrow(ui: &Ui, center: egui::Pos2, kind: Kind, color: Color32) {
    let p = ui.painter();
    let s = Stroke::new(1.5, color);
    match kind {
        Kind::Sent | Kind::Received => {
            let d = if kind == Kind::Sent { -1.0 } else { 1.0 };
            p.line_segment([center - vec2(0.0, 5.0), center + vec2(0.0, 5.0)], s);
            let tip = center + vec2(0.0, 5.0 * d);
            p.line_segment([tip, tip + vec2(-3.5, -3.5 * d)], s);
            p.line_segment([tip, tip + vec2(3.5, -3.5 * d)], s);
        }
        _ => { p.circle_filled(center, 3.0, color); }
    }
}

fn color_of(p: &theme::Palette, kind: Kind) -> Color32 {
    match kind { Kind::Sent => p.info, Kind::Received => p.success, Kind::Info => p.faint, Kind::Error => p.error, Kind::Open => p.accent, Kind::Closed => p.dim }
}

/// Draws the timeline into the remaining space.
pub fn show(ui: &mut Ui, app: &mut AppState, log: &mut Log, id: Id, empty: (&str, &str)) {
    let p = pal(ui.ctx());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        widgets::segmented(ui, &mut log.filter, &[(Filter::All, "All"), (Filter::Sent, "Sent"), (Filter::Received, "Received"), (Filter::System, "System")]);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Trash, "Clear messages").clicked() { log.clear(); }
            ui.add_enabled_ui(!log.entries.is_empty(), |ui| {
                if widgets::icon_button(ui, Icon::Download, "Export as JSON").clicked() { app.bg.save_as("messages.json", log.export_json().into_bytes()); }
                if widgets::icon_button(ui, Icon::Copy, "Copy all as JSON").clicked() { ui.ctx().copy_text(log.export_json()); app.toasts.info("Messages copied"); }
            });
            let w = ui.available_width().min(240.0);
            if w > 70.0 {
                ui.allocate_ui_with_layout(vec2(w, 30.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    widgets::search_field(ui, &mut log.search, "Search messages", id.with("search"));
                });
            }
        });
    });
    log.refresh();
    if log.dropped > 0 {
        ui.label(RichText::new(format!("{} older messages were dropped to keep memory bounded", log.dropped)).size(11.0).color(p.faint));
    }
    if log.shown.is_empty() {
        let (title, body) = if log.entries.is_empty() { empty } else { ("No matching messages", "Change the direction filter or the search text.") };
        widgets::empty_state(ui, Icon::Console, title, body);
        return;
    }
    let jump = std::mem::take(&mut log.jump);
    let line = Stroke::new(1.0, p.border);
    let mut toggle = None;
    let mut copied = None;
    let mut remeasured = false;
    let mut area = egui::ScrollArea::vertical().id_salt(id).stick_to_bottom(true).auto_shrink(false);
    if jump { area = area.vertical_scroll_offset(f32::MAX / 2.0); }
    let out = area.show_viewport(ui, |ui, viewport| {
        let height = |e: &Entry| if log.expanded.contains(&e.seq) { log.heights.get(&e.seq).copied().unwrap_or(ROW_H) } else { ROW_H };
        let total: f32 = log.shown.iter().map(|&i| height(&log.entries[i])).sum();
        let width = ui.available_width();
        let (all, _) = ui.allocate_exact_size(vec2(width, total), Sense::hover());
        let mut y = 0.0;
        let mut measured = vec![];
        for &i in &log.shown {
            let e = &log.entries[i];
            let h = height(e);
            let top = y;
            y += h;
            if y < viewport.min.y || top > viewport.max.y { continue; }
            let row = Rect::from_min_size(pos2(all.left(), all.top() + top), vec2(width, ROW_H));
            let r = ui.interact(row, id.with(e.seq), Sense::click());
            let open = log.expanded.contains(&e.seq);
            if open || r.hovered() { ui.painter().rect_filled(row, theme::RADIUS_SMALL, if open { p.surface } else { p.hover }); }
            let color = color_of(&p, e.kind);
            arrow(ui, pos2(row.left() + 10.0, row.center().y), e.kind, color);
            ui.painter().text(pos2(row.left() + 22.0, row.center().y), egui::Align2::LEFT_CENTER, time_text(e.at_ms, false), theme::mono(11.0), p.faint);
            let mut x = row.left() + 110.0;
            let system = !matches!(e.kind, Kind::Sent | Kind::Received);
            let label = if e.label.is_empty() { "message" } else { &e.label };
            x += widgets::paint_text(ui.painter(), pos2(x, row.center().y), (width * 0.28).max(60.0), label, theme::ui_font(12.0), if system { color } else { p.text }) + 10.0;
            let bytes = e.binary.as_ref().map_or(e.text.len(), Vec::len) as u64;
            let size = if system { String::new() } else { crate::views::response::size_text(bytes) };
            let size_w = ui.painter().text(pos2(row.right() - 8.0, row.center().y), egui::Align2::RIGHT_CENTER, &size, theme::ui_font(11.0), p.faint).width();
            let preview: String = e.text.chars().take(300).map(|c| if c.is_control() { ' ' } else { c }).collect();
            widgets::paint_text(ui.painter(), pos2(x, row.center().y), row.right() - x - size_w - 20.0, &preview, theme::mono(12.0), if e.kind == Kind::Error { p.error } else { p.dim });
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{label} {preview}")));
            if r.clicked() { toggle = Some(e.seq); }
            r.context_menu(|ui| {
                if ui.button("Copy message").clicked() { copied = Some(e.text.clone()); ui.close(); }
            });
            if open {
                let body = Rect::from_min_size(pos2(row.left() + 22.0, row.bottom()), vec2(width - 30.0, f32::INFINITY));
                let mut c = ui.new_child(UiBuilder::new().max_rect(body).id_salt(e.seq).layout(egui::Layout::top_down(egui::Align::Min)));
                c.add_space(4.0);
                for m in &e.meta {
                    c.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(&m.key).size(11.5).color(p.faint));
                        ui.add(egui::Label::new(RichText::new(&m.value).monospace().size(11.5).color(p.dim)).selectable(true).wrap());
                    });
                }
                if let Some(b) = &e.binary {
                    code_block(&mut c, &hex_dump(b), Lang::Text);
                } else if !e.text.is_empty() {
                    let pretty = pretty_json(&e.text);
                    let lang = if pretty.is_some() { Lang::Json } else { Lang::Text };
                    let text = pretty.as_deref().unwrap_or(&e.text);
                    let cut = text.char_indices().nth(SHOWN_CHARS).map(|x| x.0);
                    code_block(&mut c, &text[..cut.unwrap_or(text.len())], lang);
                    if cut.is_some() { widgets::hint(&mut c, "Truncated for display; Copy gives the whole message."); }
                }
                if widgets::button(&mut c, widgets::Kind::Ghost, Some(Icon::Copy), "Copy").clicked() {
                    copied = Some(match &e.binary { Some(b) => hex_dump(b), None => e.text.clone() });
                }
                c.add_space(4.0);
                measured.push((e.seq, ROW_H + c.min_rect().height()));
            }
            ui.painter().line_segment([pos2(all.left(), all.top() + y - 0.5), pos2(all.right(), all.top() + y - 0.5)], line);
        }
        measured
    });
    for (seq, h) in out.inner {
        if log.heights.insert(seq, h).is_none_or(|old| (old - h).abs() > 0.5) { remeasured = true; }
    }
    if remeasured { ui.ctx().request_repaint(); }
    if let Some(s) = toggle && !log.expanded.remove(&s) { log.expanded.insert(s); }
    if let Some(t) = copied { ui.ctx().copy_text(t); app.toasts.info("Copied"); }
    if out.content_size.y - out.state.clamped_offset().y - out.inner_rect.height() > 4.0 {
        let rect = Rect::from_center_size(pos2(out.inner_rect.center().x, out.inner_rect.bottom() - 20.0), vec2(150.0, 30.0));
        let mut c = ui.new_child(UiBuilder::new().max_rect(rect).layout(egui::Layout::top_down(egui::Align::Center)));
        if widgets::button(&mut c, widgets::Kind::Secondary, Some(Icon::ChevronDown), "Jump to latest").clicked() { log.jump = true; c.ctx().request_repaint(); }
    }
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Saved { pub name: String, #[serde(default)] pub label: String, pub text: String }

const SAVED: &str = "saved_messages";

pub fn saved(r: &Request) -> Vec<Saved> { r.options.get(SAVED).and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default() }

pub fn store_saved(r: &mut Request, list: &[Saved]) {
    if list.is_empty() { r.options.shift_remove(SAVED); } else if let Ok(s) = serde_json::to_string(list) { r.options.insert(SAVED.into(), s); }
}

/// "Saved" menu of a composer. Saved messages travel with the request. Returns the one chosen.
pub fn saved_menu(ui: &mut Ui, r: &mut Request, label: &str, text: &str) -> Option<Saved> {
    let p = pal(ui.ctx());
    let mut list = saved(r);
    let mut chosen = None;
    let caption = if list.is_empty() { "Saved".to_string() } else { format!("Saved ({})", list.len()) };
    let b = widgets::button(ui, widgets::Kind::Ghost, Some(Icon::Save), &caption);
    egui::Popup::menu(&b).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        ui.set_min_width(280.0);
        let mut delete = None;
        for (i, m) in list.iter().enumerate() {
            ui.horizontal(|ui| {
                if ui.button(&m.name).clicked() { chosen = Some(m.clone()); ui.close(); }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::icon_button_sized(ui, Icon::Trash, "Delete saved message", 20.0, false).clicked() { delete = Some(i); }
                });
            });
        }
        if list.is_empty() { ui.label(RichText::new("Nothing saved yet").size(12.0).color(p.faint)); }
        if let Some(i) = delete { list.remove(i); store_saved(r, &list); }
        ui.separator();
        if ui.add_enabled(!text.is_empty(), egui::Button::new("Save current message")).clicked() {
            let name: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(40).collect();
            list.push(Saved { name, label: label.into(), text: text.into() });
            store_saved(r, &list);
        }
    });
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn log_is_bounded_filtered_and_exported() {
        let mut log = Log::default();
        for i in 0..MAX_ENTRIES + 10 { log.push(Kind::Received, 0, "m", format!("n{i}"), None, vec![]); }
        assert_eq!((log.entries.len(), log.dropped), (MAX_ENTRIES, 10));
        log.push(Kind::Sent, 0, "big", "x".repeat(MAX_BYTES), None, vec![]);
        assert_eq!(log.entries.len(), 1);
        log.push(Kind::Error, 0, "error", "Boom", Some(vec![0, 255]), vec![]);
        log.filter = Filter::System;
        log.search = "boom".into();
        log.refresh();
        assert_eq!(log.shown.len(), 1);
        assert!(log.export_json().contains("\"binary_base64\": \"AP8=\""));
        assert_eq!(hex_dump(b"Ab\x00"), "00000000  41 62 00                                         Ab.");
        assert!(pretty_json("plain").is_none() && pretty_json("{\"a\":1}").is_some());
    }
}
