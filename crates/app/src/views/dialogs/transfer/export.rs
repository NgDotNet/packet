//! Export a collection in other formats, showing what is lost or sensitive before anything is written.
use crate::{state::AppState, theme::{self, pal}, widgets::{self, Icon, Kind, code::Code, confirm::Confirm, highlight::Lang}};
use packet_convert::{docs, export};
use packet_core::{store::write_atomic, *};
use eframe::egui::{self, RichText, Ui};
use std::{collections::HashSet, path::{Component, Path, PathBuf}, sync::Arc};

/// Indexes are used by other views (`Dialog::export(id, 2)` opens the documentation).
pub const POSTMAN: usize = 0;
pub const OPENAPI: usize = 1;
pub const MARKDOWN: usize = 2;
pub const HTML: usize = 3;
pub const BRUNO_JSON: usize = 4;
pub const BRUNO_FOLDER: usize = 5;
pub const BRUNO_ZIP: usize = 6;
pub const OPENCOLLECTION: usize = 7;

const FORMATS: [(usize, &str); 8] = [(POSTMAN, "Postman v2.1"), (BRUNO_JSON, "Bruno JSON"), (BRUNO_FOLDER, "Bruno folder"), (BRUNO_ZIP, "Bruno ZIP"), (OPENCOLLECTION, "OpenCollection"), (OPENAPI, "OpenAPI"), (MARKDOWN, "Markdown"), (HTML, "HTML")];

#[derive(Default)]
pub struct State {
    /// Environments to export with the collection.
    pub envs: HashSet<Id>,
    cache: Option<(String, Arc<Output>)>,
    seen_frame: u64,
}

pub struct Output {
    /// The files to write, as paths relative to the chosen place.
    pub files: Vec<(String, Vec<u8>)>,
    pub warnings: Vec<String>,
}

fn safe(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '-' } else { c }).collect();
    let s = s.trim().trim_start_matches('.').to_owned();
    if s.is_empty() { "collection".into() } else { s }
}

/// The environments a format can carry: Bruno formats always take the collection's own.
fn choices<'a>(app: &'a AppState, c: &'a Collection, format: usize) -> Vec<&'a Environment> {
    match format {
        POSTMAN => c.environments.iter().chain(&app.ws.environments).collect(),
        BRUNO_JSON | BRUNO_FOLDER | BRUNO_ZIP | OPENCOLLECTION => app.ws.environments.iter().collect(),
        _ => vec![],
    }
}

pub fn render(c: &Collection, environments: &[Environment], format: usize) -> anyhow::Result<Output> {
    let name = safe(&c.name);
    let one = |ext: &str, text: String, warnings| Output { files: vec![(format!("{name}.{ext}"), text.into_bytes())], warnings };
    let mut out = match format {
        POSTMAN => {
            let (text, warnings) = export::collection_v21_with_warnings(c);
            let mut out = one("postman_collection.json", text, warnings);
            let mut taken = HashSet::new();
            for e in environments {
                let mut file = format!("{}.postman_environment.json", safe(&e.name));
                if !taken.insert(file.clone()) { file = format!("{}-{}.postman_environment.json", safe(&e.name), taken.len()); }
                out.files.push((file, export::environment(e).into_bytes()));
            }
            out
        }
        OPENAPI => one("openapi.json", export::openapi(c), vec!["OpenAPI describes the API, not the workspace: scripts, tests, variables and environments are left out".into()]),
        MARKDOWN => one("md", docs::markdown(c), vec![]),
        HTML => one("html", docs::html(c), vec![]),
        BRUNO_JSON => { let (text, w) = export::bruno_json(c, environments); one("json", text, w) }
        OPENCOLLECTION => { let (text, w) = export::opencollection(c, environments); one("yml", text, w) }
        BRUNO_ZIP => { let (bytes, warnings) = export::bruno_zip(c, environments)?; Output { files: vec![(format!("{name}.zip"), bytes)], warnings } }
        _ => {
            let (files, warnings) = export::bruno_folder(c, environments);
            Output { files: files.into_iter().map(|(p, b)| (format!("{name}/{p}"), b)).collect(), warnings }
        }
    };
    let shared = environments.iter().chain(if matches!(format, OPENAPI | MARKDOWN | HTML) { &[][..] } else { &c.environments }).flat_map(|e| &e.variables).chain(if matches!(format, OPENAPI | MARKDOWN | HTML) { &[][..] } else { &c.variables });
    if shared.into_iter().any(|v| v.secret && !v.initial.is_empty()) && format == POSTMAN {
        out.warnings.push("Secret variables that have a shared value are written to the file in plain text".into());
    }
    out.warnings.dedup();
    Ok(out)
}

/// The targets of `files` under `dir` that already exist.
pub fn existing(dir: &Path, files: &[(String, Vec<u8>)]) -> Vec<String> {
    files.iter().filter(|(p, _)| dir.join(p).symlink_metadata().is_ok()).map(|(p, _)| p.clone()).collect()
}

pub fn write_into(dir: &Path, files: &[(String, Vec<u8>)]) -> anyhow::Result<usize> {
    for (rel, _) in files {
        anyhow::ensure!(Path::new(rel).components().all(|c| matches!(c, Component::Normal(_))), "unsafe file name {rel}");
        // Writing through a link would change a file somewhere else.
        let mut at = dir.to_owned();
        for part in Path::new(rel).components() {
            at.push(part);
            anyhow::ensure!(!at.is_symlink(), "{} is a link; choose another folder", at.display());
        }
    }
    for (rel, bytes) in files {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() { std::fs::create_dir_all(parent)?; }
        write_atomic(&path, bytes)?;
    }
    Ok(files.len())
}

/// Writes into a folder, asking first when files would be replaced.
pub fn save_into(app: &mut AppState, dir: PathBuf, out: Arc<Output>) {
    let write = |app: &mut AppState, dir: PathBuf, out: Arc<Output>| {
        app.bg.blocking(move || write_into(&dir, &out.files).map(|n| (n, dir.display().to_string())).map_err(|e| format!("{e:#}")), |app, r| match r {
            Ok((n, dir)) => app.toasts.success(format!("Wrote {n} file(s) to {dir}")),
            Err(e) => app.toasts.error(format!("Could not export: {e}")),
        });
    };
    let there = existing(&dir, &out.files);
    if there.is_empty() { return write(app, dir, out); }
    let mut list = there.iter().take(6).cloned().collect::<Vec<_>>().join("\n");
    if there.len() > 6 { list.push_str(&format!("\nand {} more", there.len() - 6)); }
    app.confirm = Some(Confirm::new(format!("Replace {} existing file(s)?", there.len()), format!("These already exist in {}:\n{list}", dir.display()), "Replace", move |app| write(app, dir, out)).danger());
}

pub fn export(ui: &mut Ui, app: &mut AppState, collection: &mut Option<Id>, format: &mut usize) {
    let p = pal(ui.ctx());
    // A reopened dialog must not show what was rendered before later edits.
    let frame = ui.ctx().cumulative_pass_nr();
    if frame > app.git.transfer.export.seen_frame + 2 { app.git.transfer.export = State::default(); }
    app.git.transfer.export.seen_frame = frame;
    let name = collection.as_deref().and_then(|c| app.collection(c)).map(|c| c.name.clone());
    widgets::combo("export-collection").width(300.0).selected_text(name.unwrap_or_else(|| "Choose a collection".into())).show_ui(ui, |ui| {
        for c in &app.ws.collections { ui.selectable_value(collection, Some(c.id.clone()), &c.name); }
    });
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        for (i, label) in FORMATS { if ui.selectable_label(*format == i, label).clicked() { *format = i; } }
    });
    let Some(c) = collection.as_deref().and_then(|c| app.collection(c)) else { widgets::empty_state(ui, Icon::Export, "Nothing to export", "Choose a collection."); return };
    let chosen: Vec<(Id, String, bool)> = choices(app, c, *format).into_iter().map(|e| (e.id.clone(), e.name.clone(), c.environments.iter().any(|x| x.id == e.id))).collect();
    let mut envs = app.git.transfer.export.envs.clone();
    if !chosen.is_empty() {
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Environments").color(p.dim));
            for (id, name, own) in &chosen {
                let mut on = envs.contains(id);
                let label = if *own { format!("{name} (of collection)") } else { name.clone() };
                if ui.checkbox(&mut on, label).changed() { if on { envs.insert(id.clone()); } else { envs.remove(id); } }
            }
        });
    }
    let picked: Vec<Environment> = choices(app, c, *format).into_iter().filter(|e| envs.contains(&e.id)).cloned().collect();
    let key = format!("{}:{format}:{}", c.id, picked.iter().map(|e| e.id.as_str()).collect::<Vec<_>>().join(","));
    let cached = app.git.transfer.export.cache.as_ref().filter(|x| x.0 == key).map(|x| x.1.clone());
    let out = match cached { Some(o) => Ok(o), None => render(c, &picked, *format).map(Arc::new) };
    app.git.transfer.export.envs = envs;
    let out = match out { Ok(o) => o, Err(e) => { ui.label(RichText::new(format!("{e:#}")).color(p.error)); return } };
    app.git.transfer.export.cache = Some((key, out.clone()));
    ui.add_space(6.0);
    super::import::warnings(ui, "export-warnings", "Check before saving", &out.warnings, 80.0);
    let folder = *format == BRUNO_FOLDER || out.files.len() > 1;
    let mut preview = if folder { out.files.iter().map(|f| f.0.as_str()).collect::<Vec<_>>().join("\n") }
        else if *format == BRUNO_ZIP { format!("{}\n{} KB ZIP archive of a Bruno collection folder", out.files[0].0, out.files[0].1.len().div_ceil(1024)) }
        else { String::from_utf8_lossy(&out.files[0].1).chars().take(20_000).collect() };
    let lang = match *format { MARKDOWN => Lang::Markdown, HTML => Lang::Html, OPENCOLLECTION => Lang::Yaml, BRUNO_FOLDER | BRUNO_ZIP => Lang::Text, _ if folder => Lang::Text, _ => Lang::Json };
    let height = (ui.ctx().content_rect().bottom() - ui.cursor().top() - 120.0).clamp(90.0, 300.0);
    Code::new(egui::Id::unique("export-preview"), lang).height(height).show(ui, &mut preview);
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let label = if folder { "Save into folder…" } else { "Save to file…" };
        if widgets::button(ui, Kind::Primary, Some(Icon::Save), label).clicked() {
            if folder {
                let out = out.clone();
                app.bg.pick_folder(move |app, dir| save_into(app, dir, out));
            } else {
                app.bg.save_as(&out.files[0].0, out.files[0].1.clone());
            }
        }
        if !folder && *format != BRUNO_ZIP && widgets::button(ui, Kind::Secondary, Some(Icon::Copy), "Copy").clicked() {
            ui.ctx().copy_text(String::from_utf8_lossy(&out.files[0].1).into_owned());
            app.toasts.success("Copied");
        }
        ui.label(RichText::new(if folder { format!("{} file(s)", out.files.len()) } else { out.files[0].0.clone() }).size(11.5).color(theme::mix(p.dim, p.faint, 0.5)));
    });
}
