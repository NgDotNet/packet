//! Server list, controls, behaviour, scenarios, handler editor and hit log.
use super::{NewKind, NewMock, Server, State, Tab, routes};
use crate::{state::AppState, theme::{self, pal}, views::pagekit as kit, widgets::{self, Icon, code, highlight::Lang}};
use packet_core::{Example, Item, MockRule};
use packet_engine::mock::{Hit, ManualRoute, Scenario, Source};
use eframe::egui::{self, RichText, Stroke, Ui, pos2, vec2};
use kit::{Cell, col, num};

const HANDLER: &str = "// Runs for every request. Return {status, headers, body}, or nothing to use\n// the saved examples. mock.request has method, path, query, headers, body and\n// json; mock.state persists between calls; mock.example(name) reads an example.\nif (mock.request.path === \"/health\") {\n    mock.state.checks = (mock.state.checks || 0) + 1;\n    return { status: 200, body: { ok: true, checks: mock.state.checks } };\n}\n";

pub fn ui(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let running = s.servers.values().filter(|x| x.running()).count();
    let p = pal(ui.ctx());
    kit::header(ui, "Mocks", "Local servers on 127.0.0.1", |ui| {
        if !s.mocks.is_empty() && widgets::button(ui, widgets::Kind::Primary, Some(Icon::Plus), "New mock server").clicked() { s.new = Some(new_mock(app)); }
        if running > 0 { widgets::chip(ui, &format!("{running} running"), p.success); }
    });
    if let Some(e) = &s.damaged { kit::warning(ui, p.error, e); }
    if s.mocks.is_empty() {
        if kit::empty_action(ui, Icon::Mock, "No mock servers", "A mock server answers from a collection's saved examples, an OpenAPI document, or routes you write.", "New mock server") { s.new = Some(new_mock(app)); }
        return;
    }
    kit::split(ui, &mut (s, app), 210.0, |ui, (s, app)| list(ui, app, s), |ui, (s, app)| server(ui, app, s));
}

fn new_mock(app: &AppState) -> NewMock {
    let collection = app.ws.collections.first().map(|c| c.id.clone()).unwrap_or_default();
    NewMock { kind: if collection.is_empty() { NewKind::Manual } else { NewKind::Collection }, collection, ..Default::default() }
}

fn source_text(app: &AppState, source: &Source) -> String {
    match source {
        Source::Collection { id } => app.collection(id).map_or_else(|| "missing collection".into(), |c| format!("collection {}", c.name)),
        Source::OpenApi { path } => path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned(),
        Source::Routes { routes } => format!("{} hand-made route{}", routes.len(), if routes.len() == 1 { "" } else { "s" }),
    }
}

fn list(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let p = pal(ui.ctx());
    widgets::caption(ui, "Servers");
    let (mut select, mut duplicate, mut delete) = (None, None, None);
    egui::ScrollArea::vertical().id_salt("mock-list").auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        for d in &s.mocks {
            let selected = s.selected == d.id;
            let (rect, r) = widgets::row(ui, 44.0, selected);
            let server = s.servers.get(&d.id);
            let on = server.is_some_and(Server::running);
            ui.painter().circle_filled(pos2(rect.left() + 12.0, rect.top() + 15.0), 4.5, if on { p.success } else if server.is_some_and(|x| x.error.is_some()) { p.error } else { p.border_strong });
            widgets::paint_text(ui.painter(), pos2(rect.left() + 26.0, rect.top() + 15.0), rect.width() - 32.0, &d.name, theme::ui_font(13.0), p.text);
            let sub = server.and_then(Server::url).unwrap_or_else(|| source_text(app, &d.source));
            widgets::paint_text(ui.painter(), pos2(rect.left() + 26.0, rect.top() + 32.0), rect.width() - 32.0, &sub, theme::ui_font(11.0), p.dim);
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, &d.name));
            if r.clicked() { select = Some(d.id.clone()); }
            r.context_menu(|ui| {
                if ui.button("Duplicate").clicked() { duplicate = Some(d.id.clone()); ui.close(); }
                if ui.button("Delete").clicked() { delete = Some(d.id.clone()); ui.close(); }
            });
        }
    });
    if let Some(id) = select { s.select(id); }
    if let Some(id) = duplicate { s.duplicate(&id); }
    if let Some(id) = delete { s.ask_delete(app, &id); }
}

fn server(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let p = pal(ui.ctx());
    let id = s.selected.clone();
    let url = s.servers.get(&id).and_then(Server::url);
    let starting = s.servers.get(&id).is_some_and(|x| x.addr.is_none() && x.error.is_none() && !x.cancel.is_cancelled());
    let restart = s.needs_restart(&id);
    let (mut start, mut stop, mut duplicate, mut delete) = (false, false, false, false);
    let Some(d) = s.definition(&id) else { return };
    ui.horizontal(|ui| {
        widgets::input(ui, &mut d.name, "Name", (ui.available_width() * 0.34).clamp(120.0, 260.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            delete = widgets::icon_button(ui, Icon::Trash, "Delete mock server").clicked();
            duplicate = widgets::icon_button(ui, Icon::Copy, "Duplicate mock server").clicked();
            if url.is_some() {
                stop = widgets::button(ui, widgets::Kind::Danger, Some(Icon::Stop), "Stop").clicked();
                if restart { start = widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Refresh), "Restart to apply").clicked(); }
            } else {
                ui.add_enabled_ui(!starting, |ui| start = widgets::button(ui, widgets::Kind::Primary, Some(Icon::Mock), if starting { "Starting…" } else { "Start mock" }).clicked());
                ui.add_sized([70.0, 26.0], egui::DragValue::new(&mut d.port).range(0..=65535).speed(1.0)).on_hover_text("0 picks any free port");
                ui.label(RichText::new("Port").color(p.dim));
            }
        });
    });
    if stop { s.stop(&id); }
    if start { s.start(app, &id); }
    if duplicate { s.duplicate(&id); return; }
    if delete { s.ask_delete(app, &id); }
    if let Some(e) = s.servers.get(&id).and_then(|x| x.error.clone()) { kit::warning(ui, p.error, &e); }
    if let Some(u) = url {
        egui::Frame::new().fill(theme::alpha(p.success, 18)).stroke(Stroke::new(1.0, theme::alpha(p.success, 90))).corner_radius(theme::RADIUS).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new(&u).monospace().size(13.5)).selectable(true));
                if widgets::icon_button(ui, Icon::Copy, "Copy base URL").clicked() { ui.ctx().copy_text(u.clone()); app.toasts.success("Base URL copied"); }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::secondary(ui, "Set as variable").clicked() { s.set_variable(app, &id); }
                    widgets::input(ui, &mut s.cfg.variable, "variable", (ui.available_width() - 6.0).clamp(60.0, 130.0));
                });
            });
        });
    }
    ui.add_space(4.0);
    let hits = s.servers.get(&id).map_or(0, |x| x.hits.len());
    let Some(d) = s.definition(&id) else { return };
    let (scen, script) = (d.options.scenarios.len(), if d.options.handler.is_empty() { String::new() } else { "JS".into() });
    let routes = match &d.source { Source::Routes { routes } => routes.len(), _ => 0 };
    let first = match &d.source { Source::Routes { .. } => "Routes", _ => "Responses" };
    let badge = |n: usize| if n == 0 { String::new() } else { n.to_string() };
    widgets::tabs(ui, &mut s.tab, &[(Tab::Log, "Hit log", badge(hits)), (Tab::Routes, first, badge(routes)), (Tab::Settings, "Behaviour", String::new()), (Tab::Scenarios, "Scenarios", badge(scen)), (Tab::Handler, "Handler", script)]);
    match s.tab {
        Tab::Log => log(ui, s, &id),
        Tab::Routes => routes::ui(ui, app, s),
        Tab::Settings => settings(ui, s, &id),
        Tab::Scenarios => scenarios(ui, s, &id),
        Tab::Handler => handler(ui, s, &id),
    }
}

/// A trace line of the engine as a short label and the rest.
fn explain(line: &str) -> (&'static str, &str) {
    for (prefix, label) in [("chose ", "Chosen"), ("rejected ", "Not used"), ("passed over ", "Passed over")] {
        if let Some(rest) = line.strip_prefix(prefix) { return (label, rest); }
    }
    ("Note", line)
}

fn reasoning(ui: &mut Ui, hit: &Hit) {
    let p = pal(ui.ctx());
    widgets::caption(ui, &format!("Why {} {} got {}", hit.method, hit.path, hit.status));
    egui::ScrollArea::vertical().id_salt("mock-trace").auto_shrink(false).show(ui, |ui| {
        if hit.trace.is_empty() { widgets::hint(ui, "No explanation was recorded for this request."); }
        for line in &hit.trace {
            let (label, rest) = explain(line);
            let color = match label { "Chosen" => p.success, "Not used" => p.warn, _ => p.dim };
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(vec2(86.0, 18.0), egui::Layout::left_to_right(egui::Align::Center), |ui| { ui.set_min_width(86.0); widgets::chip(ui, label, color); });
                ui.add(egui::Label::new(RichText::new(rest).size(12.0)).wrap().selectable(true));
            });
        }
    });
}

fn log(ui: &mut Ui, s: &mut State, id: &str) {
    let p = pal(ui.ctx());
    let running = s.servers.get(id).is_some_and(Server::running);
    let Some(server) = s.servers.get_mut(id).filter(|x| !x.hits.is_empty()) else {
        widgets::empty_state(ui, Icon::Console, "No requests yet", if running { "Point your client at the base URL; every request shows up here as it arrives." } else { "Start the mock, then point your client at its base URL." });
        return;
    };
    let mut clear = false;
    ui.horizontal(|ui| {
        widgets::hint(ui, "Newest first. Click a request to see why it was answered that way.");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| clear = widgets::ghost(ui, "Clear log").clicked());
    });
    if clear { server.hits.clear(); s.hit = None; return; }
    let hits = &server.hits;
    let selected = s.hit.filter(|i| *i < hits.len());
    let height = if selected.is_some() { (ui.available_height() * 0.55).max(90.0) } else { ui.available_height() };
    let mut clicked = None;
    ui.allocate_ui(vec2(ui.available_width(), height), |ui| {
        ui.set_min_height(height);
        clicked = kit::table(ui, "mock-hits", &[col("Time", 70.0), col("", 48.0), col("Path", 0.0), num("Status", 56.0), col("Answered by", 140.0)], hits.len(), selected, |i| {
            let Hit { at_ms, method, path, status, matched, .. } = &hits[i];
            vec![Cell::Mono(kit::clock(*at_ms), p.dim), Cell::Method(method.clone()), Cell::Mono(path.clone(), p.text), Cell::Mono(status.to_string(), theme::status_color(&p, *status)), Cell::Text(matched.clone().unwrap_or_else(|| "no match".into()), if matched.is_some() { p.dim } else { p.faint })]
        });
    });
    if let Some(i) = clicked { s.hit = if selected == Some(i) { None } else { Some(i) }; }
    if let Some(hit) = s.hit.and_then(|i| hits.get(i)) {
        ui.separator();
        reasoning(ui, hit);
    }
}

fn settings(ui: &mut Ui, s: &mut State, id: &str) {
    let Some(o) = s.definition(id).map(|d| &mut d.options) else { return };
    egui::ScrollArea::vertical().id_salt("mock-settings").auto_shrink(false).show(ui, |ui| {
        widgets::caption(ui, "Timing and failures");
        kit::number(ui, "Delay", &mut o.delay_ms, 0..=300_000, " ms");
        kit::number(ui, "Extra random jitter", &mut o.jitter_ms, 0..=60_000, " ms");
        kit::number(ui, "Error rate", &mut o.error_rate_pct, 0.0..=100.0, " %");
        kit::number(ui, "Error status", &mut o.error_status, 100..=599, "");
        ui.add_space(8.0);
        widgets::caption(ui, "Matching and state");
        ui.checkbox(&mut o.match_body, "Require the request body to match the example");
        ui.checkbox(&mut o.stateful, "Stateful mode: POST, GET, PUT, PATCH and DELETE work on an in-memory store");
        ui.checkbox(&mut o.cors, "Send CORS headers and answer preflight requests");
        ui.checkbox(&mut o.honor_scenario_header, "Let the x-mock-scenario header choose the scenario");
        ui.add_space(4.0);
        widgets::caption(ui, "Headers that must match (comma separated)");
        let mut list = o.match_headers.join(", ");
        // Kept as typed while focused so that a trailing comma survives.
        let key = egui::Id::unique(("mock-match-headers", id));
        if let Some(t) = ui.data(|d| d.get_temp::<String>(key)) { list = t; }
        let r = widgets::input(ui, &mut list, "x-tenant, accept", 360.0);
        if r.changed() { o.match_headers = list.split(',').map(|x| x.trim().to_owned()).filter(|x| !x.is_empty()).collect(); }
        let focused = r.has_focus();
        ui.data_mut(|d| if focused { d.insert_temp(key, list); } else { d.remove::<String>(key); });
        ui.add_space(8.0);
        widgets::hint(ui, "Clients can also steer a single call with x-mock-response-code, x-mock-response-name, x-mock-response-delay and x-mock-session headers.");
    });
}

fn scenarios(ui: &mut Ui, s: &mut State, id: &str) {
    let p = pal(ui.ctx());
    let mut index = s.scenario;
    let Some(d) = s.mocks.iter_mut().find(|m| m.id == id) else { return };
    let o = &mut d.options;
    ui.horizontal(|ui| {
        if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Plus), "Add scenario").clicked() {
            let mut n = o.scenarios.len() + 1;
            while o.scenarios.iter().any(|x| x.name == format!("scenario-{n}")) { n += 1; }
            index = o.scenarios.len();
            o.scenarios.push(Scenario { name: format!("scenario-{n}"), ..Default::default() });
        }
        if !o.scenarios.is_empty() {
            ui.label(RichText::new("Default").color(p.dim));
            let current = if o.default_scenario.is_empty() { "None" } else { o.default_scenario.as_str() }.to_owned();
            kit::combo(ui, "mock-default-scenario", 160.0, &current, |ui| {
                if ui.selectable_label(o.default_scenario.is_empty(), "None").clicked() { o.default_scenario.clear(); }
                for x in &o.scenarios { if ui.selectable_label(o.default_scenario == x.name, &x.name).clicked() { o.default_scenario = x.name.clone(); } }
            });
        }
    });
    ui.add_space(4.0);
    if o.scenarios.is_empty() {
        widgets::empty_state(ui, Icon::Mock, "No scenarios", "Scenarios simulate trouble: added latency, rate limits, fixed errors or random failures. Clients pick one with the x-mock-scenario header.");
        s.scenario = 0;
        return;
    }
    index = index.min(o.scenarios.len() - 1);
    ui.horizontal_wrapped(|ui| {
        for (i, x) in o.scenarios.iter().enumerate() {
            if ui.selectable_label(i == index, &x.name).clicked() { index = i; }
        }
    });
    let mut delete = false;
    egui::ScrollArea::vertical().id_salt("mock-scenario").auto_shrink(false).show(ui, |ui| {
        widgets::card(ui, |ui| {
            let was_default = o.scenarios[index].name == o.default_scenario;
            let x = &mut o.scenarios[index];
            ui.horizontal(|ui| {
                widgets::input(ui, &mut x.name, "Name", 220.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| delete = widgets::icon_button(ui, Icon::Trash, "Delete scenario").clicked());
            });
            ui.add_space(4.0);
            kit::number(ui, "Added latency", &mut x.latency_ms, 0..=300_000, " ms");
            kit::number(ui, "Rate limit per minute", &mut x.rate_limit_per_minute, 0..=100_000, "");
            kit::number(ui, "Always fail with", &mut x.error_status, 0..=599, "");
            kit::number(ui, "Random failures", &mut x.chaos_rate_pct, 0.0..=100.0, " %");
            kit::number(ui, "Random failure status", &mut x.chaos_status, 100..=599, "");
            widgets::hint(ui, "Zero switches a condition off. A rate limit answers 429 with Retry-After.");
            if was_default { o.default_scenario = x.name.clone(); }
        });
    });
    if delete {
        let gone = o.scenarios.remove(index);
        if o.default_scenario == gone.name { o.default_scenario.clear(); }
        index = 0;
    }
    s.scenario = index;
}

fn handler(ui: &mut Ui, s: &mut State, id: &str) {
    let Some(o) = s.definition(id).map(|d| &mut d.options) else { return };
    ui.horizontal(|ui| {
        ui.label(RichText::new("Optional JavaScript that answers before the examples. It has no network or file access.").size(12.0).color(pal(ui.ctx()).dim));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if o.handler.is_empty() { if widgets::secondary(ui, "Insert a sample").clicked() { o.handler = HANDLER.into(); } }
            else if widgets::ghost(ui, "Remove handler").clicked() { o.handler.clear(); }
        });
    });
    ui.allocate_ui(vec2(ui.available_width(), ui.available_height()), |ui| {
        code::Code::new(egui::Id::unique(("mock-handler", id)), Lang::JavaScript).hint("return { status: 200, body: { hello: \"world\" } };").show(ui, &mut o.handler);
    });
}

pub fn demo(app: &mut AppState) {
    let now = chrono::Utc::now().timestamp_millis();
    let example = |name: &str, method: &str, path: &str, status: u16| Example { id: name.into(), name: name.into(), method: method.into(), url: format!("{{{{base_url}}}}{path}"), status, body: "{}".into(), ..Default::default() };
    if let Some(Item::Request(r)) = app.collection_mut("c-orders").and_then(|c| c.find_mut("r-list")) {
        r.examples = vec![example("200 OK", "GET", "/v1/orders", 200), example("401 Unauthorized", "GET", "/v1/orders", 401)];
    }
    let mut s = std::mem::take(&mut app.mocks);
    s.sync(app);
    s.open_collection(app, "c-orders");
    let mut refused = super::routes::new_response("Missing tenant");
    refused.status = 401;
    refused.body = "{\n  \"error\": \"unknown tenant\"\n}".into();
    refused.rules = vec![MockRule { target: "header".into(), key: "x-tenant".into(), op: "not_equals".into(), value: "acme".into() }, MockRule { target: "query".into(), key: "limit".into(), op: "exists".into(), value: String::new() }];
    s.add("Payments stub".into(), Source::Routes { routes: vec![
        ManualRoute { method: "GET".into(), path: "/v1/payments/:id".into(), responses: vec![super::routes::new_response("OK"), refused] },
        ManualRoute { method: "POST".into(), path: "/v1/payments".into(), responses: vec![super::routes::new_response("Created")] },
    ] }, None);
    if let Some(o) = s.definition("c-orders").map(|d| &mut d.options) {
        o.scenarios = vec![Scenario { name: "slow".into(), latency_ms: 1500, ..Default::default() }, Scenario { name: "rate-limited".into(), rate_limit_per_minute: 30, ..Default::default() }];
    }
    let mut server = Server { addr: "127.0.0.1:4010".parse().ok(), ..Default::default() };
    server.applied = super::encode(s.definition("c-orders").expect("added above"));
    let rows = [("GET", "/v1/orders", 200, Some("200 OK")), ("POST", "/v1/orders", 201, Some("state")), ("GET", "/v1/orders/17", 200, Some("state")), ("GET", "/health", 200, Some("handler")), ("GET", "/v1/invoices", 404, None), ("GET", "/v1/orders", 429, Some("rate-limited")), ("OPTIONS", "/v1/orders", 204, None), ("DELETE", "/v1/orders/17", 204, Some("state"))];
    server.hits = rows.iter().enumerate().map(|(i, r)| Hit { at_ms: now - i as i64 * 4200, method: r.0.into(), path: r.1.into(), status: r.2, matched: r.3.map(Into::into), trace: vec![
        "chose GET /v1/orders \"200 OK\" (200): it has no rules and no better match exists".into(),
        "rejected GET /v1/orders \"Filtered\" (200): rule query status equals \"open\" not met".into(),
        "passed over GET /v1/orders \"401 Unauthorized\" (401): a more specific or earlier response won".into(),
    ] }).collect();
    s.servers.insert("c-orders".into(), server);
    s.hit = Some(0);
    app.mocks = s;
}
