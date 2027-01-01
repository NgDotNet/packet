//! API Specs: OpenAPI files in `<workspace>/specs` with lint, outline, generation, drift and docs.
mod editor;
pub mod panels;
mod review;
pub mod sync;

use crate::{state::AppState, theme::{self, pal}, widgets::{self, Icon, Kind, confirm::Confirm, highlight::Lang}};
use packet_convert::lint::{self, Finding};
use packet_core::store::write_atomic;
use eframe::egui::{self, Frame, Margin, RichText, Ui};
use egui_commonmark::CommonMarkCache;
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Tab { #[default] Lint, Outline, Drift, Docs, Secrets, Ruleset }

/// The two halves of the page.
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Page { #[default] Files, Sync }

#[derive(Clone)]
pub struct SecretFinding { pub file: String, pub line: usize, pub rule: String }

#[derive(Default)]
pub struct State {
    pub files: Vec<String>,
    pub current: Option<String>,
    pub text: String,
    /// Time of the last unsaved edit.
    pub changed_at: Option<f64>,
    listed: bool,
    pub new_name: String,
    pub tab: Tab,
    pub findings: Vec<Finding>,
    pub lint_error: Option<String>,
    pub lint_due: Option<f64>,
    lint_generation: u64,
    pub linting: bool,
    pub ruleset: String,
    pub jump: Option<usize>,
    pub outline: Vec<panels::Operation>,
    pub drift_collection: Option<String>,
    pub drift: Option<Result<Vec<Finding>, String>>,
    pub preview: Option<String>,
    pub cache: CommonMarkCache,
    pub secrets: Option<Vec<SecretFinding>>,
    pub scanning: bool,
    pub page: Page,
    pub sync: sync::State,
    /// Web address for a new specification.
    pub url: Option<String>,
    pub fetching: bool,
}

fn dir(app: &AppState) -> PathBuf { app.store.root.join("specs") }
const RULESET: &str = ".ruleset.yaml";

fn lang(name: &str) -> Lang { if name.ends_with(".json") { Lang::Json } else { Lang::Yaml } }

fn is_spec(name: &str) -> bool { [".yaml", ".yml", ".json"].iter().any(|e| name.ends_with(e)) && !name.starts_with('.') }

pub fn list(app: &mut AppState) {
    let mut files: Vec<String> = std::fs::read_dir(dir(app)).into_iter().flatten().flatten()
        .filter_map(|e| e.file_name().into_string().ok()).filter(|n| is_spec(n)).collect();
    files.sort_by_key(|n| n.to_lowercase());
    app.apispecs.files = files;
    app.apispecs.ruleset = std::fs::read_to_string(dir(app).join(RULESET)).unwrap_or_default();
    app.apispecs.listed = true;
}

pub fn open(app: &mut AppState, name: &str) {
    flush(app);
    match std::fs::read_to_string(dir(app).join(name)) {
        Ok(text) => {
            let s = &mut app.apispecs;
            s.current = Some(name.into());
            s.text = text;
            s.findings.clear();
            s.drift = None;
            s.preview = None;
            s.lint_due = Some(0.0);
        }
        Err(e) => app.toasts.error(format!("Cannot open {name}: {e}")),
    }
}

/// Writes pending edits.
pub fn flush(app: &mut AppState) {
    if app.apispecs.changed_at.take().is_none() { return; }
    let Some(name) = app.apispecs.current.clone() else { return };
    if let Err(e) = write_atomic(&dir(app).join(&name), app.apispecs.text.as_bytes()) { app.toasts.error(format!("{name} not saved: {e}")); }
}

/// Creates (or overwrites nothing) a spec and opens it.
pub fn add(app: &mut AppState, name: &str, content: &str) {
    let mut name = name.trim().to_owned();
    if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\', ':']) { return app.toasts.error("Enter a plain file name such as orders.yaml"); }
    if !is_spec(&name) { name.push_str(".yaml"); }
    let path = dir(app).join(&name);
    if path.exists() { return app.toasts.error(format!("{name} already exists")); }
    if let Err(e) = write_atomic(&path, content.as_bytes()) { return app.toasts.error(format!("Not created: {e}")); }
    app.apispecs.new_name.clear();
    list(app);
    open(app, &name);
}

pub const TEMPLATE: &str = "openapi: 3.0.3\ninfo:\n  title: New API\n  version: 1.0.0\nservers:\n  - url: https://api.example.com\npaths:\n  /health:\n    get:\n      summary: Health check\n      operationId: health\n      responses:\n        '200':\n          description: OK\n";

fn import_file(app: &mut AppState) {
    app.bg.pick_file(|app, path| {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "spec.yaml".into());
        match std::fs::read_to_string(&path) { Ok(t) => add(app, &name, &t), Err(e) => app.toasts.error(format!("Cannot read {name}: {e}")) }
    });
}

/// Downloads a document into a new file of the workspace.
pub fn from_url(app: &mut AppState, address: String) {
    if app.apispecs.fetching { return; }
    app.apispecs.fetching = true;
    let (engine, root) = (app.engine.clone(), app.store.root.clone());
    app.bg.spawn(async move { packet_engine::fetch::document(&engine, &address, Default::default()).await.map_err(|e| format!("{e:#}")) }, move |app, r| {
        app.apispecs.fetching = false;
        if app.store.root != root { return; }
        match r.and_then(|(name, bytes)| String::from_utf8(bytes).map(|t| (name, t)).map_err(|_| "The document is not text".into())) {
            Err(e) => app.toasts.error(e),
            Ok((name, text)) => {
                let name = free_name(app, &name);
                app.apispecs.url = None;
                app.apispecs.page = Page::Files;
                add(app, &name, &text);
            }
        }
    });
}

fn free_name(app: &AppState, name: &str) -> String {
    let name = if is_spec(name) { name.to_owned() } else { format!("{}.yaml", name.trim_start_matches('.')) };
    let (stem, ext) = name.rsplit_once('.').unwrap_or((&name, "yaml"));
    let mut out = name.clone();
    let mut n = 2;
    while dir(app).join(&out).exists() { out = format!("{stem}-{n}.{ext}"); n += 1; }
    out
}

fn url_bar(ui: &mut Ui, app: &mut AppState) {
    let Some(mut url) = app.apispecs.url.take() else { return };
    let busy = app.apispecs.fetching;
    let (mut go, mut close) = (false, false);
    ui.horizontal(|ui| {
        let r = widgets::input(ui, &mut url, "https://example.com/openapi.yaml", (ui.available_width() - 170.0).max(160.0));
        if url.is_empty() && ui.memory(|m| m.focused().is_none()) { r.request_focus(); }
        go = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_enabled_ui(!busy, |ui| go |= widgets::button(ui, Kind::Primary, None, if busy { "Downloading…" } else { "Download" }).clicked());
        close = widgets::ghost(ui, "Cancel").clicked();
    });
    ui.add_space(6.0);
    if !close { app.apispecs.url = Some(url.clone()); }
    if go && !url.trim().is_empty() { from_url(app, url); }
}

/// Starts linting once typing pauses.
pub fn lint_now(app: &mut AppState) {
    app.apispecs.lint_due = None;
    app.apispecs.lint_generation += 1;
    let generation = app.apispecs.lint_generation;
    app.apispecs.linting = true;
    let text = app.apispecs.text.clone();
    let rules = app.apispecs.ruleset.clone();
    app.apispecs.outline = panels::outline(&text);
    app.bg.blocking(move || lint::openapi(&text, Some(&rules)).map_err(|e| format!("{e:#}")), move |app, r| {
        if app.apispecs.lint_generation != generation { return; }
        app.apispecs.linting = false;
        match r {
            Ok(f) => { app.apispecs.findings = f; app.apispecs.lint_error = None; }
            Err(e) => { app.apispecs.findings.clear(); app.apispecs.lint_error = Some(e); }
        }
    });
}

/// Debounced save and lint; called every frame so edits are not lost when the page is left.
pub fn tick(ctx: &egui::Context, app: &mut AppState) {
    let now = ctx.input(|i| i.time);
    if let Some(at) = app.apispecs.changed_at {
        if now - at >= 0.6 { flush(app); } else { ctx.request_repaint_after(std::time::Duration::from_millis(200)); }
    }
    if let Some(due) = app.apispecs.lint_due {
        if now >= due { lint_now(app); } else { ctx.request_repaint_after(std::time::Duration::from_millis(100)); }
    }
}

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    if !app.apispecs.listed {
        list(app);
        if app.apispecs.current.is_none() && let Some(f) = app.apispecs.files.first().cloned() { open(app, &f); }
    }
    app.apispecs.sync.follow(&app.store.root);
    ui.horizontal(|ui| {
        widgets::title(ui, "API Specs");
        ui.add_space(6.0);
        let found = app.apispecs.sync.found.len();
        let label = if found == 0 { "Sync".to_owned() } else { format!("Sync ({found})") };
        widgets::segmented(ui, &mut app.apispecs.page, &[(Page::Files, "Files"), (Page::Sync, &label)]);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if app.apispecs.page == Page::Sync { return; }
            if app.apispecs.current.is_some() && widgets::button(ui, Kind::Primary, Some(Icon::Collections), "Generate collection").clicked() { panels::generate(app); }
            if widgets::button(ui, Kind::Secondary, Some(Icon::Import), "Import file").clicked() { import_file(app); }
            if widgets::secondary(ui, "From URL").clicked() { app.apispecs.url = Some(String::new()); }
            ui.menu_button("From collection ⏷", |ui| {
                if app.ws.collections.is_empty() { ui.label("No collections in this workspace"); }
                for c in app.ws.collections.clone() {
                    if ui.button(&c.name).clicked() {
                        let safe: String = c.name.chars().map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
                        add(app, &format!("{safe}.yaml"), &packet_convert::export::openapi(&c));
                        ui.close();
                    }
                }
            });
        });
    });
    ui.add_space(8.0);
    if app.apispecs.page == Page::Sync { return review::ui(ui, app); }
    url_bar(ui, app);
    if app.apispecs.files.is_empty() {
        widgets::empty_state(ui, Icon::Spec, "Design and check your API", "OpenAPI files live in this workspace. Lint them, generate a collection, compare the two and publish HTML documentation.");
        ui.add_space(14.0);
        ui.vertical_centered(|ui| { if widgets::button(ui, Kind::Primary, Some(Icon::Plus), "New specification").clicked() { add(app, "openapi.yaml", TEMPLATE); } });
        return;
    }
    let width = ui.available_width();
    egui::Panel::left("spec-files").resizable(true).default_size(if width < 1000.0 { 150.0 } else { 200.0 }).size_range(130.0..=320.0).frame(Frame::new().inner_margin(Margin { left: 0, right: 8, top: 0, bottom: 0 })).show(ui, |ui| files(ui, app));
    egui::Panel::right("spec-side").resizable(true).default_size((width * 0.36).clamp(330.0, 480.0)).size_range(280.0..=(width * 0.6).max(300.0)).frame(Frame::new().inner_margin(Margin { left: 10, right: 0, top: 0, bottom: 0 })).show(ui, |ui| {
        ui.take_available_space();
        panels::ui(ui, app);
    });
    egui::CentralPanel::default().frame(Frame::new().inner_margin(Margin { left: 8, right: 0, top: 0, bottom: 0 })).show(ui, |ui| {
        let p = pal(ui.ctx());
        let Some(name) = app.apispecs.current.clone() else { return widgets::empty_state(ui, Icon::Spec, "No file open", "Pick a specification on the left.") };
        ui.horizontal(|ui| {
            ui.label(RichText::new(&name).monospace());
            ui.label(RichText::new(if app.apispecs.changed_at.is_some() { "editing…" } else { "saved" }).size(11.0).color(p.faint));
        });
        if editor::show(ui, ("spec", &name), &mut app.apispecs.text, lang(&name), &app.apispecs.findings, &mut app.apispecs.jump) {
            let now = ui.input(|i| i.time);
            app.apispecs.changed_at = Some(now);
            app.apispecs.lint_due = Some(now + 0.4);
            app.apispecs.preview = None;
            app.apispecs.drift = None;
        }
    });
}

fn files(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    ui.take_available_space();
    let mut go = false;
    ui.horizontal(|ui| {
        let w = ui.available_width() - 34.0;
        let r = widgets::input(ui, &mut app.apispecs.new_name, "new.yaml", w - 18.0);
        go = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        go |= widgets::icon_button(ui, Icon::Plus, "New specification").clicked();
    });
    if go { let n = app.apispecs.new_name.clone(); add(app, if n.is_empty() { "openapi.yaml" } else { &n }, TEMPLATE); }
    ui.add_space(6.0);
    egui::ScrollArea::vertical().id_salt("specs").auto_shrink(false).show(ui, |ui| {
        for name in app.apispecs.files.clone() {
            let on = app.apispecs.current.as_ref() == Some(&name);
            let (rect, r) = widgets::row(ui, theme::ROW, on);
            widgets::paint_text(ui.painter(), egui::pos2(rect.left() + 8.0, rect.center().y), rect.width() - 16.0, &name, theme::ui_font(12.5), p.text);
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, &name));
            if r.clicked() && !on { open(app, &name); }
            r.context_menu(|ui| {
                if ui.button("Delete").clicked() {
                    let n = name.clone();
                    app.confirm = Some(Confirm::new("Delete specification?", format!("“{n}” is deleted from the workspace folder."), "Delete", move |app| {
                        if app.apispecs.current.as_ref() == Some(&n) { app.apispecs.changed_at = None; app.apispecs.current = None; app.apispecs.text.clear(); app.apispecs.findings.clear(); }
                        if let Err(e) = std::fs::remove_file(dir(app).join(&n)) { app.toasts.error(format!("Not deleted: {e}")); }
                        list(app);
                    }).danger());
                    ui.close();
                }
            });
        }
    });
}

pub fn save_ruleset(app: &mut AppState) {
    if let Err(e) = write_atomic(&dir(app).join(RULESET), app.apispecs.ruleset.as_bytes()) { return app.toasts.error(format!("Ruleset not saved: {e}")); }
    lint_now(app);
    app.toasts.success("Ruleset saved");
}

const DEMO: &str = "openapi: 3.0.3\ninfo:\n  title: Orders API\n  version: 2.1.0\nservers:\n  - url: https://api.example.com/v1\npaths:\n  /orders:\n    get:\n      summary: List orders\n      operationId: listOrders\n      parameters:\n        - name: limit\n          in: query\n          schema: { type: integer, maximum: 100 }\n      responses:\n        '200':\n          description: A page of orders\n    post:\n      summary: Create order\n      requestBody:\n        content:\n          application/json:\n            schema:\n              $ref: '#/components/schemas/Order'\n      responses:\n        '201':\n          description: Created\n  /orders/{orderId}:\n    get:\n      operationId: getOrder\n      parameters:\n        - name: orderId\n          in: path\n          required: true\n          schema: { type: string }\n      responses:\n        '200':\n          description: One order\ncomponents:\n  schemas:\n    Order:\n      type: object\n      required: [customer]\n      properties:\n        customer: { type: string }\n        total: { type: integer }\n";

/// A collection linked to the document, with a newer document waiting for review.
pub fn demo_sync(app: &mut AppState) {
    demo(app);
    let imported = match packet_convert::import::openapi_with("orders.yaml", DEMO, &Default::default()) { Ok(i) => i, Err(e) => return app.toasts.error(format!("{e:#}")) };
    let Some(mut c) = imported.collections.into_iter().next() else { return };
    c.id = "c-spec".into();
    c.name = "Orders (from spec)".into();
    app.upsert_collection(c);
    app.apispecs.sync.follow(&app.store.root);
    sync::link(app, "c-spec", "specs/orders.yaml", Some(DEMO));
    let newer = DEMO.replace("summary: List orders", "summary: List all orders").replace("maximum: 100 }", "maximum: 100 }\n        - name: status\n          in: query\n          schema: { type: string }").replace("/orders/{orderId}:", "/invoices:");
    app.apispecs.sync.found.insert("c-spec".into());
    app.apispecs.page = Page::Sync;
    sync::open_review(app, "c-spec", newer);
}

pub fn demo(app: &mut AppState) {
    add(app, "orders.yaml", DEMO);
    add(app, "identity.yaml", TEMPLATE);
    open(app, "orders.yaml");
    lint_now(app);
}
