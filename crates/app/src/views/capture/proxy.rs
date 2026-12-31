//! Proxy controls, filters, live list, selection and detail.
use super::{Source, State, webhooks};
use crate::{state::AppState, theme::{self, pal}, views::{pagekit as kit, response::{size_text, time_text}}, widgets::{self, Icon}};
use packet_core::*;
use eframe::egui::{self, RichText, Ui, vec2};
use kit::{Cell, col, num};

/// Port box with start/stop, used by both tabs.
pub fn controls(ui: &mut Ui, app: &mut AppState, s: &mut State, source: Source) {
    let p = pal(ui.ctx());
    let feed = s.feed(source);
    let running = feed.url();
    let starting = feed.listener.as_ref().is_some_and(super::Listener::starting);
    let error = feed.listener.as_ref().and_then(|l| l.error.clone());
    ui.horizontal(|ui| {
        match &running {
            Some(u) => {
                widgets::chip(ui, "Listening", p.success);
                ui.add(egui::Label::new(RichText::new(u).monospace().size(13.5)).selectable(true));
                if widgets::icon_button(ui, Icon::Copy, "Copy address").clicked() { ui.ctx().copy_text(u.clone()); app.toasts.success("Address copied"); }
                if widgets::button(ui, widgets::Kind::Danger, Some(Icon::Stop), "Stop").clicked() { s.feed(source).stop(); }
            }
            None => {
                ui.label(RichText::new("Port").color(p.dim));
                let port = match source { Source::Proxy => &mut s.cfg.port, Source::Webhooks => &mut s.cfg.webhook.port };
                ui.add_sized([80.0, 26.0], egui::DragValue::new(port).range(0..=65535));
                let label = match source { Source::Proxy => "Start proxy", Source::Webhooks => "Start listener" };
                ui.add_enabled_ui(!starting, |ui| if widgets::button(ui, widgets::Kind::Primary, Some(Icon::Capture), label).clicked() { s.start(app, source); });
            }
        }
    });
    if let Some(e) = error { kit::warning(ui, p.error, &e); }
}

pub fn detail(ui: &mut Ui, e: &HistoryEntry) {
    let p = pal(ui.ctx());
    ui.add(egui::Label::new(RichText::new(format!("{} {}", e.request.method, e.response.as_ref().map_or(e.request.url.as_str(), |r| r.sent.url.as_str()))).monospace().size(12.0)).wrap().selectable(true));
    let block = |ui: &mut Ui, title: &str, headers: &[KeyValue], body: &str| {
        widgets::caption(ui, title);
        for h in headers { ui.add(egui::Label::new(RichText::new(format!("{}: {}", h.key, h.value)).monospace().size(11.5).color(p.dim)).wrap().selectable(true)); }
        if !body.is_empty() {
            ui.add_space(4.0);
            let shown: String = body.chars().take(20_000).collect();
            let text = if shown.len() == body.len() && shown.trim_start().starts_with(['{', '[']) { widgets::code::format_json(&shown, "  ") } else { shown };
            ui.add(egui::Label::new(RichText::new(text).monospace().size(11.5)).wrap().selectable(true));
        }
        ui.add_space(6.0);
    };
    egui::ScrollArea::vertical().id_salt(("capture-detail", &e.id)).auto_shrink(false).show(ui, |ui| {
        let body = match &e.request.body { Body::Raw { text, .. } => text.as_str(), _ => "" };
        block(ui, "Request", &e.request.headers, body);
        if let Some(r) = &e.response { block(ui, &format!("Response {} {}", r.status, r.reason), &r.headers, &r.text()); }
    });
}

fn filters(ui: &mut Ui, s: &mut State) {
    let p = pal(ui.ctx());
    let running = s.proxy.url().is_some();
    ui.add_enabled_ui(!running, |ui| {
        ui.horizontal(|ui| {
            let w = ((ui.available_width() - 330.0) / 2.0).clamp(90.0, 240.0);
            widgets::input(ui, &mut s.cfg.include, "Only URLs containing", w);
            widgets::input(ui, &mut s.cfg.exclude, "Skip URLs containing", w);
            widgets::input(ui, &mut s.cfg.methods, "Methods, e.g. GET POST", 160.0);
            ui.checkbox(&mut s.cfg.skip_static, "Skip static files");
        });
    });
    if running { ui.label(RichText::new("Stop the proxy to change the port or filters.").size(11.5).color(p.faint)); }
}

pub fn ui(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let p = pal(ui.ctx());
    controls(ui, app, s, Source::Proxy);
    filters(ui, s);
    kit::warning(ui, p.info, "Set your client's HTTP proxy to this address. Plain HTTP is recorded in full. HTTPS is passed through untouched, so only the host name is recorded.");
    ui.add_space(4.0);
    if s.proxy.items.is_empty() {
        let on = s.proxy.url();
        widgets::empty_state(ui, Icon::Capture, if on.is_some() { "Waiting for traffic" } else { "Nothing captured" }, &match on {
            Some(u) => format!("Try:  curl -x {u} http://example.com/"),
            None => "Start the proxy, send traffic through it, then save the requests you want into a collection.".into(),
        });
        return;
    }
    let q = s.proxy.search.to_lowercase();
    let shown: Vec<usize> = s.proxy.items.iter().enumerate().filter(|(_, e)| q.is_empty() || e.request.url.to_lowercase().contains(&q) || e.request.method.to_lowercase().contains(&q) || e.status.is_some_and(|c| c.to_string().contains(&q))).map(|x| x.0).collect();
    let savable: Vec<&Id> = shown.iter().map(|&i| &s.proxy.items[i]).filter(|e| e.request.method != "CONNECT").map(|e| &e.id).collect();
    let all = !savable.is_empty() && savable.iter().all(|id| s.selected.contains(*id));
    let savable: Vec<Id> = savable.into_iter().cloned().collect();
    ui.horizontal(|ui| {
        ui.allocate_ui(vec2(220.0, 30.0), |ui| widgets::search_field(ui, &mut s.proxy.search, "Filter list", egui::Id::unique("capture-search")));
        if widgets::ghost(ui, if all { "Untick all" } else { "Tick all" }).clicked() {
            if all { for id in &savable { s.selected.remove(id); } } else { s.selected.extend(savable.iter().cloned()); }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Trash, "Clear captured list").clicked() { s.proxy.items.clear(); s.selected.clear(); }
            let n = s.selected.len();
            ui.add_enabled_ui(n > 0, |ui| if widgets::button(ui, widgets::Kind::Primary, Some(Icon::Save), &format!("Save {n}")).clicked() { s.save_selected(app); });
            let name = app.collection(&s.destination).map_or("New collection", |c| c.name.as_str()).to_owned();
            kit::combo(ui, "capture-destination", 150.0, &name, |ui| {
                if ui.selectable_label(app.collection(&s.destination).is_none(), "New collection").clicked() { s.destination.clear(); }
                for c in &app.ws.collections { if ui.selectable_label(s.destination == c.id, &c.name).clicked() { s.destination = c.id.clone(); } }
            });
            ui.checkbox(&mut s.cfg.group_by_host, "Folder per host");
        });
    });
    let has_detail = s.proxy.focused().is_some();
    let height = if has_detail { ui.available_height() * 0.52 } else { ui.available_height() };
    let mut clicked = None;
    ui.allocate_ui(vec2(ui.available_width(), height), |ui| {
        ui.set_min_height(height);
        let row = shown.iter().position(|&i| Some(&s.proxy.items[i].id) == s.proxy.focus.as_ref());
        clicked = kit::table_at(ui, "capture-list", &[col("", 30.0), col("Time", 76.0), col("", 46.0), col("URL", 0.0), num("Status", 56.0), num("Took", 64.0), num("Size", 72.0)], shown.len(), row, |i| {
            let e = &s.proxy.items[shown[i]];
            let tunnel = e.request.method == "CONNECT";
            let url = e.response.as_ref().map_or_else(|| e.request.url.clone(), |r| r.sent.url.clone());
            vec![
                if tunnel { Cell::Text(String::new(), p.faint) } else { Cell::Check(s.selected.contains(&e.id)) },
                Cell::Mono(kit::clock(e.at_ms), p.dim),
                Cell::Method(if tunnel { "TLS".into() } else { e.request.method.clone() }),
                Cell::Mono(url, if tunnel { p.faint } else { p.text }),
                e.status.map_or_else(|| Cell::Text("-".into(), p.faint), |c| Cell::Mono(c.to_string(), theme::status_color(&p, c))),
                Cell::Mono(if tunnel { "-".into() } else { time_text(e.total_ms) }, p.dim),
                Cell::Mono(e.response.as_ref().map_or("-".into(), |r| size_text(r.body.len() as u64)), p.dim),
            ]
        });
    });
    if let Some((i, x)) = clicked {
        let e = &s.proxy.items[shown[i]];
        let id = e.id.clone();
        if x < 30.0 && e.request.method != "CONNECT" {
            if !s.selected.remove(&id) { s.selected.insert(id); }
        } else {
            s.proxy.focus = if s.proxy.focus.as_ref() == Some(&id) { None } else { Some(id) };
        }
    }
    if let Some(e) = s.proxy.focused() {
        ui.separator();
        detail(ui, e);
    }
}

pub fn demo(app: &mut AppState, source: Source) {
    let now = chrono::Utc::now().timestamp_millis();
    let entry = |i: i64, method: &str, url: &str, status: u16, ms: f64| {
        let body = if method == "POST" { "{\"customer\":\"cus_8812\",\"items\":[{\"sku\":\"BLD-001\",\"quantity\":2}]}" } else { "" };
        let response = (method != "CONNECT").then(|| Response { status, reason: if status < 300 { "OK".into() } else { "Not Found".into() }, headers: vec![KeyValue::new("content-type", "application/json"), KeyValue::new("cache-control", "no-store")], body: b"{\"id\":\"ord_1004\",\"status\":\"open\",\"total\":2598}".to_vec(), sent: SentRequest { method: method.into(), url: url.into(), ..Default::default() }, ..Default::default() });
        HistoryEntry { id: format!("cap{i}"), at_ms: now - i * 3100, status: response.as_ref().map(|r| r.status), total_ms: ms, response, request: Request { method: method.into(), url: url.into(), headers: vec![KeyValue::new("accept", "application/json"), KeyValue::new("user-agent", "curl/8.7.1")], body: if body.is_empty() { Body::None } else { Body::Raw { lang: RawLang::Json, text: body.into() } }, ..Default::default() } }
    };
    let mut s = std::mem::take(&mut app.capture);
    s.sync(app);
    s.source = source;
    for (i, (m, u, c)) in [("GET", "http://api.local.test/v1/orders?limit=20", 200u16), ("POST", "http://api.local.test/v1/orders", 201), ("CONNECT", "https://auth.example.com:443", 0), ("GET", "http://api.local.test/v1/orders/ord_1004", 200), ("DELETE", "http://api.local.test/v1/orders/ord_9", 404), ("GET", "http://inventory.local.test/stock/BLD-001", 200)].into_iter().enumerate().rev() {
        s.proxy.push(entry(i as i64, m, u, c, 24.0 + i as f64 * 13.0));
    }
    s.selected.extend(["cap0", "cap1", "cap3"].map(String::from));
    s.proxy.focus = Some("cap1".into());
    s.proxy.listener = Some(super::Listener { addr: "127.0.0.1:5005".parse().ok(), ..Default::default() });
    webhooks::demo(&mut s, now);
    app.capture = s;
}
