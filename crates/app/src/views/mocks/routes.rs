//! What a mock answers with: the route editor, or an overview of the examples behind it.
use super::State;
use crate::{state::{AppState, Section}, theme::{self, pal}, views::pagekit as kit, widgets::{self, Icon, Kind, code, highlight::Lang, kvtable}};
use packet_core::{Example, Item, MockRule};
use packet_engine::mock::{self, ManualRoute, Source};
use eframe::egui::{self, RichText, Ui, vec2};
use kit::{Cell, col, num};

const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
const TARGETS: [(&str, &str); 4] = [("header", "Header"), ("query", "Query"), ("body", "Body"), ("path", "Path")];
const OPS: [(&str, &str); 5] = [("equals", "equals"), ("not_equals", "does not equal"), ("contains", "contains"), ("matches", "matches regex"), ("exists", "exists")];

pub fn new_response(name: &str) -> Example {
    Example { id: packet_core::new_id(), name: name.into(), status: 200, headers: vec![packet_core::KeyValue::new("Content-Type", "application/json")], body: "{\n  \"ok\": true\n}".into(), ..Default::default() }
}

pub fn ui(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let id = s.selected.clone();
    let Some(source) = s.mocks.iter().find(|m| m.id == id).map(|m| m.source.clone()) else { return };
    match source {
        Source::Routes { .. } => {
            let (route, response) = (&mut s.route, &mut s.response);
            let Some(Source::Routes { routes }) = s.mocks.iter_mut().find(|m| m.id == id).map(|m| &mut m.source) else { return };
            editor(ui, &id, routes, route, response);
        }
        Source::Collection { id: collection } => examples(ui, app, &collection),
        Source::OpenApi { path } => spec(ui, app, s, &path),
    }
}

/// Examples of a collection, with the way to the request that owns each one.
fn examples(ui: &mut Ui, app: &mut AppState, collection: &str) {
    let p = pal(ui.ctx());
    let Some(c) = app.collection(collection).or_else(|| app.ws.collections.iter().find(|c| c.name == collection)) else {
        return kit::warning(ui, p.error, "The collection of this mock no longer exists.");
    };
    let cid = c.id.clone();
    let mut rows = vec![];
    c.walk(&mut |_, i| if let Item::Request(r) = i {
        for e in &r.examples {
            let method = if e.method.is_empty() { r.method.clone() } else { e.method.clone() };
            rows.push((r.id.clone(), method, if e.url.is_empty() { r.url.clone() } else { e.url.clone() }, e.clone()));
        }
    });
    if rows.is_empty() {
        widgets::empty_state(ui, Icon::Mock, "No saved examples", "Send a request, then choose Save response, Save as example. The mock replies with those examples.");
        return;
    }
    widgets::hint(ui, "Click an example to edit it and its conditions.");
    let hit = kit::table(ui, "mock-examples", &[col("", 48.0), col("URL", 0.0), col("Example", 170.0), num("Rules", 48.0), num("Status", 56.0)], rows.len(), None, |i| {
        let (_, method, url, e) = &rows[i];
        let (status, rules) = (e.status, e.rules.len());
        vec![Cell::Method(method.clone()), Cell::Mono(url.clone(), p.text), Cell::Text(e.name.clone(), p.dim), Cell::Mono(if rules == 0 { "-".into() } else { rules.to_string() }, p.dim), Cell::Mono(status.to_string(), theme::status_color(&p, status))]
    });
    if let Some(i) = hit {
        open_example(app, &cid, &rows[i].0, rows[i].3.clone());
    }
}

/// Opens the request of an example with the example editor on it.
pub(crate) fn open_example(app: &mut AppState, collection: &str, request: &str, example: Example) {
    app.open_request(collection, request, true);
    app.section = Section::Collections;
    if let Some(id) = app.tabs.get(app.active).map(|t| t.id) && let Some(r) = app.request_tab_mut(id) { crate::views::examples::edit(r, example, false); }
}

fn spec(ui: &mut Ui, app: &mut AppState, s: &mut State, path: &str) {
    let p = pal(ui.ctx());
    ui.horizontal(|ui| {
        ui.add(egui::Label::new(RichText::new(path).monospace().size(12.0)).truncate().selectable(true));
        if widgets::ghost(ui, "Reload").clicked() { s.spec_preview = None; }
    });
    widgets::hint(ui, "Responses come from the document. Restart the mock after editing it.");
    if s.spec_preview.as_ref().is_none_or(|x| x.0 != path) {
        let file = app.store.root.join(path);
        let read = std::fs::read_to_string(&file).map_err(anyhow::Error::from).and_then(|t| mock::from_openapi(path, &t)).map(|c| {
            let mut out = vec![];
            c.walk(&mut |_, i| if let Item::Request(r) = i { for e in &r.examples { out.push((r.method.clone(), r.url.clone(), e.status)); } });
            out
        });
        s.spec_preview = Some((path.to_owned(), read.map_err(|e| format!("{e:#}"))));
    }
    match &s.spec_preview.as_ref().expect("filled above").1 {
        Err(e) => kit::warning(ui, p.error, e),
        Ok(rows) => {
            kit::table(ui, "mock-spec", &[col("", 48.0), col("Path", 0.0), num("Status", 56.0)], rows.len(), None, |i| {
                let (method, url, status) = &rows[i];
                let shown = if *status == 0 { "default".into() } else { status.to_string() };
                vec![Cell::Method(method.clone()), Cell::Mono(url.clone(), p.text), Cell::Mono(shown, theme::status_color(&p, *status))]
            });
        }
    }
}

fn pick(ui: &mut Ui, salt: impl std::hash::Hash + std::fmt::Debug, width: f32, value: &mut String, options: &[(&str, &str)]) {
    let shown = options.iter().find(|o| o.0 == value).map_or(value.as_str(), |o| o.1).to_owned();
    widgets::combo(salt).width(width).selected_text(shown).show_ui(ui, |ui| {
        for (v, label) in options { if ui.selectable_label(value == v, *label).clicked() { *value = (*v).into(); } }
    });
}

fn editor(ui: &mut Ui, mock: &str, routes: &mut Vec<ManualRoute>, route: &mut usize, response: &mut usize) {
    let p = pal(ui.ctx());
    egui::ScrollArea::vertical().id_salt(("mock-routes", mock)).auto_shrink(false).show(ui, |ui| {
        ui.horizontal(|ui| {
            widgets::caption(ui, &format!("Routes ({})", routes.len()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::button(ui, Kind::Secondary, Some(Icon::Plus), "Add route").clicked() {
                    routes.push(ManualRoute { method: "GET".into(), path: "/new".into(), responses: vec![new_response("OK")] });
                    (*route, *response) = (routes.len() - 1, 0);
                }
            });
        });
        if routes.is_empty() {
            widgets::hint(ui, "Add a route to have something to answer with.");
            return;
        }
        *route = (*route).min(routes.len() - 1);
        egui::ScrollArea::vertical().id_salt("mock-route-list").max_height(104.0).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (i, r) in routes.iter().enumerate() {
                let (rect, row) = widgets::row(ui, 26.0, i == *route);
                widgets::paint_method(ui.painter(), egui::Rect::from_min_size(rect.min, vec2(40.0, rect.height())), &p, &r.method);
                widgets::paint_text(ui.painter(), egui::pos2(rect.left() + 50.0, rect.center().y), rect.width() - 56.0, &r.path, theme::mono(12.0), p.text);
                row.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, i == *route, format!("{} {}", r.method, r.path)));
                if row.clicked() { (*route, *response) = (i, 0); }
            }
        });
        ui.separator();
        let mut remove_route = false;
        let r = &mut routes[*route];
        ui.horizontal(|ui| {
            widgets::combo(("mock-method", mock)).width(86.0).selected_text(r.method.clone()).show_ui(ui, |ui| {
                for m in METHODS { if ui.selectable_label(r.method == m, m).clicked() { r.method = m.into(); } }
            });
            widgets::input(ui, &mut r.path, "/orders/:id", ui.available_width() - 44.0);
            remove_route = widgets::icon_button(ui, Icon::Trash, "Delete route").clicked();
        });
        if remove_route {
            routes.remove(*route);
            (*route, *response) = (route.saturating_sub(1), 0);
            return;
        }
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            widgets::caption(ui, "Responses");
            for (i, e) in r.responses.iter().enumerate() {
                if ui.selectable_label(i == *response, format!("{} {}", e.status, e.name)).clicked() { *response = i; }
            }
            if widgets::icon_button(ui, Icon::Plus, "Add response").clicked() {
                r.responses.push(new_response(&format!("Response {}", r.responses.len() + 1)));
                *response = r.responses.len() - 1;
            }
        });
        if r.responses.is_empty() {
            widgets::hint(ui, "This route has no response, so it never answers.");
            return;
        }
        *response = (*response).min(r.responses.len() - 1);
        let mut remove = false;
        let at = *response;
        let e = &mut r.responses[at];
        ui.horizontal(|ui| {
            ui.label(RichText::new("Name").color(p.dim));
            widgets::input(ui, &mut e.name, "Name", (ui.available_width() - 150.0).max(80.0));
            ui.label(RichText::new("Status").color(p.dim));
            ui.add_sized([56.0, 26.0], egui::DragValue::new(&mut e.status).range(100..=599));
            remove = widgets::icon_button(ui, Icon::Trash, "Delete response").clicked();
        });
        conditions(ui, mock, e);
        ui.add_space(6.0);
        kvtable::Table::new(egui::Id::unique(("mock-headers", mock, *route, at))).key_label("Header").show_titled(ui, &mut e.headers, |ui| widgets::caption(ui, "Headers"));
        ui.add_space(6.0);
        widgets::caption(ui, "Body");
        ui.allocate_ui(vec2(ui.available_width(), 170.0), |ui| {
            ui.set_min_height(170.0);
            code::Code::new(egui::Id::unique(("mock-body", mock, *route, at)), Lang::Json).hint("Response body; {{$guid}} and other variables are filled in").show(ui, &mut e.body);
        });
        if remove { r.responses.remove(at); *response = 0; }
    });
}

fn conditions(ui: &mut Ui, mock: &str, e: &mut Example) {
    let p = pal(ui.ctx());
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        widgets::caption(ui, "Only answer when");
        if e.rules.len() > 1 { widgets::segmented(ui, &mut e.rules_any, &[(false, "all match"), (true, "any matches")]); }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::ghost(ui, "Add condition").clicked() { e.rules.push(MockRule { target: "query".into(), op: "equals".into(), ..Default::default() }); }
        });
    });
    if e.rules.is_empty() {
        ui.label(RichText::new("No conditions: used for every request on this route unless a response with met conditions wins.").size(11.5).color(p.faint));
        return;
    }
    let mut gone = None;
    for (i, rule) in e.rules.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            pick(ui, ("rule-target", mock, i), 74.0, &mut rule.target, &TARGETS);
            let room = (ui.available_width() - 130.0 - 30.0 - 16.0).max(120.0);
            let hint = match rule.target.as_str() { "body" => "JSON path, empty = whole", "path" => "parameter, empty = whole", _ => "name" };
            widgets::input(ui, &mut rule.key, hint, room * 0.5 - 18.0);
            pick(ui, ("rule-op", mock, i), 110.0, &mut rule.op, &OPS);
            ui.add_enabled_ui(rule.op != "exists", |ui| widgets::input(ui, &mut rule.value, "value", (ui.available_width() - 44.0).max(40.0)));
            if widgets::icon_button(ui, Icon::Close, "Remove condition").clicked() { gone = Some(i); }
        });
    }
    if let Some(i) = gone { e.rules.remove(i); }
}
