//! Shared pieces of the automation pages: layout, tables, tiles, persistence and pickers.
use crate::{state::AppState, theme::{self, pal}, widgets::{self, Icon}};
use packet_core::{Auth, Collection, Id, Item};
use eframe::egui::{self, Color32, Rect, RichText, Sense, Stroke, Ui, UiBuilder, pos2, vec2};
use serde::{Serialize, de::DeserializeOwned};

/// Page settings live next to the workspace so they follow it.
pub fn load<T: DeserializeOwned + Default>(app: &AppState, file: &str) -> T {
    std::fs::read(app.store.root.join(file)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save<T: Serialize>(app: &mut AppState, file: &str, value: &T) {
    let result = serde_json::to_vec_pretty(value).map_err(anyhow::Error::from)
        .and_then(|b| packet_core::store::write_atomic(&app.store.root.join(file), &b));
    if let Err(e) = result { app.toasts.error(format!("Could not save {file}: {e}")); }
}

/// Values that must not end up in saved run files.
pub fn secrets(app: &AppState) -> Vec<String> {
    fn auth(a: &Auth, out: &mut Vec<String>) {
        match a {
            Auth::Basic { password, .. } => out.push(password.clone()),
            Auth::Bearer { token } => out.push(token.clone()),
            Auth::ApiKey { value, .. } => out.push(value.clone()),
            Auth::OAuth2 { config } => out.extend([config.token.access_token.clone(), config.client_secret.clone(), config.password.clone()]),
            _ => {}
        }
    }
    let mut out = vec![];
    let vars = app.ws.environments.iter().flat_map(|e| &e.variables).chain(&app.ws.globals).chain(app.ws.collections.iter().flat_map(|c| &c.variables));
    out.extend(vars.filter(|v| v.secret).flat_map(|v| [v.value.clone(), v.initial.clone()]));
    for c in &app.ws.collections {
        auth(&c.auth, &mut out);
        c.walk(&mut |_, i| match i { Item::Folder(f) => auth(&f.auth, &mut out), Item::Request(r) => auth(&r.auth, &mut out) });
    }
    if let Some(v) = app.engine.vault.lock().as_ref() { out.extend(v.secrets.iter().map(|s| s.value.clone())); }
    out.retain(|s| s.len() >= 4 && !s.contains("{{"));
    out
}

pub fn redact(text: &mut String, secrets: &[String]) {
    for s in secrets { if text.contains(s.as_str()) { *text = text.replace(s.as_str(), "***"); } }
}

pub fn redact_report(r: &mut packet_engine::runner::Report, secrets: &[String]) {
    for s in &mut r.steps {
        redact(&mut s.url, secrets);
        if let Some(e) = &mut s.error { redact(e, secrets); }
        for t in &mut s.tests { if let Some(e) = &mut t.error { redact(e, secrets); } }
        if let Some(d) = &mut s.detail {
            for h in d.request_headers.iter_mut().chain(&mut d.response_headers) { redact(&mut h.value, secrets); }
            redact(&mut d.request_body, secrets);
            redact(&mut d.response_body, secrets);
        }
    }
}

/// `{{?Label}}` values these requests would ask for. Pages that cannot ask refuse to start instead.
pub fn missing_prompts(engine: &packet_engine::Engine, ws: &packet_core::store::Workspace, c: &Collection, ids: &[Id]) -> Vec<String> {
    let scopes = packet_engine::scopes_for(ws, Some(c));
    let mut out: Vec<String> = ids.iter().filter_map(|id| c.locate(id)).flat_map(|l| engine.missing_prompts(&l, &scopes)).collect();
    out.sort();
    out.dedup();
    out
}

/// All request ids below `folder`, or of the whole collection.
pub fn request_ids(c: &Collection, folder: Option<&str>) -> Vec<Id> {
    fn leaves(items: &[Item], out: &mut Vec<Id>) {
        for i in items { match i { Item::Request(r) => out.push(r.id.clone()), Item::Folder(f) => leaves(&f.items, out) } }
    }
    let mut out = vec![];
    match folder.and_then(|f| c.find(f)) { Some(Item::Folder(f)) => leaves(&f.items, &mut out), _ => leaves(&c.items, &mut out) }
    out
}

/// Message for unattended runs of requests that ask for values.
pub fn prompt_refusal(what: &str, missing: &[String]) -> String {
    format!("{what} cannot ask for values while it runs. Replace {} with a variable, or use the Runner.", missing.iter().map(|l| format!("{{{{?{l}}}}}")).collect::<Vec<_>>().join(", "))
}

/// Unique per run, so late events of an older run are ignored even after a workspace switch.
pub fn generation() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

pub fn when(at_ms: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_millis_opt(at_ms).single().map_or_else(String::new, |t| t.format("%b %-d, %H:%M:%S").to_string())
}
pub fn clock(at_ms: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_millis_opt(at_ms).single().map_or_else(String::new, |t| t.format("%H:%M:%S").to_string())
}

/// Title, one-line explanation and right-aligned actions.
pub fn header(ui: &mut Ui, title: &str, subtitle: &str, actions: impl FnOnce(&mut Ui)) {
    let p = pal(ui.ctx());
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 40.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
        actions(ui);
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            widgets::title(ui, title);
            ui.add_space(6.0);
            ui.add(egui::Label::new(RichText::new(subtitle).size(12.0).color(p.dim)).truncate());
        });
    });
    ui.add_space(8.0);
}

/// Fixed-width left column, divider, and the rest on the right.
pub fn split<S>(ui: &mut Ui, state: &mut S, left_width: f32, left: impl FnOnce(&mut Ui, &mut S), right: impl FnOnce(&mut Ui, &mut S)) {
    let p = pal(ui.ctx());
    let all = ui.available_rect_before_wrap();
    let l = Rect::from_min_size(all.min, vec2(left_width.min(all.width() * 0.5), all.height()));
    let r = Rect::from_min_max(pos2(l.right() + 25.0, all.top()), all.max);
    ui.painter().line_segment([pos2(l.right() + 12.0, all.top()), pos2(l.right() + 12.0, all.bottom())], Stroke::new(1.0, p.border));
    ui.scope_builder(UiBuilder::new().max_rect(l).id_salt("split-l"), |ui| { ui.set_clip_rect(l.expand(3.0)); left(ui, state) });
    ui.scope_builder(UiBuilder::new().max_rect(r).id_salt("split-r"), |ui| { ui.set_clip_rect(r.expand(3.0)); right(ui, state) });
    ui.advance_cursor_after_rect(all);
}

/// Label above a control.
pub fn field<R>(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    widgets::caption(ui, label);
    let r = ui.horizontal(add).inner;
    ui.add_space(4.0);
    r
}

/// Number with a caption, for two-up rows.
pub fn number<N: egui::emath::Numeric>(ui: &mut Ui, label: &str, value: &mut N, range: std::ops::RangeInclusive<N>, suffix: &str) -> bool {
    let p = pal(ui.ctx());
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(130.0, 28.0), Sense::hover());
        ui.painter().text(rect.left_center(), egui::Align2::LEFT_CENTER, label, theme::ui_font(13.0), p.dim);
        ui.add_sized([96.0, 26.0], egui::DragValue::new(value).range(range).suffix(suffix)).changed()
    }).inner
}

pub fn combo(ui: &mut Ui, id: &str, width: f32, selected: &str, add: impl FnOnce(&mut Ui)) {
    crate::widgets::combo(id).width(width).selected_text(selected).truncate().show_ui(ui, add);
}

pub fn collection_combo(ui: &mut Ui, app: &AppState, id: &str, current: &mut Id) -> bool {
    let mut changed = false;
    let name = app.collection(current).map_or("Choose a collection", |c| c.name.as_str()).to_owned();
    let w = ui.available_width();
    combo(ui, id, w, &name, |ui| {
        for c in &app.ws.collections {
            if ui.selectable_label(*current == c.id, &c.name).clicked() && *current != c.id { *current = c.id.clone(); changed = true; }
        }
    });
    changed
}

/// `"@active"` follows the active environment, `""` is none.
pub fn env_combo(ui: &mut Ui, app: &AppState, id: &str, current: &mut String) -> bool {
    let mut changed = false;
    let active = app.active_env().map_or("none", |e| e.name.as_str());
    let name = match current.as_str() {
        "@active" => format!("Active ({active})"),
        "" => "No environment".into(),
        x => app.ws.environments.iter().find(|e| e.id == x).map_or_else(|| "Missing environment".into(), |e| e.name.clone()),
    };
    let w = ui.available_width();
    combo(ui, id, w, &name, |ui| {
        let mut item = |ui: &mut Ui, value: &str, label: &str| if ui.selectable_label(current == value, label).clicked() { *current = value.into(); changed = true; };
        item(ui, "@active", &format!("Active ({active})"));
        item(ui, "", "No environment");
        for e in &app.ws.environments { item(ui, &e.id, &e.name); }
    });
    changed
}

/// Workspace snapshot with the chosen environment active.
pub fn workspace_for(app: &AppState, env: &str) -> packet_core::store::Workspace {
    let mut ws = app.ws.clone();
    ws.active_env = match env { "@active" => ws.active_env.clone(), "" => None, x => Some(x.to_owned()) };
    ws
}

pub fn folders(c: &Collection) -> Vec<(Id, String)> {
    let mut out = vec![];
    c.walk(&mut |path, i| if let Item::Folder(f) = i { out.push((f.id.clone(), path.iter().copied().chain([f.name.as_str()]).collect::<Vec<_>>().join(" / "))) });
    out
}

/// Short coloured stat box.
pub fn tile(ui: &mut Ui, width: f32, label: &str, value: &str, color: Color32) {
    let p = pal(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(vec2(width, 52.0), Sense::hover());
    ui.painter().rect(rect, theme::RADIUS, p.surface, Stroke::new(1.0, p.border), egui::StrokeKind::Inside);
    widgets::paint_text(ui.painter(), rect.left_top() + vec2(10.0, 15.0), width - 16.0, label, theme::ui_font(11.0), p.dim);
    widgets::paint_text(ui.painter(), rect.left_top() + vec2(10.0, 35.0), width - 16.0, value, theme::ui_font(17.0), color);
}

pub fn tiles(ui: &mut Ui, items: &[(&str, String, Color32)]) {
    let n = items.len() as f32;
    let w = ((ui.available_width() - 8.0 * (n - 1.0)) / n).max(50.0);
    ui.horizontal(|ui| for (l, v, c) in items { tile(ui, w, l, v, *c) });
}

pub struct Col { pub name: &'static str, /** 0 takes the remaining width */ pub width: f32, pub right: bool }
pub const fn col(name: &'static str, width: f32) -> Col { Col { name, width, right: false } }
pub const fn num(name: &'static str, width: f32) -> Col { Col { name, width, right: true } }

pub enum Cell { Text(String, Color32), Mono(String, Color32), Method(String), Check(bool) }

const ROW_H: f32 = 26.0;

/// Virtualised table filling the available height; returns the clicked row.
pub fn table(ui: &mut Ui, id: &str, cols: &[Col], rows: usize, selected: Option<usize>, row: impl Fn(usize) -> Vec<Cell>) -> Option<usize> {
    table_at(ui, id, cols, rows, selected, row).map(|c| c.0)
}

/// Like `table`, also giving how far from the left edge the click landed.
pub fn table_at(ui: &mut Ui, id: &str, cols: &[Col], rows: usize, selected: Option<usize>, row: impl Fn(usize) -> Vec<Cell>) -> Option<(usize, f32)> {
    let p = pal(ui.ctx());
    let width = ui.available_width() - 4.0;
    let fixed: f32 = cols.iter().map(|c| c.width).sum();
    let flex = cols.iter().filter(|c| c.width == 0.0).count().max(1) as f32;
    // Narrow panes shrink the fixed columns instead of pushing the last ones out of view.
    let k = ((width - flex * 90.0) / fixed.max(1.0)).min(1.0);
    let rest = ((width - fixed * k) / flex).max(60.0);
    let widths: Vec<f32> = cols.iter().map(|c| if c.width == 0.0 { rest } else { c.width * k }).collect();
    let paint = |ui: &Ui, rect: Rect, right: bool, text: &str, font: egui::FontId, color: Color32| {
        let galley_w = ui.painter().layout_no_wrap(text.to_owned(), font.clone(), color).size().x;
        let x = if right { (rect.right() - 8.0 - galley_w).max(rect.left() + 4.0) } else { rect.left() + 8.0 };
        widgets::paint_text(ui.painter(), pos2(x, rect.center().y), rect.right() - x - 2.0, text, font, color);
    };
    let (head, _) = ui.allocate_exact_size(vec2(width, 22.0), Sense::hover());
    let mut x = head.left();
    for (c, w) in cols.iter().zip(&widths) {
        paint(ui, Rect::from_min_size(pos2(x, head.top()), vec2(*w, 22.0)), c.right, c.name, theme::ui_font(11.0), p.faint);
        x += w;
    }
    ui.painter().line_segment([head.left_bottom(), head.right_bottom()], Stroke::new(1.0, p.border));
    let mut clicked = None;
    egui::ScrollArea::vertical().id_salt(id).auto_shrink(false).show_rows(ui, ROW_H, rows, |ui, range| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for i in range {
            let (rect, r) = ui.allocate_exact_size(vec2(width, ROW_H), Sense::click());
            if selected == Some(i) { ui.painter().rect_filled(rect, 4, theme::mix(p.bg, p.accent, 0.14)); }
            else if r.hovered() { ui.painter().rect_filled(rect, 4, p.hover); }
            let mut x = rect.left();
            let mut all = String::new();
            for ((c, w), cell) in cols.iter().zip(&widths).zip(row(i)) {
                let cr = Rect::from_min_size(pos2(x, rect.top()), vec2(*w, ROW_H));
                match cell {
                    Cell::Text(t, color) => { paint(ui, cr, c.right, &t, theme::ui_font(12.5), color); all += &t; }
                    Cell::Mono(t, color) => { paint(ui, cr, c.right, &t, theme::mono(12.0), color); all += &t; }
                    Cell::Check(on) => {
                        let tick = Rect::from_center_size(pos2(x + 14.0, rect.center().y), vec2(15.0, 15.0));
                        ui.painter().rect(tick, 4, if on { p.accent } else { p.raised }, Stroke::new(1.0, if on { p.accent } else { p.border_strong }), egui::StrokeKind::Inside);
                        if on { widgets::icons::paint(ui.painter(), tick.shrink(3.0), Icon::Check, p.on_accent); }
                    }
                    Cell::Method(m) => { widgets::paint_method(ui.painter(), Rect::from_min_size(pos2(x + 4.0, rect.top()), vec2(36.0, ROW_H)), &p, &m); all += &m; }
                }
                all.push(' ');
                x += w;
            }
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &all));
            if r.clicked() { clicked = Some((i, r.interact_pointer_pos().map_or(f32::MAX, |pos| pos.x - rect.left()))); }
        }
    });
    clicked
}

/// One bar per run, oldest first: green passed, red failed. Height follows duration.
pub fn run_bars(painter: &egui::Painter, rect: Rect, ok: Color32, bad: Color32, empty: Color32, runs: &[(bool, f64)]) {
    const N: usize = 20;
    let step = rect.width() / N as f32;
    let max = runs.iter().map(|r| r.1).fold(1.0, f64::max);
    let shown = &runs[runs.len().saturating_sub(N)..];
    for i in 0..N {
        let x = rect.left() + i as f32 * step;
        let (h, color) = match i.checked_sub(N - shown.len()).map(|j| shown[j]) {
            Some((passed, ms)) => (4.0 + (rect.height() - 4.0) * (ms / max) as f32, if passed { ok } else { bad }),
            None => (2.0, empty),
        };
        painter.rect_filled(Rect::from_min_max(pos2(x, rect.bottom() - h), pos2(x + step - 2.0, rect.bottom())), 1, color);
    }
}

/// Empty state with a single first action.
pub fn empty_action(ui: &mut Ui, icon: Icon, heading: &str, body: &str, action: &str) -> bool {
    widgets::empty_state(ui, icon, heading, body);
    ui.add_space(10.0);
    ui.vertical_centered(|ui| widgets::primary(ui, action).clicked()).inner
}

pub fn warning(ui: &mut Ui, color: Color32, text: &str) {
    egui::Frame::new().fill(theme::alpha(color, 22)).stroke(Stroke::new(1.0, theme::alpha(color, 90))).corner_radius(theme::RADIUS).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add(egui::Label::new(RichText::new(text).size(12.0)).wrap().selectable(true));
    });
}

/// Desktop notification through the platform's own tool; text is passed as arguments, never as code.
pub fn notify_os(title: &str, body: &str) {
    let body: String = body.chars().take(240).collect();
    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("/usr/bin/osascript");
        c.args(["-e", "on run argv", "-e", "display notification (item 2 of argv) with title (item 1 of argv)", "-e", "end run", "--"]);
        c
    } else if cfg!(target_os = "linux") {
        std::process::Command::new("notify-send")
    } else {
        return;
    };
    cmd.args([title, &body]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    std::thread::spawn(move || { let _ = cmd.status(); });
}
