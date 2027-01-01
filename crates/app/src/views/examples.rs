//! Saved examples: rename, edit, write by hand, duplicate, and the rules that pick one on a mock server.
use crate::{state::{AppState, RequestTab}, theme::{self, pal}, widgets::{self, Icon, code::Code, highlight::Lang, kvtable::Table}};
use packet_core::*;
use eframe::egui::{self, Id, RichText, Ui};

pub struct Editor { pub draft: Example, pub new: bool }

pub fn blank(r: &Request) -> Example {
    Example {
        id: new_id(), name: "New example".into(), method: r.method.clone(), url: crate::views::request::compose_url(r), status: 200, reason: "OK".into(),
        headers: vec![KeyValue::new("Content-Type", "application/json")], body: "{\n}".into(), ..Default::default()
    }
}
pub fn edit(r: &mut RequestTab, example: Example, new: bool) { r.view.editor = Some(Box::new(Editor { draft: example, new })); }

pub fn duplicate(app: &mut AppState, r: &mut RequestTab, index: usize) {
    let Some(mut e) = r.draft.examples.get(index).cloned() else { return };
    e.id = new_id();
    e.name = format!("{} copy", e.name);
    store(app, r, e);
}

/// Adds or replaces the example, in the saved request too so closing the tab does not lose it.
pub fn store(app: &mut AppState, r: &mut RequestTab, e: Example) {
    fn put(list: &mut Vec<Example>, e: &Example) {
        match list.iter_mut().find(|x| x.id == e.id) { Some(x) => *x = e.clone(), None => list.push(e.clone()) }
    }
    put(&mut r.draft.examples, &e);
    if let (Some(c), Some(saved)) = (r.collection.clone(), r.saved.as_mut()) {
        put(&mut saved.examples, &e);
        let s = saved.clone();
        app.upsert_request(&c, None, s);
    }
}

const TARGETS: [(&str, &str); 4] = [("header", "Header"), ("query", "Query parameter"), ("body", "Body field"), ("path", "Path")];
const OPS: [(&str, &str); 5] = [("equals", "equals"), ("not_equals", "does not equal"), ("contains", "contains"), ("matches", "matches pattern"), ("exists", "exists")];
fn label<'a>(list: &[(&str, &'a str)], key: &str) -> &'a str { list.iter().find(|x| x.0 == key).map_or("Choose", |x| x.1) }

fn rules(ui: &mut Ui, e: &mut Example) {
    widgets::caption(ui, "Mock rules");
    widgets::hint(ui, "A mock server returns this example only for requests that match. Without rules it can always be chosen.");
    if e.rules.len() > 1 {
        widgets::segmented(ui, &mut e.rules_any, &[(false, "All rules must match"), (true, "Any rule is enough")]);
    }
    let mut remove = None;
    for (i, m) in e.rules.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            widgets::combo(("rule-target", i)).width(130.0).selected_text(label(&TARGETS, &m.target)).show_ui(ui, |ui| for (k, n) in TARGETS { if ui.selectable_label(m.target == k, n).clicked() { m.target = k.into(); } });
            if m.target != "path" {
                let hint = if m.target == "body" { "user.id" } else { "name" };
                widgets::input(ui, &mut m.key, hint, 150.0);
            }
            widgets::combo(("rule-op", i)).width(130.0).selected_text(label(&OPS, &m.op)).show_ui(ui, |ui| for (k, n) in OPS { if ui.selectable_label(m.op == k, n).clicked() { m.op = k.into(); } });
            if m.op != "exists" { widgets::input(ui, &mut m.value, "value", (ui.available_width() - 40.0).clamp(80.0, 200.0)); }
            if widgets::icon_button(ui, Icon::Trash, "Delete rule").clicked() { remove = Some(i); }
        });
    }
    if let Some(i) = remove { e.rules.remove(i); }
    if widgets::button(ui, widgets::Kind::Ghost, Some(Icon::Plus), "Add a rule").clicked() { e.rules.push(MockRule { target: "header".into(), op: "equals".into(), ..Default::default() }); }
}

pub fn show(ctx: &egui::Context, app: &mut AppState, r: &mut RequestTab) {
    let Some(mut ed) = r.view.editor.take() else { return };
    let p = pal(ctx);
    let screen = ctx.content_rect();
    let (mut save, mut cancel) = (false, false);
    egui::Modal::new(Id::unique("example-editor")).frame(crate::views::dialogs::frame(ctx)).show(ctx, |ui| {
        ui.set_width(720.0_f32.min(screen.width() - 80.0));
        ui.label(theme::semibold(if ed.new { "New example" } else { "Edit example" }).size(16.0));
        ui.add_space(6.0);
        egui::ScrollArea::vertical().max_height(screen.height() - 190.0).auto_shrink([false, true]).show(ui, |ui| {
            let e = &mut ed.draft;
            widgets::form_row(ui, "Name", |ui| widgets::input(ui, &mut e.name, "Example name", 360.0));
            widgets::form_row(ui, "Status", |ui| {
                ui.add(egui::DragValue::new(&mut e.status).range(100..=599).speed(0.2));
                widgets::input(ui, &mut e.reason, "Reason, such as OK", 200.0);
            });
            widgets::form_row(ui, "Description", |ui| widgets::input(ui, &mut e.description, "What this example shows", ui.available_width().min(480.0)));
            ui.add_space(6.0);
            Table::new(Id::unique(("example-headers", &e.id))).show_titled(ui, &mut e.headers, |ui| widgets::caption(ui, "Response headers"));
            ui.add_space(8.0);
            widgets::caption(ui, "Response body");
            let mime = e.headers.iter().find(|h| h.enabled && h.key.eq_ignore_ascii_case("content-type")).map_or(String::new(), |h| h.value.clone());
            let height = (screen.height() * 0.22).clamp(100.0, 200.0);
            ui.allocate_ui(egui::vec2(ui.available_width(), height), |ui| {
                Code::new(Id::unique(("example-body", &e.id)), Lang::from_mime(&mime)).height(height).show(ui, &mut e.body);
            });
            ui.add_space(8.0);
            rules(ui, e);
        });
        ui.add_space(8.0);
        if r.saved.is_none() { ui.label(RichText::new("The request is not saved yet; save it to keep its examples.").size(12.0).color(p.warn)); }
        widgets::right_row(ui, |ui| {
            let named = !ed.draft.name.trim().is_empty();
            if ui.add_enabled_ui(named, |ui| widgets::primary(ui, "Save example")).inner.clicked() { save = true; }
            if widgets::ghost(ui, "Cancel").clicked() { cancel = true; }
        });
    });
    // Clicking outside must not throw the edit away; Escape does, as Cancel.
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && !egui::Popup::is_any_open(ctx) { cancel = true; }
    if save { store(app, r, ed.draft); app.toasts.success("Example saved"); }
    else if !cancel { r.view.editor = Some(ed); }
}
