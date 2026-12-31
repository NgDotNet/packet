//! Local webhook listener: the reply it gives and what arrived.
use super::{Source, State, proxy};
use crate::{state::AppState, theme::pal, views::pagekit as kit, widgets::{self, Icon}};
use packet_core::*;
use eframe::egui::{self, RichText, Ui, vec2};
use kit::{Cell, col, num};

pub fn ui(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    proxy::controls(ui, app, s, Source::Webhooks);
    let width = if ui.available_width() > 900.0 { 340.0 } else { 290.0 };
    ui.add_space(6.0);
    kit::split(ui, &mut (s, app), width, |ui, (s, app)| reply(ui, app, s), |ui, (s, _)| received(ui, s));
}

fn reply(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let p = pal(ui.ctx());
    let running = s.hooks.url().is_some();
    egui::ScrollArea::vertical().id_salt("webhook-reply").auto_shrink(false).show(ui, |ui| {
        widgets::caption(ui, "Reply sent to the caller");
        ui.add_enabled_ui(!running, |ui| {
            kit::number(ui, "Status", &mut s.cfg.webhook.status, 100..=599, "");
            widgets::caption(ui, "Body");
            ui.add(egui::TextEdit::multiline(&mut s.cfg.webhook.body).code_editor().desired_rows(5).desired_width(f32::INFINITY).hint_text(RichText::new("{\"received\": true}").color(p.faint)));
            ui.add_space(6.0);
            widgets::caption(ui, "Headers");
            headers(ui, &mut s.cfg.webhook.headers);
        });
        if running { widgets::hint(ui, "Stop the listener to change the reply."); }
        ui.add_space(8.0);
        widgets::hint(ui, "The listener only accepts connections from this machine. To receive hooks from a remote service, point a tunnel of your choice at this port.");
        if !s.hooks.items.is_empty() && widgets::ghost(ui, "Save the selected call as a request").clicked() {
            match s.hooks.focused() {
                Some(e) => { let mut r = e.request.clone(); r.id = new_id(); app.new_request(r); app.section = crate::state::Section::Collections; }
                None => app.toasts.info("Select a call in the list first"),
            }
        }
    });
}

/// Narrow name/value editor; the full table does not fit this column.
fn headers(ui: &mut Ui, rows: &mut Vec<KeyValue>) {
    let mut remove = None;
    for (i, h) in rows.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 34.0 - 16.0) / 2.0;
            widgets::input(ui, &mut h.key, "Name", w);
            widgets::input(ui, &mut h.value, "Value", w);
            if widgets::icon_button_sized(ui, Icon::Close, "Remove header", 20.0, false).clicked() { remove = Some(i); }
        });
    }
    if let Some(i) = remove { rows.remove(i); }
    if widgets::button(ui, widgets::Kind::Ghost, Some(Icon::Plus), "Add header").clicked() { rows.push(KeyValue::default()); }
}

fn received(ui: &mut Ui, s: &mut State) {
    let p = pal(ui.ctx());
    if s.hooks.items.is_empty() {
        widgets::empty_state(ui, Icon::Capture, "No calls received", "Start the listener and send a request to its address. Method, path, headers and body are shown here.");
        return;
    }
    ui.horizontal(|ui| {
        widgets::caption(ui, &format!("Received ({})", s.hooks.items.len()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Trash, "Clear received calls").clicked() { s.hooks.items.clear(); }
        });
    });
    let height = ui.available_height() * 0.42;
    let mut clicked = None;
    ui.allocate_ui(vec2(ui.available_width(), height), |ui| {
        ui.set_min_height(height);
        let row = s.hooks.items.iter().position(|e| Some(&e.id) == s.hooks.focus.as_ref());
        clicked = kit::table(ui, "webhook-list", &[col("Time", 76.0), col("", 46.0), col("Path", 0.0), num("Body", 60.0)], s.hooks.items.len(), row, |i| {
            let e = &s.hooks.items[i];
            let path = url::Url::parse(&e.request.url).map_or_else(|_| e.request.url.clone(), |u| u.path().to_owned());
            let len = match &e.request.body { Body::Raw { text, .. } => text.len(), _ => 0 };
            vec![Cell::Mono(kit::clock(e.at_ms), p.dim), Cell::Method(e.request.method.clone()), Cell::Mono(path, p.text), Cell::Mono(format!("{len} B"), p.dim)]
        });
    });
    if let Some(i) = clicked { s.hooks.focus = Some(s.hooks.items[i].id.clone()); }
    ui.separator();
    match s.hooks.focused() {
        Some(e) => proxy::detail(ui, e),
        None => widgets::hint(ui, "Select a call to see its headers and body."),
    }
}

pub fn demo(s: &mut State, now: i64) {
    for (i, (path, body)) in [("/hooks/payment", "{\"event\":\"payment.captured\",\"id\":\"pay_311\",\"amount\":2598}"), ("/hooks/order", "{\"event\":\"order.shipped\",\"id\":\"ord_1004\"}"), ("/hooks/payment", "{\"event\":\"payment.failed\",\"id\":\"pay_310\"}")].into_iter().enumerate().rev() {
        s.hooks.push(HistoryEntry { id: format!("hook{i}"), at_ms: now - i as i64 * 61_000, status: Some(200), total_ms: 0.0, response: None, request: Request { method: "POST".into(), url: format!("http://127.0.0.1:5010{path}"), headers: vec![KeyValue::new("content-type", "application/json"), KeyValue::new("x-signature", "sha256=4f1c…9ab2")], body: Body::Raw { lang: RawLang::Json, text: body.into() }, ..Default::default() } });
    }
    s.hooks.focus = Some("hook0".into());
    s.hooks.listener = Some(super::Listener { addr: "127.0.0.1:5010".parse().ok(), ..Default::default() });
    s.cfg.webhook.body = "{\"received\": true}".into();
    s.cfg.webhook.headers = vec![KeyValue::new("Content-Type", "application/json")];
}
