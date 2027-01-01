//! No-code captures and checks, tags and inherited headers, shared by requests, folders and collections.
use crate::{state::AppState, theme::{self, pal}, widgets::{self, Icon, highlight::VarCtx, varfield::Field}};
use packet_core::*;
use packet_engine::{SendResult, declare};
use eframe::egui::{self, Id, RichText, Sense, Ui, UiBuilder, vec2};
use std::collections::HashSet;

/// What one capture found, shown with the test results.
#[derive(Clone, Debug, PartialEq)]
pub struct Captured { pub name: String, pub expr: String, pub scope: CaptureScope, /** `Ok(None)` = nothing there */ pub value: Result<Option<String>, String> }

/// Evaluated beside the send, off the UI thread.
pub fn captured(captures: &[Capture], result: &SendResult) -> Vec<Captured> {
    let Some(response) = &result.response else { return vec![] };
    captures.iter().filter(|c| c.enabled && !c.name.trim().is_empty()).map(|c| {
        let value = declare::value(&result.scopes.resolve(&c.expr), response)
            .map(|v| v.map(|v| match v { serde_json::Value::String(s) => s, v => v.to_string() }.chars().take(300).collect()))
            .map_err(|e| format!("{e:#}"));
        Captured { name: c.name.trim().into(), expr: c.expr.clone(), scope: c.scope, value }
    }).collect()
}

const SCOPES: [(CaptureScope, &str); 4] = [(CaptureScope::Local, "This run only"), (CaptureScope::Environment, "Environment"), (CaptureScope::Collection, "Collection"), (CaptureScope::Globals, "Globals")];
pub fn scope_label(s: CaptureScope) -> &'static str { SCOPES.iter().find(|x| x.0 == s).map_or("", |x| x.1) }

pub fn op_label(op: &str) -> &str {
    match op {
        "eq" => "equals", "neq" => "does not equal", "gt" => "is greater than", "gte" => "is at least", "lt" => "is less than", "lte" => "is at most",
        "in" => "is one of", "notIn" => "is not one of", "contains" => "contains", "notContains" => "does not contain", "length" => "has length",
        "matches" => "matches pattern", "notMatches" => "does not match pattern", "startsWith" => "starts with", "endsWith" => "ends with", "between" => "is between",
        "isEmpty" => "is empty", "isNotEmpty" => "is not empty", "isNull" => "is null", "isUndefined" => "is missing", "isDefined" => "exists",
        "isTruthy" => "is true-like", "isFalsy" => "is false-like", "isJson" => "is a JSON object", "isNumber" => "is a number", "isString" => "is text",
        "isBoolean" => "is true or false", "isArray" => "is a list", other => other,
    }
}
pub fn takes_value(op: &str) -> bool { !op.starts_with("is") }
fn value_hint(op: &str) -> &'static str { match op { "in" | "notIn" => "a, b, c", "between" => "1, 10", "matches" | "notMatches" => "regular expression", _ if takes_value(op) => "expected value", _ => "" } }

const EXPRESSIONS: &[&str] = &["res.status", "res.statusText", "res.time", "res.size", "res.body", "res.body.id", "res.headers.content-type", "$.data[0].id", "//item/id"];
const EXPR_HELP: &str = "Use res.status, res.time, res.size, res.headers.name, res.body.path, $.json.path or //xpath.";

/// One cell of a hand-laid table row.
fn cell(ui: &mut Ui, rect: egui::Rect, x: &mut f32, w: f32, salt: impl std::hash::Hash + std::fmt::Debug, add: impl FnOnce(&mut Ui)) {
    let r = egui::Rect::from_min_size(egui::pos2(*x, rect.top()), vec2(w, rect.height())).shrink2(vec2(2.0, 0.0));
    let mut c = ui.new_child(UiBuilder::new().max_rect(r).id_salt(salt).layout(egui::Layout::left_to_right(egui::Align::Center)));
    c.set_clip_rect(r.expand(2.0).intersect(c.clip_rect()));
    add(&mut c);
    *x += w;
}

fn header(ui: &mut Ui, total: f32, titles: &[(&str, f32)]) {
    let p = pal(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(vec2(total, 20.0), Sense::hover());
    let mut x = rect.left() + 28.0;
    for (t, w) in titles {
        ui.painter().text(egui::pos2(x + 8.0, rect.center().y), egui::Align2::LEFT_CENTER, t, theme::ui_font(11.5), p.dim);
        x += w;
    }
}

pub fn captures(ui: &mut Ui, id: Id, list: &mut Vec<Capture>, vars: &VarCtx, no_environment: bool) {
    widgets::caption(ui, "Save response values to variables");
    if list.is_empty() {
        widgets::hint(ui, "Keep a value from the response, such as a token or an id, for later requests. No script needed.");
        if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Plus), "Add a capture").clicked() { list.push(Capture::default()); }
        return;
    }
    let total = ui.available_width().max(420.0);
    let flex = total - 28.0 - 28.0 - 140.0;
    let (wn, we) = (flex * 0.35, flex * 0.65);
    header(ui, total, &[("Variable", wn), ("Value from the response", we), ("Save in", 140.0)]);
    let mut remove = None;
    for (i, c) in list.iter_mut().enumerate() {
        let (rect, _) = ui.allocate_exact_size(vec2(total, 30.0), Sense::hover());
        let mut x = rect.left();
        cell(ui, rect, &mut x, 28.0, (i, "on"), |ui| { ui.checkbox(&mut c.enabled, ""); });
        cell(ui, rect, &mut x, wn, (i, "n"), |ui| { Field::new(id.with((i, "name"))).hint("variable name").width(wn - 8.0).show(ui, &mut c.name); });
        cell(ui, rect, &mut x, we, (i, "e"), |ui| { Field::new(id.with((i, "expr"))).hint("res.body.token").words(EXPRESSIONS).vars(vars).width(we - 8.0).show(ui, &mut c.expr); });
        cell(ui, rect, &mut x, 140.0, (i, "s"), |ui| {
            widgets::combo((id, i, "scope")).width(122.0).selected_text(scope_label(c.scope)).show_ui(ui, |ui| for (s, n) in SCOPES { ui.selectable_value(&mut c.scope, s, n); });
        });
        cell(ui, rect, &mut x, 28.0, (i, "x"), |ui| if widgets::icon_button_sized(ui, Icon::Trash, "Delete capture", 22.0, false).clicked() { remove = Some(i); });
    }
    if let Some(i) = remove { list.remove(i); }
    if widgets::button(ui, widgets::Kind::Ghost, Some(Icon::Plus), "Add a capture").clicked() { list.push(Capture::default()); }
    widgets::hint(ui, EXPR_HELP);
    if no_environment && list.iter().any(|c| c.enabled && c.scope == CaptureScope::Environment) {
        ui.label(RichText::new("No environment is selected, so values saved in the environment are lost.").size(12.0).color(pal(ui.ctx()).warn));
    }
}

pub fn asserts(ui: &mut Ui, id: Id, list: &mut Vec<Assertion>, vars: &VarCtx) {
    widgets::caption(ui, "Checks on the response");
    if list.is_empty() {
        widgets::hint(ui, "Test the response without writing a script. Results appear under Test results.");
        if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Plus), "Add a check").clicked() { list.push(Assertion { value: "200".into(), ..Default::default() }); }
        return;
    }
    let total = ui.available_width().max(420.0);
    let flex = total - 28.0 - 28.0 - 170.0;
    let (we, wv) = (flex * 0.52, flex * 0.48);
    header(ui, total, &[("What to check", we), ("Condition", 170.0), ("Expected", wv)]);
    let mut remove = None;
    for (i, a) in list.iter_mut().enumerate() {
        let (rect, _) = ui.allocate_exact_size(vec2(total, 30.0), Sense::hover());
        let mut x = rect.left();
        cell(ui, rect, &mut x, 28.0, (i, "on"), |ui| { ui.checkbox(&mut a.enabled, ""); });
        cell(ui, rect, &mut x, we, (i, "e"), |ui| { Field::new(id.with((i, "expr"))).hint("res.status").words(EXPRESSIONS).vars(vars).width(we - 8.0).show(ui, &mut a.expr); });
        cell(ui, rect, &mut x, 170.0, (i, "o"), |ui| {
            widgets::combo((id, i, "op")).width(152.0).selected_text(op_label(&a.op)).height(320.0).show_ui(ui, |ui| {
                for op in ASSERT_OPS { if ui.selectable_label(a.op == op, op_label(op)).clicked() { a.op = op.into(); } }
            });
        });
        cell(ui, rect, &mut x, wv, (i, "v"), |ui| {
            if takes_value(&a.op) { Field::new(id.with((i, "val"))).hint(value_hint(&a.op)).vars(vars).width(wv - 8.0).show(ui, &mut a.value); }
        });
        cell(ui, rect, &mut x, 28.0, (i, "x"), |ui| if widgets::icon_button_sized(ui, Icon::Trash, "Delete check", 22.0, false).clicked() { remove = Some(i); });
    }
    if let Some(i) = remove { list.remove(i); }
    if widgets::button(ui, widgets::Kind::Ghost, Some(Icon::Plus), "Add a check").clicked() { list.push(Assertion { value: "200".into(), ..Default::default() }); }
    widgets::hint(ui, EXPR_HELP);
}

/// Every tag used anywhere in the workspace.
pub fn all_tags(app: &AppState) -> Vec<String> {
    let mut out = std::collections::BTreeSet::new();
    for c in &app.ws.collections {
        out.extend(c.tags.iter().cloned());
        c.walk(&mut |_, i| match i { Item::Folder(f) => out.extend(f.tags.iter().cloned()), Item::Request(r) => out.extend(r.tags.iter().cloned()) });
    }
    out.into_iter().collect()
}

/// Removable chips and an input that suggests existing tags.
pub fn tags(ui: &mut Ui, id: Id, tags: &mut Vec<String>, known: &[String], inherited: &[String]) {
    let p = pal(ui.ctx());
    ui.spacing_mut().item_spacing.x = 6.0;
    for t in inherited.iter().filter(|t| !tags.contains(t)) { widgets::chip(ui, t, p.faint).on_hover_text("Inherited from the folder or collection"); }
    let mut remove = None;
    for (i, t) in tags.iter().enumerate() {
        let b = egui::Button::new(RichText::new(format!("{t}  ×")).size(11.5).color(p.info)).fill(theme::alpha(p.info, 30)).corner_radius(10);
        if ui.add(b).on_hover_text("Remove tag").clicked() { remove = Some(i); }
    }
    if let Some(i) = remove { tags.remove(i); }
    let mut text: String = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    let words: Vec<&str> = known.iter().map(String::as_str).filter(|k| !tags.iter().any(|t| t == k)).collect();
    let (r, picked) = Field::new(id.with("input")).hint("Add tag").words(&words).width(110.0).size(11.5).show(ui, &mut text);
    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    if enter || picked {
        let t = text.trim().to_string();
        if !t.is_empty() && !tags.contains(&t) { tags.push(t); }
        text.clear();
        if enter { r.request_focus(); }
    }
    ui.data_mut(|d| d.insert_temp(id, text));
}

#[derive(Debug, PartialEq)]
pub struct Inherited { pub key: String, pub value: String, pub from: String, /** the request's own row wins */ pub replaced: bool }

/// Headers the request gets from its collection and folders, outermost first.
pub fn inherited_headers(c: &Collection, request: &Request) -> Vec<Inherited> {
    fn chain<'a>(items: &'a [Item], id: &str, path: &mut Vec<&'a Folder>) -> bool {
        items.iter().any(|i| match i {
            Item::Request(r) => r.id == id,
            Item::Folder(f) => { path.push(f); let found = chain(&f.items, id, path); if !found { path.pop(); } found }
        })
    }
    let mut folders = vec![];
    if !chain(&c.items, &request.id, &mut folders) { return vec![]; }
    let levels = std::iter::once((c.name.as_str(), c.headers.as_slice())).chain(folders.iter().map(|f| (f.name.as_str(), f.headers.as_slice())));
    let mut out: Vec<Inherited> = vec![];
    for (from, headers) in levels {
        for h in headers.iter().filter(|h| h.enabled && !h.key.is_empty()) {
            out.retain(|x| !x.key.eq_ignore_ascii_case(&h.key));
            let replaced = request.headers.iter().any(|o| o.key.eq_ignore_ascii_case(&h.key));
            out.push(Inherited { key: h.key.clone(), value: h.value.clone(), from: from.into(), replaced });
        }
    }
    out
}

pub fn inherited_table(ui: &mut Ui, rows: &[Inherited]) {
    if rows.is_empty() { return; }
    let p = pal(ui.ctx());
    widgets::caption(ui, "Inherited headers");
    widgets::card(ui, |ui| {
        ui.set_width(ui.available_width());
        egui::Grid::new("inherited-headers").num_columns(3).spacing([18.0, 4.0]).show(ui, |ui| {
            for h in rows {
                let style = |t: RichText| if h.replaced { t.strikethrough() } else { t };
                ui.label(style(RichText::new(&h.key).monospace().color(p.dim)));
                let value: String = crate::state::send::mask_header(&h.key, &h.value).chars().take(60).collect();
                ui.label(style(RichText::new(value).monospace().color(p.faint)));
                ui.label(RichText::new(if h.replaced { "replaced by your header".into() } else { format!("from {}", h.from) }).size(11.5).color(p.faint));
                ui.end_row();
            }
        });
    });
    ui.add_space(8.0);
}

/// What the captures of the last send found.
pub fn captured_list(ui: &mut Ui, list: &[Captured], secrets: &HashSet<String>) {
    if list.is_empty() { return; }
    let p = pal(ui.ctx());
    widgets::caption(ui, "Saved variables");
    for c in list {
        ui.horizontal(|ui| {
            let (label, color) = match &c.value { Ok(Some(_)) => ("SAVED", p.success), Ok(None) => ("NOT FOUND", p.warn), Err(_) => ("ERROR", p.error) };
            widgets::chip(ui, label, color);
            ui.label(RichText::new(&c.name).monospace());
            let text = match &c.value {
                Ok(Some(v)) => if secrets.contains(&c.name) { "••••••••".into() } else { v.replace('\n', " ").chars().take(80).collect() },
                Ok(None) => format!("nothing at {}", c.expr),
                Err(e) => e.clone(),
            };
            ui.add(egui::Label::new(RichText::new(text).size(12.0).color(p.dim)).truncate());
            ui.label(RichText::new(scope_label(c.scope)).size(11.0).color(p.faint));
        });
    }
    ui.add_space(6.0);
}
