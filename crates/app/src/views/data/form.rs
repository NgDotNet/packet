//! Add / edit dialog for a data source.
use super::{AppState, save_sources};
use crate::{theme::{self, pal}, widgets::{self, Kind as Button}};
use packet_data::{Kind, Source};
use eframe::egui::{self, RichText};

#[derive(Default)]
pub struct Form { pub source: Source, editing: bool }
impl Form {
    pub fn edit(s: &Source) -> Self { Self { source: s.clone(), editing: true } }
}

pub fn kind_name(k: Kind) -> &'static str {
    match k { Kind::Csv => "CSV", Kind::Json => "JSON", Kind::Xlsx => "Excel", Kind::Sqlite => "SQLite", Kind::Postgres => "Postgres", Kind::Mysql => "MySQL" }
}

fn password_of(url: &str) -> Option<String> {
    if let Ok(u) = url::Url::parse(url) {
        if let Some(p) = u.password() { return Some(p.replace("%7B", "{").replace("%7D", "}")); }
        if let Some((_, v)) = u.query_pairs().find(|(k, _)| k.eq_ignore_ascii_case("password")) { return Some(v.into_owned()); }
    }
    // libpq key=value form
    url.split_whitespace().find_map(|w| w.strip_prefix("password=")).map(str::to_owned)
}

/// A literal password in the connection string (vault references are fine).
pub fn inline_password(url: &str) -> bool {
    password_of(url).is_some_and(|p| !p.is_empty() && !p.contains("{{"))
}

/// Connection string with any literal password hidden.
pub fn display_url(url: &str) -> String {
    match password_of(url) { Some(p) if !p.is_empty() && !p.contains("{{") => url.replace(&p, "***"), _ => url.to_owned() }
}

pub fn show(ctx: &egui::Context, app: &mut AppState) {
    let Some(mut form) = app.data.form.take() else { return };
    let p = pal(ctx);
    let (mut save, mut close) = (false, false);
    let modal = egui::Modal::new(egui::Id::unique("data-source")).frame(crate::views::dialogs::frame(ctx)).show(ctx, |ui| {
        ui.set_width(520.0);
        ui.label(theme::semibold(if form.editing { "Edit data source" } else { "Add data source" }).size(16.0));
        ui.add_space(8.0);
        let s = &mut form.source;
        widgets::form_row(ui, "Type", |ui| widgets::segmented(ui, &mut s.kind, &[(Kind::Csv, "CSV"), (Kind::Json, "JSON"), (Kind::Xlsx, "Excel"), (Kind::Sqlite, "SQLite"), (Kind::Postgres, "Postgres"), (Kind::Mysql, "MySQL")]));
        widgets::form_row(ui, "Name", |ui| widgets::input(ui, &mut s.name, "orders", f32::INFINITY));
        let database = matches!(s.kind, Kind::Postgres | Kind::Mysql);
        if database {
            let hint = if s.kind == Kind::Postgres { "postgres://user:{{vault:db}}@host:5432/db" } else { "mysql://user:{{vault:db}}@host:3306/db" };
            widgets::form_row(ui, "Connection URL", |ui| widgets::input(ui, &mut s.url, hint, f32::INFINITY));
            if inline_password(&s.url) {
                ui.add(egui::Label::new(RichText::new("This password will be written to datasets.json in plain text. Add it to the vault and use {{vault:name}} instead.").color(p.warn).size(12.0)).wrap());
            }
        } else {
            widgets::form_row(ui, "File", |ui| {
                let w = ui.available_width() - 90.0;
                widgets::input(ui, &mut s.url, "/path/to/file", w);
                if widgets::secondary(ui, "Choose…").clicked() {
                    app.bg.pick_file(|app, path| if let Some(f) = &mut app.data.form {
                        if f.source.name.is_empty() { f.source.name = path.file_stem().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default(); }
                        f.source.url = path.display().to_string();
                    });
                }
            });
        }
        match s.kind {
            Kind::Csv => { widgets::form_row(ui, "Delimiter", |ui| widgets::input(ui, &mut s.delimiter, "auto", 80.0)); widgets::form_row(ui, "Table name", |ui| widgets::input(ui, &mut s.table, "from name", f32::INFINITY)); }
            Kind::Json => { widgets::form_row(ui, "JSON path", |ui| widgets::input(ui, &mut s.json_path, "$.data", f32::INFINITY)); widgets::form_row(ui, "Table name", |ui| widgets::input(ui, &mut s.table, "from name", f32::INFINITY)); }
            Kind::Xlsx => { widgets::form_row(ui, "Sheet", |ui| widgets::input(ui, &mut s.sheet, "first sheet", f32::INFINITY)); widgets::form_row(ui, "Table name", |ui| widgets::input(ui, &mut s.table, "from name", f32::INFINITY)); }
            _ => {}
        }
        ui.add_space(12.0);
        widgets::right_row(ui, |ui| {
            let ready = !s.name.trim().is_empty() && !s.url.trim().is_empty();
            ui.add_enabled_ui(ready, |ui| save = widgets::button(ui, Button::Primary, None, "Save source").clicked());
            close = widgets::ghost(ui, "Cancel").clicked();
        });
    });
    if save {
        let mut s = form.source;
        if s.id.is_empty() { s.id = packet_core::new_id(); }
        app.data.selected = Some(s.id.clone());
        app.data.result = None;
        app.data.error = None;
        app.data.schema = None;
        match app.data.sources.iter_mut().find(|x| x.id == s.id) { Some(x) => *x = s, None => app.data.sources.push(s) }
        save_sources(app);
    } else if !close && !modal.should_close() {
        app.data.form = Some(form);
    }
}
