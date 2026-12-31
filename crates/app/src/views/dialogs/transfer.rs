//! Import, export and code snippets.
use crate::{state::{AppState, Section}, theme::pal, widgets::{self, Icon, code::Code, highlight::Lang}};
use packet_convert::{codegen, docs, export, import::{self, Imported}};
use packet_core::*;
use eframe::egui::{self, RichText, Ui};

pub fn import_path(app: &mut AppState, path: std::path::PathBuf) {
    app.bg.blocking(move || {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let meta = std::fs::metadata(&path).map_err(|e| format!("{name}: {e}"))?;
        if meta.len() > 64 << 20 { return Err(format!("{name}: files above 64 MB are not imported")); }
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{name}: {e}"))?;
        import::import(&name, &text).map_err(|e| format!("{name}: {e:#}"))
    }, finish);
}

fn finish(app: &mut AppState, result: Result<Imported, String>) {
    match result {
        Ok(i) => apply(app, i),
        Err(e) => { app.log(ConsoleEntry::new(Level::Error, format!("Import failed: {e}"))); app.toasts.error(format!("Import failed: {e}")); }
    }
}

pub fn apply(app: &mut AppState, mut i: Imported) {
    let mut parts = vec![];
    if !i.collections.is_empty() { parts.push(format!("{} collection(s)", i.collections.len())); }
    if !i.environments.is_empty() { parts.push(format!("{} environment(s)", i.environments.len())); }
    if !i.globals.is_empty() { parts.push(format!("{} global(s)", i.globals.len())); }
    for mut c in i.collections.drain(..) {
        // Importing the same file twice must not overwrite local edits.
        if app.collection(&c.id).is_some() || c.id.is_empty() { c.id = new_id(); }
        app.upsert_collection(c);
        app.section = Section::Collections;
    }
    for mut e in i.environments.drain(..) {
        if e.id.is_empty() || app.ws.environments.iter().any(|x| x.id == e.id) { e.id = new_id(); }
        let id = e.id.clone();
        app.ws.environments.push(e);
        app.save_environment(&id);
    }
    if !i.globals.is_empty() {
        for g in i.globals {
            match app.ws.globals.iter_mut().find(|x| x.key == g.key) { Some(x) => *x = g, None => app.ws.globals.push(g) }
        }
        app.save_misc();
    }
    for w in &i.warnings { app.log(ConsoleEntry::new(Level::Warn, format!("Import: {w}"))); }
    let warn = if i.warnings.is_empty() { String::new() } else { format!(" with {} warning(s), see the console", i.warnings.len()) };
    app.toasts.success(format!("Imported {} from {}{warn}", if parts.is_empty() { "nothing".into() } else { parts.join(", ") }, i.format));
}

pub fn import(ui: &mut Ui, app: &mut AppState, text: &mut String, file: &mut String, close: &mut bool) {
    let p = pal(ui.ctx());
    widgets::hint(ui, "Paste a cURL command or raw text, choose files, or drop them anywhere on the window. Collections, environments, OpenAPI, HAR, WSDL, RAML, .proto, .http and GraphQL schemas are recognised.");
    ui.add_space(8.0);
    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
        ui.add(egui::TextEdit::multiline(text).code_editor().desired_rows(12).desired_width(f32::INFINITY).hint_text(RichText::new("curl https://api.example.com/users -H 'Accept: application/json'").color(p.faint).monospace()));
    });
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Folder), "Choose files…").clicked() {
            app.bg.pick_files(|app, files| { for f in files { import_path(app, f.into()); } });
            *close = true;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add_enabled_ui(!text.trim().is_empty(), |ui| widgets::primary(ui, "Import")).inner.clicked() {
                *close = true;
                let t = text.trim().to_string();
                if t.starts_with("curl ") {
                    match import::curl(&t) {
                        Ok(r) => { app.new_request(r); }
                        Err(e) => app.toasts.error(format!("Could not read the cURL command: {e:#}")),
                    }
                } else {
                    let name = file.clone();
                    app.bg.blocking(move || import::import(&name, &t).map_err(|e| format!("{e:#}")), finish);
                }
            }
        });
    });
}

const FORMATS: [(&str, &str, Lang); 4] = [("Collection v2.1", "collection.json", Lang::Json), ("OpenAPI", "openapi.json", Lang::Json), ("Markdown docs", "docs.md", Lang::Markdown), ("HTML docs", "docs.html", Lang::Html)];

fn render(c: &Collection, format: usize) -> String {
    match format { 0 => export::collection_v21(c), 1 => export::openapi(c), 2 => docs::markdown(c), _ => docs::html(c) }
}

pub fn export(ui: &mut Ui, app: &mut AppState, collection: &mut Option<Id>, format: &mut usize) {
    let name = collection.as_deref().and_then(|c| app.collection(c)).map(|c| c.name.clone());
    ui.horizontal(|ui| {
        widgets::combo("export-collection").width(260.0).selected_text(name.clone().unwrap_or_else(|| "Choose a collection".into())).show_ui(ui, |ui| {
            for c in &app.ws.collections { ui.selectable_value(collection, Some(c.id.clone()), &c.name); }
        });
        let items: Vec<(usize, &str)> = FORMATS.iter().enumerate().map(|(i, f)| (i, f.0)).collect();
        widgets::segmented(ui, format, &items);
    });
    let Some(c) = collection.as_deref().and_then(|c| app.collection(c)) else { widgets::empty_state(ui, Icon::Export, "Nothing to export", "Choose a collection."); return };
    // Rendering is cached: documentation for a large collection is not cheap.
    let key = egui::Id::unique(("export", c.id.clone(), *format));
    let cached: Option<std::sync::Arc<String>> = ui.data(|d| d.get_temp(key));
    let out = cached.unwrap_or_else(|| {
        let out = std::sync::Arc::new(render(c, *format));
        ui.data_mut(|d| d.insert_temp(key, out.clone()));
        out
    });
    let (_, ext, lang) = FORMATS[*format];
    ui.add_space(6.0);
    let mut preview: String = out.chars().take(20_000).collect();
    Code::new(egui::Id::unique("export-preview"), lang).height(320.0).show(ui, &mut preview);
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if widgets::button(ui, widgets::Kind::Primary, Some(Icon::Save), "Save to file…").clicked() { app.bg.save_as(&format!("{}.{ext}", name.unwrap_or_default().replace(['/', '\\'], "-")), out.as_bytes().to_vec()); }
        if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Copy), "Copy").clicked() { ui.ctx().copy_text(out.to_string()); app.toasts.success("Copied"); }
    });
}

pub fn code(ui: &mut Ui, app: &mut AppState, target: &mut usize, request: &Request) {
    let p = pal(ui.ctx());
    if codegen::TARGETS.is_empty() { ui.label(RichText::new("No code generators are available.").color(p.warn)); return; }
    let remembered = egui::Id::unique("code-target");
    if *target == usize::MAX {
        *target = ui.data(|d| d.get_temp(remembered)).or_else(|| codegen::TARGETS.iter().position(|t| t.id.contains("curl"))).unwrap_or(0);
    }
    *target = (*target).min(codegen::TARGETS.len() - 1);
    let t = codegen::TARGETS[*target];
    widgets::combo("target").width(280.0).selected_text(t.label).show_ui(ui, |ui| {
        for (i, t) in codegen::TARGETS.iter().enumerate() { if ui.selectable_label(i == *target, t.label).clicked() { *target = i; ui.data_mut(|d| d.insert_temp(remembered, i)); } }
    });
    ui.add_space(6.0);
    let lang = match t.syntax { "json" => Lang::Json, "javascript" | "js" => Lang::JavaScript, "html" => Lang::Html, "xml" => Lang::Xml, _ => Lang::Text };
    match codegen::generate(codegen::TARGETS[*target].id, request) {
        Ok(mut text) => {
            let original = text.clone();
            Code::new(egui::Id::unique("snippet"), lang).wrap(false).height(360.0).show(ui, &mut text);
            ui.add_space(8.0);
            if widgets::button(ui, widgets::Kind::Primary, Some(Icon::Copy), "Copy snippet").clicked() { ui.ctx().copy_text(original); app.toasts.success("Snippet copied"); }
        }
        Err(e) => { ui.label(RichText::new(format!("{e:#}")).color(p.error)); }
    }
}
