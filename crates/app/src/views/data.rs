//! Data page: file and database sources, SQL, charts, and the `pm.require` package library.
pub mod form;
mod packages;
mod results;
#[cfg(test)]
mod tests;

use crate::{state::AppState, theme::{self, pal}, widgets::{self, Icon, Kind, code, confirm::Confirm, highlight::Lang}};
use packet_core::{store::write_atomic, vars::Scopes};
use packet_data::{Query, Source, Table, TableInfo};
use eframe::egui::{self, Frame, Margin, RichText, Ui, vec2};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Area { #[default] Sources, Packages }
#[derive(Clone, Copy, PartialEq, Default)]
pub enum ResultView { #[default] Table, Chart, Schema }

pub struct State {
    pub area: Area,
    pub sources: Vec<Source>,
    pub selected: Option<String>,
    /// Last SQL per source id.
    pub sql: BTreeMap<String, String>,
    pub row_limit: usize,
    pub allow_mutations: bool,
    pub join_files: bool,
    pub view: ResultView,
    pub result: Option<Arc<Table>>,
    pub error: Option<String>,
    pub running: Option<tokio::task::AbortHandle>,
    generation: u64,
    pub schema: Option<(String, Result<Vec<TableInfo>, String>)>,
    schema_pending: Option<String>,
    pub form: Option<form::Form>,
    pub chart: results::Chart,
    pub packages: packages::State,
}
impl Default for State {
    fn default() -> Self {
        Self { area: Area::Sources, sources: vec![], selected: None, sql: Default::default(), row_limit: 1000, allow_mutations: false, join_files: false, view: ResultView::Table, result: None, error: None, running: None, generation: 0, schema: None, schema_pending: None, form: None, chart: Default::default(), packages: Default::default() }
    }
}
impl Drop for State {
    fn drop(&mut self) { if let Some(t) = self.running.take() { t.abort(); } }
}

/// Reads `datasets.json` and `packages/*.js` of the open workspace into the engine.
pub fn load_into(app: &mut AppState) {
    let root = app.store.root.clone();
    if let Ok(bytes) = std::fs::read(root.join("datasets.json")) {
        match serde_json::from_slice::<Vec<Source>>(&bytes) {
            Ok(v) => app.data.sources = v,
            Err(e) => app.toasts.error(format!("datasets.json could not be read: {e}")),
        }
    }
    app.data.sql = std::fs::read(root.join("data_ui.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    app.data.selected = app.data.sources.first().map(|s| s.id.clone());
    app.engine.datasets = Arc::new(app.data.sources.clone());
    packages::load(app);
}

pub fn save_sources(app: &mut AppState) {
    app.engine.datasets = Arc::new(app.data.sources.clone());
    let r = serde_json::to_vec_pretty(&app.data.sources).map_err(anyhow::Error::from).and_then(|b| write_atomic(&app.store.root.join("datasets.json"), &b));
    match r {
        Ok(()) => app.monitors_saved_here(),
        Err(e) => app.toasts.error(format!("Data sources not saved: {e}")),
    }
}

fn save_sql(app: &mut AppState) {
    if let Ok(b) = serde_json::to_vec(&app.data.sql) { let _ = write_atomic(&app.store.root.join("data_ui.json"), &b); }
}

pub fn default_sql(s: &Source) -> String {
    let table = table_name(s);
    if table.is_empty() { "SELECT 1".into() } else { format!("SELECT * FROM {table} LIMIT 100") }
}

/// The name a file source is queried by (database sources bring their own tables).
fn table_name(s: &Source) -> String {
    if matches!(s.kind, packet_data::Kind::Postgres | packet_data::Kind::Mysql | packet_data::Kind::Sqlite) { return s.table.clone(); }
    if !s.table.is_empty() { return s.table.clone(); }
    let stem = std::path::Path::new(&s.url).file_stem().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
    let base = if s.name.is_empty() { stem } else { s.name.clone() };
    base.chars().map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect()
}

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    ui.horizontal(|ui| {
        widgets::title(ui, "Data");
        ui.add_space(12.0);
        widgets::segmented(ui, &mut app.data.area, &[(Area::Sources, "Sources"), (Area::Packages, "Script packages")]);
    });
    ui.add_space(8.0);
    match app.data.area {
        Area::Sources => sources(ui, app),
        Area::Packages => packages::ui(ui, app),
    }
    form::show(ui.ctx(), app);
}

fn sources(ui: &mut Ui, app: &mut AppState) {
    if app.data.sources.is_empty() {
        widgets::empty_state(ui, Icon::Columns, "Query files and databases", "Add a CSV, JSON, Excel, SQLite, Postgres or MySQL source, then explore it with SQL. Scripts can query the same sources with pm.datasets.");
        ui.add_space(14.0);
        ui.vertical_centered(|ui| { if widgets::button(ui, Kind::Primary, Some(Icon::Plus), "Add source").clicked() { app.data.form = Some(Default::default()); } });
        return;
    }
    let p = pal(ui.ctx());
    let narrow = ui.available_width() < 900.0;
    egui::Panel::left("data-sources").resizable(true).default_size(if narrow { 190.0 } else { 250.0 }).size_range(160.0..=400.0).frame(Frame::new().inner_margin(Margin { left: 0, right: 10, top: 0, bottom: 0 })).show(ui, |ui| {
        ui.take_available_space();
        if widgets::button(ui, Kind::Secondary, Some(Icon::Plus), "Add source").clicked() { app.data.form = Some(Default::default()); }
        ui.add_space(6.0);
        egui::ScrollArea::vertical().id_salt("sources").auto_shrink(false).show(ui, |ui| {
            for s in app.data.sources.clone() {
                let on = app.data.selected.as_deref() == Some(&s.id);
                let (rect, r) = widgets::row(ui, 42.0, on);
                widgets::paint_text(ui.painter(), egui::pos2(rect.left() + 8.0, rect.top() + 13.0), rect.width() - 16.0, &s.name, theme::ui_font(13.0), p.text);
                widgets::paint_text(ui.painter(), egui::pos2(rect.left() + 8.0, rect.top() + 29.0), rect.width() - 16.0, &format!("{} · {}", form::kind_name(s.kind), form::display_url(&s.url)), theme::ui_font(11.0), p.dim);
                r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, &s.name));
                if r.clicked() { select(app, &s.id); }
                r.context_menu(|ui| {
                    if ui.button("Edit").clicked() { app.data.form = Some(form::Form::edit(&s)); ui.close(); }
                    if ui.button("Remove").clicked() { remove(app, &s); ui.close(); }
                });
            }
        });
    });
    egui::CentralPanel::default().frame(Frame::new().inner_margin(Margin { left: 12, right: 0, top: 0, bottom: 0 })).show(ui, |ui| detail(ui, app));
}

fn select(app: &mut AppState, id: &str) {
    if app.data.selected.as_deref() == Some(id) { return; }
    cancel(app);
    app.data.selected = Some(id.into());
    app.data.result = None;
    app.data.error = None;
}

fn remove(app: &mut AppState, s: &Source) {
    let id = s.id.clone();
    app.confirm = Some(Confirm::new("Remove data source?", format!("“{}” is removed from this workspace. The file or database itself is not touched.", s.name), "Remove", move |app| {
        app.data.sources.retain(|s| s.id != id);
        app.data.sql.remove(&id);
        if app.data.selected.as_ref() == Some(&id) { app.data.selected = app.data.sources.first().map(|s| s.id.clone()); app.data.result = None; app.data.error = None; }
        save_sources(app);
        save_sql(app);
    }).danger());
}

fn detail(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    let Some(source) = app.data.selected.as_ref().and_then(|id| app.data.sources.iter().find(|s| &s.id == id)).cloned() else {
        return widgets::empty_state(ui, Icon::Columns, "No source selected", "Pick a source on the left.");
    };
    ui.horizontal(|ui| {
        ui.label(theme::semibold(&source.name).size(15.0));
        widgets::chip(ui, form::kind_name(source.kind), p.info);
        if form::inline_password(&source.url) { widgets::chip(ui, "password stored in plain text", p.warn).on_hover_text("Move it to the vault and write {{vault:name}} in the URL."); }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Trash, "Remove source").clicked() { remove(app, &source); }
            if widgets::ghost(ui, "Edit").clicked() { app.data.form = Some(form::Form::edit(&source)); }
        });
    });
    let mut sql = app.data.sql.get(&source.id).cloned().unwrap_or_else(|| default_sql(&source));
    let height = (ui.available_height() * 0.28).clamp(90.0, 220.0);
    let run_key = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
    ui.allocate_ui(vec2(ui.available_width(), height), |ui| {
        if code::Code::new(egui::Id::unique(("data-sql", &source.id)), Lang::Text).hint("SELECT …").height(height).show(ui, &mut sql) {
            app.data.sql.insert(source.id.clone(), sql.clone());
        }
    });
    let is_file = !matches!(source.kind, packet_data::Kind::Postgres | packet_data::Kind::Mysql);
    ui.horizontal_wrapped(|ui| {
        if app.data.running.is_some() {
            if widgets::button(ui, Kind::Danger, Some(Icon::Stop), "Stop").clicked() { cancel(app); }
            ui.spinner();
        } else if widgets::button(ui, Kind::Primary, Some(Icon::Send), "Run query").clicked() || run_key {
            run(app, &source, sql.clone());
        }
        ui.label(RichText::new("Row limit").color(p.dim));
        ui.add(egui::DragValue::new(&mut app.data.row_limit).range(1..=100_000).speed(10));
        if is_file && !matches!(source.kind, packet_data::Kind::Sqlite) {
            ui.checkbox(&mut app.data.join_files, "Join with other files").on_hover_text("Makes every CSV, JSON and Excel source available as a table in this query.");
        } else {
            ui.checkbox(&mut app.data.allow_mutations, "Allow changes").on_hover_text("Permit statements that modify data. File sources are in-memory copies and never change.");
        }
    });
    if let Some(e) = &app.data.error {
        ui.add(egui::Label::new(RichText::new(e).color(p.error)).wrap().selectable(true));
    }
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        widgets::segmented(ui, &mut app.data.view, &[(ResultView::Table, "Results"), (ResultView::Chart, "Chart"), (ResultView::Schema, "Schema")]);
        if let Some(t) = app.data.result.clone() {
            ui.label(RichText::new(format!("{} rows · {:.0} ms{}", t.rows.len(), t.elapsed_ms, if t.truncated { " · truncated" } else { "" })).size(12.0).color(if t.truncated { p.warn } else { p.dim }));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for (label, format) in [("Export JSON", "json"), ("Export CSV", "csv")] {
                    if widgets::ghost(ui, label).clicked() {
                        match packet_data::export_with(&t, format, packet_data::ExportOptions { guard_formulas: true }) {
                            Ok(s) => app.bg.save_as(&format!("{}.{format}", table_name(&source)), s.into_bytes()),
                            Err(e) => app.toasts.error(format!("{e:#}")),
                        }
                    }
                }
            });
        }
    });
    ui.add_space(4.0);
    match (app.data.view, app.data.result.clone()) {
        (ResultView::Schema, _) => schema(ui, app, &source),
        (_, None) => widgets::empty_state(ui, Icon::Columns, "No results yet", &format!("Run the query, or press {}.", ui.ctx().format_shortcut(&egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Enter)))),
        (ResultView::Table, Some(t)) => results::table(ui, &t),
        (ResultView::Chart, Some(t)) => results::chart(ui, &mut app.data.chart, &t),
    }
}

pub fn run(app: &mut AppState, source: &Source, sql: String) {
    cancel(app);
    app.data.sql.insert(source.id.clone(), sql.clone());
    save_sql(app);
    app.data.error = None;
    app.data.generation += 1;
    let generation = app.data.generation;
    let q = Query { sql, row_limit: app.data.row_limit, allow_mutations: app.data.allow_mutations, ..Default::default() };
    let engine = app.engine.clone();
    let mut joined = vec![source.clone()];
    if app.data.join_files {
        use packet_data::Kind as K;
        let file = |s: &Source| matches!(s.kind, K::Csv | K::Json | K::Xlsx);
        if file(source) { joined.extend(app.data.sources.iter().filter(|s| s.id != source.id && file(s)).cloned()); }
    }
    let id = source.id.clone();
    let bg = app.bg.clone();
    let task = app.bg.handle.spawn(async move {
        let r = if joined.len() > 1 { packet_data::query(&joined, &q).await } else { engine.query_dataset(&id, &q).await };
        bg.apply(move |app| {
            if app.data.generation != generation { return; }
            app.data.running = None;
            match r {
                Ok(t) => { app.data.result = Some(Arc::new(t)); if app.data.view == ResultView::Schema { app.data.view = ResultView::Table; } }
                Err(e) => { app.data.result = None; app.data.error = Some(format!("{e:#}")); }
            }
        });
    });
    app.data.running = Some(task.abort_handle());
}

fn cancel(app: &mut AppState) {
    app.data.generation += 1;
    if let Some(t) = app.data.running.take() { t.abort(); }
}

/// Resolves `{{vault:…}}` the same way queries do; returns the values so errors can be masked.
fn resolve(app: &AppState, source: &Source) -> (Source, Vec<String>) {
    let mut s = source.clone();
    if !s.url.contains("{{vault:") { return (s, vec![]); }
    let host = url::Url::parse(&s.url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default();
    let vault = app.engine.vault.lock().as_ref().map(|v| v.for_host(&host)).unwrap_or_default();
    let secrets = vault.values().filter(|v| v.len() >= 4).cloned().collect();
    s.url = Scopes { vault, ..Default::default() }.resolve(&s.url);
    (s, secrets)
}

pub fn load_schema(app: &mut AppState, source: &Source) {
    let (s, secrets) = resolve(app, source);
    let id = source.id.clone();
    app.data.schema_pending = Some(id.clone());
    app.bg.spawn(async move {
        if s.url.contains("{{vault:") { return Err("Unlock the vault (and check the secret's allowed hosts) to connect.".to_string()); }
        packet_data::introspect(&s).await.map_err(|e| secrets.iter().fold(format!("{e:#}"), |m, v| m.replace(v.as_str(), "***")))
    }, move |app, r| { app.data.schema_pending = None; app.data.schema = Some((id, r)); });
}

fn schema(ui: &mut Ui, app: &mut AppState, source: &Source) {
    let p = pal(ui.ctx());
    if app.data.schema_pending.as_deref() == Some(&source.id) { ui.spinner(); return; }
    let Some((_, result)) = app.data.schema.clone().filter(|(id, _)| id == &source.id) else { return load_schema(app, source) };
    if widgets::button(ui, Kind::Secondary, Some(Icon::Refresh), "Reload schema").clicked() { load_schema(app, source); }
    match result {
        Err(e) => { ui.add(egui::Label::new(RichText::new(e).color(p.error)).wrap().selectable(true)); }
        Ok(tables) if tables.is_empty() => widgets::hint(ui, "The source has no tables."),
        Ok(tables) => {
            egui::ScrollArea::vertical().id_salt("schema").auto_shrink(false).show(ui, |ui| {
                for t in &tables {
                    egui::CollapsingHeader::new(theme::semibold(&t.name)).id_salt(&t.name).default_open(tables.len() <= 4).show(ui, |ui| {
                        if widgets::ghost(ui, "Query this table").clicked() {
                            let quoted = if source.kind == packet_data::Kind::Mysql { format!("`{}`", t.name.replace('`', "``")) } else { t.name.split('.').map(|x| format!("\"{}\"", x.replace('"', "\"\""))).collect::<Vec<_>>().join(".") };
                            app.data.sql.insert(source.id.clone(), format!("SELECT * FROM {quoted} LIMIT 100"));
                        }
                        egui::Grid::new(("cols", &t.name)).num_columns(2).striped(true).spacing(vec2(24.0, 4.0)).show(ui, |ui| {
                            for (name, ty) in &t.columns {
                                ui.label(RichText::new(name).monospace());
                                ui.label(RichText::new(ty).monospace().color(p.dim));
                                ui.end_row();
                            }
                        });
                    });
                }
            });
        }
    }
}

/// Sample data for `--demo data` / `--demo packages`.
pub fn demo(app: &mut AppState, packages_area: bool) {
    let dir = app.store.root.clone();
    let csv = dir.join("orders.csv");
    let mut text = String::from("month,region,orders,revenue\n");
    for (i, m) in ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug"].iter().enumerate() {
        text.push_str(&format!("{m},{},{},{}\n", ["EMEA", "APAC", "AMER"][i % 3], 120 + i * 37 % 90, 15_000 + i * 4211 % 9000));
    }
    let _ = std::fs::write(&csv, text);
    let src = |id: &str, name: &str, kind, url: String| Source { id: id.into(), name: name.into(), kind, url, ..Default::default() };
    app.data.sources = vec![
        src("s1", "orders", packet_data::Kind::Csv, csv.display().to_string()),
        src("s2", "Catalogue", packet_data::Kind::Sqlite, "~/data/catalogue.db".into()),
        src("s3", "Analytics replica", packet_data::Kind::Postgres, "postgres://report:{{vault:pg_password}}@db.internal:5432/analytics".into()),
    ];
    app.data.selected = Some("s1".into());
    app.data.sql.insert("s1".into(), "SELECT month, region, orders, revenue\nFROM orders\nORDER BY rowid".into());
    app.engine.datasets = Arc::new(app.data.sources.clone());
    let rows = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug"].iter().enumerate().map(|(i, m)| vec![serde_json::json!(m), serde_json::json!(["EMEA", "APAC", "AMER"][i % 3]), serde_json::json!(120 + i * 37 % 90), serde_json::json!(15_000 + i * 4211 % 9000)]).collect();
    app.data.result = Some(Arc::new(Table { columns: ["month", "region", "orders", "revenue"].map(String::from).to_vec(), rows, truncated: false, elapsed_ms: 3.0 }));
    app.data.chart.y = 3;
    if packages_area {
        app.data.area = Area::Packages;
        packages::demo(app);
    }
}
