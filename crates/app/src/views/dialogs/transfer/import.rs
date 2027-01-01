//! Import from files, folders, pasted text, a web address or a git repository, with a preview first.
use crate::{state::{AppState, Section}, theme::{self, pal}, views::{dialogs::Dialog, header}, widgets::{self, Icon, Kind}};
use packet_convert::import::{self, Imported};
use packet_core::{store::Store, *};
use packet_engine::git;
use eframe::egui::{self, RichText, Ui};
use parking_lot::Mutex;
use std::{path::{Path, PathBuf}, sync::Arc};
use tokio_util::sync::CancellationToken;

const FILE_LIMIT: u64 = 64 << 20;

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub enum Source { #[default] Files, Text, Web, Git }

/// What a folder or clone holds, for the user to choose from.
#[derive(Default, Clone, Debug)]
pub struct Scan {
    pub root: PathBuf,
    /// A Packet workspace; `Some(true)` still uses one JSON file per collection.
    pub workspace: Option<bool>,
    /// Folders holding a Bruno or OpenCollection collection, relative to `root`, and whether chosen.
    pub bruno: Vec<(PathBuf, bool)>,
    /// Files that can be imported, what they are, and whether chosen.
    pub files: Vec<(PathBuf, String, bool)>,
}

#[derive(Default)]
pub struct State {
    pub source: Source,
    pub url: String,
    pub git_url: String,
    pub branch: String,
    pub into: String,
    pub busy: Option<String>,
    pub progress: Arc<Mutex<String>>,
    pub cancel: CancellationToken,
    generation: u64,
    pub found: Option<Imported>,
    /// File or address of a found OpenAPI document, to offer keeping the collection in sync.
    spec_source: Option<String>,
    pub scan: Option<Scan>,
    pub errors: Vec<String>,
    pub export: super::export::State,
}

impl State {
    /// Forgets the last result; work still running is cancelled and its answer ignored.
    pub fn clear(&mut self) {
        self.cancel.cancel();
        self.cancel = CancellationToken::new();
        self.generation += 1;
        self.busy = None;
        self.found = None;
        self.spec_source = None;
        self.scan = None;
        self.errors.clear();
    }
}

pub fn open_git_import(app: &mut AppState) {
    app.git.transfer.clear();
    app.git.transfer.source = Source::Git;
    app.dialog = Some(Dialog::import());
}

fn merge(into: &mut Option<Imported>, i: Imported) {
    match into {
        Some(t) => {
            if t.format != i.format { t.format = "several formats".into(); }
            t.collections.extend(i.collections);
            t.environments.extend(i.environments);
            t.globals.extend(i.globals);
            t.warnings.extend(i.warnings);
        }
        None => *into = Some(i),
    }
}

/// Runs `work` off the UI thread; its answer is dropped if the dialog moved on.
fn background<T: Send + 'static>(app: &mut AppState, label: &str, work: impl FnOnce() -> T + Send + 'static, then: impl FnOnce(&mut AppState, T) + Send + 'static) {
    let t = &mut app.git.transfer;
    t.busy = Some(label.into());
    let generation = t.generation;
    app.bg.blocking(work, move |app, v| if app.git.transfer.generation == generation {
        app.git.transfer.busy = None;
        then(app, v);
    });
}

fn note_spec(app: &mut AppState, r: &Result<Imported, String>, source: String) {
    if let Ok(i) = r && (i.format.starts_with("openapi") || i.format.starts_with("swagger")) { app.git.transfer.spec_source = Some(source); }
}

fn add_result(app: &mut AppState, r: Result<Imported, String>) {
    match r {
        Ok(i) => merge(&mut app.git.transfer.found, i),
        Err(e) => {
            app.log(ConsoleEntry::new(Level::Error, format!("Import failed: {e}")));
            app.git.transfer.errors.push(e);
        }
    }
}

fn read_one(path: &Path) -> Result<Imported, String> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let meta = std::fs::metadata(path).map_err(|e| format!("{name}: {e}"))?;
    if meta.len() > FILE_LIMIT { return Err(format!("{name}: files above 64 MB are not imported")); }
    let bytes = std::fs::read(path).map_err(|e| format!("{name}: {e}"))?;
    import::import_bytes(&name, &bytes).map_err(|e| format!("{name}: {e:#}"))
}

/// A file or folder that was chosen or dropped on the window. Several accumulate into one preview.
pub fn import_path(app: &mut AppState, path: PathBuf) {
    if !matches!(app.dialog, Some(Dialog::Import { .. })) {
        app.git.transfer.clear();
        app.git.transfer.source = Source::Files;
        app.dialog = Some(Dialog::import());
    }
    if path.is_dir() { return scan_folder(app, path); }
    app.git.transfer.scan = None;
    let source = path.display().to_string();
    background(app, "Reading", move || read_one(&path), move |app, r| { note_spec(app, &r, source); add_result(app, r) });
}

const SKIP: [&str; 4] = [".git", "node_modules", "target", "backup"];

/// Looks for a Packet workspace, Bruno collections and importable files.
pub fn scan(root: &Path) -> Scan {
    let mut out = Scan { root: root.to_owned(), ..Default::default() };
    let entries = |dir: &Path| std::fs::read_dir(dir).into_iter().flatten().flatten().collect::<Vec<_>>();
    if entries(&root.join("collections")).iter().any(|e| e.path().join("collection.yaml").is_file()) { out.workspace = Some(false); }
    else if entries(&root.join("collections")).iter().any(|e| e.path().extension().is_some_and(|x| x == "json")) { out.workspace = Some(true); }
    let mut stack = vec![(root.to_owned(), 0)];
    let mut seen = 0;
    while let Some((dir, depth)) = stack.pop() {
        if ["bruno.json", "opencollection.yml", "opencollection.yaml"].iter().any(|f| dir.join(f).is_file()) {
            out.bruno.push((dir.strip_prefix(root).unwrap_or(&dir).to_owned(), true));
            continue;
        }
        let mut list = entries(&dir);
        list.sort_by_key(std::fs::DirEntry::file_name);
        for e in list {
            seen += 1;
            if seen > 3000 { return out; }
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_dir() {
                let packet = out.workspace.is_some() && depth == 0 && matches!(name.as_str(), "collections" | "environments" | "versions" | "trash");
                if depth < 6 && !packet && !name.starts_with('.') && !SKIP.contains(&name.as_str()) { stack.push((e.path(), depth + 1)); }
                continue;
            }
            let ext = name.rsplit_once('.').map_or("", |x| x.1).to_ascii_lowercase();
            if !kind.is_file() || !["json", "yaml", "yml", "har", "bru", "http", "rest", "proto", "graphql", "gql", "raml", "wsdl", "zip"].contains(&ext.as_str()) { continue; }
            if e.metadata().is_ok_and(|m| m.len() > 8 << 20) || out.files.len() >= 200 { continue; }
            if let Ok(i) = read_one(&e.path()) && (!i.collections.is_empty() || !i.environments.is_empty() || !i.globals.is_empty()) {
                out.files.push((e.path().strip_prefix(root).unwrap_or(&e.path()).to_owned(), i.format, true));
            }
        }
    }
    out.bruno.sort();
    out.files.sort();
    out
}

fn show_scan(app: &mut AppState, found: Scan) {
    let only_bruno = found.workspace.is_none() && found.files.is_empty() && found.bruno.len() == 1 && found.bruno[0].0.as_os_str().is_empty();
    let only_files = found.workspace.is_none() && found.bruno.is_empty() && !found.files.is_empty();
    if found.workspace.is_none() && found.bruno.is_empty() && found.files.is_empty() {
        app.git.transfer.errors.push(format!("Nothing that can be imported was found in {}", found.root.display()));
        return;
    }
    app.git.transfer.scan = Some(found);
    // Nothing to choose: go straight to the preview.
    if only_bruno || (only_files && app.git.transfer.source == Source::Files) { preview_scan(app); }
}

pub fn scan_folder(app: &mut AppState, path: PathBuf) {
    background(app, "Looking through the folder", move || scan(&path), show_scan);
}

/// Reads what is ticked in the scan result into the preview.
pub fn preview_scan(app: &mut AppState) {
    let Some(s) = app.git.transfer.scan.take() else { return };
    background(app, "Reading", move || {
        let bruno = s.bruno.iter().filter(|b| b.1).map(|(d, _)| {
            let dir = if d.as_os_str().is_empty() { s.root.clone() } else { s.root.join(d) };
            import::import_dir(&dir).map_err(|e| format!("{}: {e:#}", dir.display()))
        });
        let files = s.files.iter().filter(|f| f.2).map(|(f, ..)| read_one(&s.root.join(f)));
        bruno.chain(files).collect::<Vec<_>>()
    }, |app, results| for r in results { add_result(app, r); });
}

/// Takes the collections of a Packet workspace folder without converting or changing it.
pub fn copy_workspace(app: &mut AppState, root: PathBuf) {
    app.git.transfer.scan = None;
    background(app, "Reading", move || {
        let (store, ws) = Store::open_read_only(&root).map_err(|e| format!("{e:#}"))?;
        let warnings = store.problems().into_iter().map(|p| format!("{}: {}", p.path.display(), p.message)).collect();
        // Copied collections must not poll or fetch anything by themselves, like imported files.
        Ok(import::settle(Imported { format: "Packet workspace".into(), collections: ws.collections, environments: ws.environments, globals: ws.globals, warnings }))
    }, add_result);
}

/// An old-layout folder is not converted here: opening it asks first.
fn open_workspace(app: &mut AppState, root: PathBuf) {
    if app.persist && let Err(e) = Store::remember_workspace(&root) { app.toasts.error(format!("Not added to the workspace list: {e:#}")); }
    app.dialog = None;
    header::open_workspace(app, root, None);
}

pub fn fetch_url(app: &mut AppState) {
    let url = app.git.transfer.url.trim().to_owned();
    app.git.transfer.clear();
    app.git.transfer.busy = Some("Downloading".into());
    let (engine, cancel, generation) = (app.engine.clone(), app.git.transfer.cancel.clone(), app.git.transfer.generation);
    let source = url.clone();
    app.bg.spawn(async move {
        let (name, bytes) = packet_engine::fetch::document(&engine, &url, cancel).await.map_err(|e| format!("{e:#}"))?;
        import::import_bytes(&name, &bytes).map_err(|e| format!("{name}: {e:#}"))
    }, move |app, r| if app.git.transfer.generation == generation {
        app.git.transfer.busy = None;
        note_spec(app, &r, source);
        add_result(app, r);
    });
}

/// `https://host/team/api.git` → `api`.
pub fn repo_name(url: &str) -> String {
    let name: String = url.trim().trim_end_matches('/').rsplit(['/', ':']).next().unwrap_or_default().trim_end_matches(".git")
        .chars().filter(|c| c.is_alphanumeric() || "-_. ".contains(*c)).collect();
    if name.trim_matches('.').is_empty() { "repository".into() } else { name }
}

pub fn clone(app: &mut AppState) {
    let t = &mut app.git.transfer;
    let (url, branch, into) = (t.git_url.trim().to_owned(), t.branch.trim().to_owned(), t.into.trim().to_owned());
    t.clear();
    if url.is_empty() || into.is_empty() { return t.errors.push("Enter the repository address and choose a folder to clone into".into()); }
    let mut target = PathBuf::from(&into);
    if !target.is_absolute() { return t.errors.push("Enter the full path of the folder, or use Choose".into()); }
    // A folder with things in it gets a subfolder named after the repository.
    if std::fs::read_dir(&target).is_ok_and(|mut d| d.next().is_some()) { target.push(repo_name(&url)); }
    t.busy = Some("Cloning".into());
    t.progress.lock().clear();
    let (progress, cancel, generation, ctx) = (t.progress.clone(), t.cancel.clone(), t.generation, app.bg.ctx.clone());
    app.bg.spawn(async move {
        let branch = (!branch.is_empty()).then_some(branch);
        git::clone(&url, branch.as_deref(), &target, cancel, |line| { *progress.lock() = line.to_owned(); ctx.request_repaint(); }).await.map_err(|e| format!("{e:#}"))?;
        Ok::<_, String>(target)
    }, move |app, r| {
        if app.git.transfer.generation != generation { return; }
        app.git.transfer.busy = None;
        match r {
            Ok(dir) => { app.toasts.success(format!("Cloned into {}", dir.display())); scan_folder(app, dir); }
            Err(e) => add_result(app, Err(e)),
        }
    });
}

fn paste(app: &mut AppState, text: &str, name: String, close: &mut bool) {
    let t = text.trim().to_owned();
    app.git.transfer.clear();
    if t.starts_with("curl ") {
        match import::curl(&t) {
            Ok(r) => { app.new_request(r); *close = true; }
            Err(e) => app.git.transfer.errors.push(format!("Could not read the cURL command: {e:#}")),
        }
    } else {
        background(app, "Reading", move || import::import(&name, &t).map_err(|e| format!("{e:#}")), add_result);
    }
}

/// Adds everything in the preview to the workspace.
pub fn apply(app: &mut AppState, mut i: Imported) -> bool {
    if app.files.read_only || app.files.old_layout {
        let why = "Nothing was imported: this workspace cannot be saved to right now. Convert it, or switch to another workspace, and import again.";
        app.log(ConsoleEntry::new(Level::Error, why));
        app.toasts.error(why);
        return false;
    }
    let mut parts = vec![];
    if !i.collections.is_empty() { parts.push(format!("{} collection(s)", i.collections.len())); }
    if !i.environments.is_empty() { parts.push(format!("{} environment(s)", i.environments.len())); }
    if !i.globals.is_empty() { parts.push(format!("{} global(s)", i.globals.len())); }
    let spec = app.git.transfer.spec_source.take().filter(|_| i.collections.len() == 1);
    let mut added = None;
    for mut c in i.collections.drain(..) {
        // Importing the same file twice must not overwrite local edits.
        if app.collection(&c.id).is_some() || c.id.is_empty() { c.id = new_id(); }
        for e in &mut c.environments { if e.id.is_empty() { e.id = new_id(); } }
        added = Some(c.id.clone());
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
    let warn = if i.warnings.is_empty() { String::new() } else { format!(" with {} warning(s), also listed in the console", i.warnings.len()) };
    app.toasts.success(format!("Imported {} from {}{warn}", if parts.is_empty() { "nothing".into() } else { parts.join(", ") }, format_name(&i.format)));
    if let (Some(source), Some(id)) = (spec, added) { crate::views::apispecs::sync::offer_link_source(app, id, source); }
    true
}

fn requests(items: &[Item]) -> usize { items.iter().map(|i| match i { Item::Request(_) => 1, Item::Folder(f) => requests(&f.items) }).sum() }

fn count(n: usize, one: &str) -> String { format!("{n} {one}{}", if n == 1 { "" } else { "s" }) }

/// "Found 1 collection and 3 requests", leaving out what there is none of.
pub fn summary(collections: usize, requests: usize, environments: usize, globals: usize) -> String {
    let parts: Vec<String> = [(collections, "collection"), (requests, "request"), (environments, "environment"), (globals, "global variable")].into_iter().filter(|p| p.0 > 0).map(|(n, w)| count(n, w)).collect();
    match parts.split_last() {
        None => "Found nothing".into(),
        Some((last, [])) => format!("Found {last}"),
        Some((last, rest)) => format!("Found {} and {last}", rest.join(", ")),
    }
}

/// The importer's short format ids in plain words.
pub fn format_name(id: &str) -> String {
    if let Some(v) = id.strip_prefix("openapi-") { return format!("OpenAPI {v}"); }
    if let Some(v) = id.strip_prefix("swagger-") { return format!("Swagger {v}"); }
    match id {
        "bruno-folder" => "Bruno folder",
        "bruno-json" => "Bruno export",
        "bruno-workspace" => "Bruno workspace",
        "bruno-environment" => "Bruno environment",
        "bru-environment" => "Bruno environment file",
        "bru" => "Bruno request file",
        "opencollection" => "OpenCollection",
        "collection-v3" => "Postman collection folder",
        "collection-v2.1" => "Postman collection v2.1",
        "collection-v2.0" => "Postman collection v2.0",
        "collection-v1" => "Postman collection v1",
        "environment" => "Postman environment",
        "globals" => "Postman globals",
        "data-dump" => "Postman data export",
        "insomnia-v4" => "Insomnia export (version 4)",
        "insomnia-v5" => "Insomnia export (version 5)",
        "insomnia-environment" => "Insomnia environment",
        "har" => "HAR recording",
        "curl" => "cURL command",
        "wsdl-1.1" => "WSDL 1.1",
        "raml-1.0" => "RAML 1.0",
        "proto" => ".proto file",
        "http-file" => ".http file",
        "graphql" => "GraphQL schema",
                "zip" => "ZIP archive",
        "files" => "several files",
        other => other,
    }.to_owned()
}

/// A bordered list of lines that can be selected and copied as a whole.
pub(super) fn warnings(ui: &mut Ui, id: &str, title: &str, lines: &[String], height: f32) {
    if lines.is_empty() { return; }
    let p = pal(ui.ctx());
    ui.horizontal(|ui| {
        ui.label(theme::semibold(format!("{title} ({})", lines.len())).color(p.warn));
        if widgets::ghost(ui, "Copy").clicked() { ui.ctx().copy_text(lines.join("\n")); }
    });
    egui::Frame::new().fill(theme::alpha(p.warn, 20)).corner_radius(theme::RADIUS).inner_margin(8).show(ui, |ui| {
        ui.set_width(ui.available_width());
        egui::ScrollArea::vertical().id_salt(id).max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            for l in lines { ui.add(egui::Label::new(RichText::new(l).size(12.0)).wrap().selectable(true)); }
        });
    });
}

fn preview(ui: &mut Ui, app: &mut AppState, close: &mut bool) {
    let p = pal(ui.ctx());
    let Some(i) = &app.git.transfer.found else { return };
    let total: usize = i.collections.iter().map(|c| requests(&c.items)).sum();
    ui.label(theme::semibold(summary(i.collections.len(), total, i.environments.len(), i.globals.len())));
    ui.label(RichText::new(format!("Read as: {}", format_name(&i.format))).size(12.0).color(p.dim));
    ui.add_space(4.0);
    egui::ScrollArea::vertical().id_salt("import-found").max_height(190.0).auto_shrink([false, true]).show(ui, |ui| {
        for c in &i.collections {
            let envs: Vec<&str> = c.environments.iter().map(|e| e.name.as_str()).collect();
            let envs = if envs.is_empty() { String::new() } else { format!(", environments: {}", envs.join(", ")) };
            ui.add(egui::Label::new(format!("{}  ·  {}{envs}", c.name, count(requests(&c.items), "request"))).truncate());
        }
        for e in &i.environments { ui.add(egui::Label::new(format!("Environment {}  ·  {}", e.name, count(e.variables.len(), "variable"))).truncate()); }
    });
    let mut notes = app.git.transfer.errors.clone();
    notes.extend(i.warnings.iter().cloned());
    ui.add_space(6.0);
    warnings(ui, "import-warnings", "Warnings", &notes, 130.0);
    ui.add_space(8.0);
    widgets::right_row(ui, |ui| {
        if widgets::button(ui, Kind::Primary, Some(Icon::Import), "Import").clicked() && let Some(i) = app.git.transfer.found.clone() && apply(app, i) {
            app.git.transfer.clear();
            *close = true;
        }
        if widgets::ghost(ui, "Start over").clicked() { app.git.transfer.clear(); }
    });
}

/// The choice offered after looking through a folder or clone.
fn choose(ui: &mut Ui, app: &mut AppState) {
    let Some(scan) = &mut app.git.transfer.scan else { return };
    let (mut open, mut copy, mut read) = (None, None, false);
    ui.add(egui::Label::new(RichText::new(scan.root.display().to_string()).monospace().size(11.5)).truncate());
    if scan.workspace.is_some() {
        ui.add_space(6.0);
        ui.label(theme::semibold("This folder is a Packet workspace"));
        ui.horizontal(|ui| {
            if widgets::button(ui, Kind::Primary, Some(Icon::Folder), "Open as workspace").clicked() { open = Some(scan.root.clone()); }
            if widgets::secondary(ui, "Copy into this workspace…").clicked() { copy = Some(scan.root.clone()); }
        });
    }
    if !scan.bruno.is_empty() || !scan.files.is_empty() {
        ui.add_space(6.0);
        ui.label(theme::semibold("Choose what to import"));
        egui::ScrollArea::vertical().id_salt("import-choose").max_height(260.0).auto_shrink([false, true]).show(ui, |ui| {
            for (dir, on) in &mut scan.bruno {
                let name = if dir.as_os_str().is_empty() { "This folder".into() } else { dir.display().to_string() };
                ui.checkbox(on, format!("{name}  ·  Bruno collection"));
            }
            for (file, format, on) in &mut scan.files { ui.checkbox(on, format!("{}  ·  {}", file.display(), format_name(format))); }
        });
        let any = scan.bruno.iter().any(|b| b.1) || scan.files.iter().any(|f| f.2);
        ui.add_space(6.0);
        ui.add_enabled_ui(any, |ui| read = widgets::primary(ui, "Preview").clicked());
    }
    if let Some(root) = open { open_workspace(app, root); }
    if let Some(root) = copy { copy_workspace(app, root); }
    if read { preview_scan(app); }
}

pub fn import(ui: &mut Ui, app: &mut AppState, text: &mut String, file: &mut String, close: &mut bool) {
    let p = pal(ui.ctx());
    let busy = app.git.transfer.busy.clone();
    let mut source = app.git.transfer.source;
    if widgets::segmented(ui, &mut source, &[(Source::Files, "Files or folder"), (Source::Text, "Paste text"), (Source::Web, "Web address"), (Source::Git, "Git repository")]) {
        app.git.transfer.clear();
        app.git.transfer.source = source;
    }
    ui.add_space(6.0);
    widgets::hint(ui, "Reads Postman, Bruno, Insomnia, OpenAPI, Swagger, HAR, cURL, WSDL, RAML, .proto, .http and GraphQL schema files, ZIP archives and Packet workspaces. You see what was found before anything is added.");
    ui.add_space(8.0);
    if let Some(b) = &busy {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(format!("{b}…"));
            if widgets::ghost(ui, "Cancel").clicked() { app.git.transfer.clear(); }
        });
        let line = app.git.transfer.progress.lock().clone();
        if source == Source::Git && !line.is_empty() { ui.add(egui::Label::new(RichText::new(line).monospace().size(11.0).color(p.dim)).truncate()); }
        return;
    }
    if app.git.transfer.found.is_some() { return preview(ui, app, close); }
    if !app.git.transfer.errors.is_empty() {
        warnings(ui, "import-errors", "Problems", &app.git.transfer.errors, 90.0);
        ui.add_space(6.0);
    }
    if app.git.transfer.scan.is_some() { return choose(ui, app); }
    match source {
        Source::Files => {
            ui.label("Choose files or a folder, or drop them anywhere on the window.");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if widgets::button(ui, Kind::Primary, Some(Icon::Import), "Choose files…").clicked() { app.bg.pick_files(|app, files| for f in files { import_path(app, f.into()); }); }
                if widgets::button(ui, Kind::Secondary, Some(Icon::Folder), "Choose a folder…").clicked() { app.bg.pick_folder(import_path); }
            });
        }
        Source::Text => {
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                ui.add(egui::TextEdit::multiline(text).code_editor().desired_rows(12).desired_width(f32::INFINITY).hint_text(RichText::new("curl https://api.example.com/users -H 'Accept: application/json'").color(p.faint).monospace()));
            });
            ui.add_space(10.0);
            widgets::right_row(ui, |ui| if ui.add_enabled_ui(!text.trim().is_empty(), |ui| widgets::primary(ui, "Read")).inner.clicked() { paste(app, text, file.clone(), close); });
        }
        Source::Web => {
            ui.label("Address of a collection, specification or other document");
            ui.horizontal(|ui| {
                let r = widgets::input(ui, &mut app.git.transfer.url, "https://example.com/openapi.yaml", (ui.available_width() - 100.0).max(200.0));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let ready = !app.git.transfer.url.trim().is_empty();
                if ui.add_enabled_ui(ready, |ui| widgets::primary(ui, "Fetch")).inner.clicked() || (enter && ready) { fetch_url(app); }
            });
        }
        Source::Git => {
            let t = &mut app.git.transfer;
            let width = ui.available_width() - 200.0;
            widgets::form_row(ui, "Repository address", |ui| widgets::input(ui, &mut t.git_url, "https://host/team/api.git or git@host:team/api.git", width));
            widgets::form_row(ui, "Branch", |ui| widgets::input(ui, &mut t.branch, "default branch", 220.0));
            widgets::form_row(ui, "Clone into folder", |ui| {
                widgets::input(ui, &mut t.into, "a new or empty folder", width - 110.0);
                if widgets::secondary(ui, "Choose…").clicked() { app.bg.pick_folder(|app, path| app.git.transfer.into = path.display().to_string()); }
            });
            widgets::hint(ui, "Hooks and submodules are not run or fetched. A folder that already has files gets a new subfolder.");
            ui.add_space(6.0);
            let ready = !app.git.transfer.git_url.trim().is_empty() && !app.git.transfer.into.trim().is_empty();
            widgets::right_row(ui, |ui| if ui.add_enabled_ui(ready, |ui| widgets::button(ui, Kind::Primary, Some(Icon::Download), "Clone")).inner.clicked() { clone(app); });
        }
    }
}

pub fn demo_import(app: &mut AppState, view: &str) {
    let t = &mut app.git.transfer;
    t.clear();
    match view {
        "import-git" => {
            t.source = Source::Git;
            t.git_url = "https://git.example.com/acme/api-workspace.git".into();
            t.into = "/Users/sam/Code/api-workspace".into();
        }
        "import-choose" => {
            t.source = Source::Git;
            t.scan = Some(Scan { root: "/Users/sam/Code/api-workspace".into(), workspace: Some(false), bruno: vec![("legacy/bruno".into(), true)], files: vec![("specs/orders.yaml".into(), "OpenAPI 3".into(), true), ("postman/identity.postman_collection.json".into(), "collection-v2.1".into(), false)] });
        }
        _ => {
            let mut found = Imported { format: "bruno-folder".into(), ..Default::default() };
            found.collections = app.ws.collections.clone();
            if let Some(c) = found.collections.first_mut() { c.environments = app.ws.environments.clone(); }
            found.environments = app.ws.environments.clone();
            found.warnings = vec!["Orders API / Create order: Bruno script function `bru.sleep` has no equivalent; kept as written".into(), "Orders API: .env is not imported".into(), "Identity: gRPC schema references are not imported".into()];
            app.git.transfer.found = Some(found);
        }
    }
}
