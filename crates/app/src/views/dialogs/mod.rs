//! Modal dialogs.
mod basic;
mod cookies;
mod diff;
mod prefs;
pub mod secretmgr;
mod settings;
mod transfer;
pub mod workspaces;
pub use transfer::{State as TransferState, demo_import, open_git_import};

use crate::{state::{AppState, TabKind}, theme::{self, pal}, widgets::{self, Icon}};
use packet_core::{store::Trashed, *};
use eframe::egui::{self, Ui};

#[derive(Clone)]
pub enum Prompt { NewCollection, NewWorkspace, RenameItem(Id, Option<Id>), RenameWorkspace, RenameEnv(Id), RenameTab(u64) }

pub enum Dialog {
    SaveRequest { tab: u64, name: String, collection: Option<Id>, folder: Option<Id>, new_collection: String, close_after: bool },
    Prompt { title: &'static str, value: String, kind: Prompt },
    Import { text: String, file: String },
    Export { collection: Option<Id>, format: usize },
    Code { target: usize, request: Box<Request> },
    Cookies(cookies::State),
    Trash(Vec<Trashed>),
    Diff { label: String, changes: Vec<diff::Change> },
    Settings(settings::State),
    Backup { include: bool },
    Restore { zip: std::path::PathBuf, name: String },
}

impl Dialog {
    pub fn save_request(tab: u64, draft: &Request, collection: Option<Id>, close_after: bool) -> Self {
        Self::SaveRequest { tab, name: draft.name.clone(), collection, folder: None, new_collection: String::new(), close_after }
    }
    pub fn new_collection() -> Self { Self::Prompt { title: "New collection", value: String::new(), kind: Prompt::NewCollection } }
    pub fn new_workspace() -> Self { Self::Prompt { title: "New workspace", value: String::new(), kind: Prompt::NewWorkspace } }
    pub fn rename_item(collection: Id, item: Option<Id>, name: String) -> Self { Self::Prompt { title: "Rename", value: name, kind: Prompt::RenameItem(collection, item) } }
    pub fn rename_env(id: Id, name: String) -> Self { Self::Prompt { title: "Rename environment", value: name, kind: Prompt::RenameEnv(id) } }
    pub fn rename_tab(tab: u64, name: String) -> Self { Self::Prompt { title: "Rename", value: name, kind: Prompt::RenameTab(tab) } }
    pub fn import() -> Self { Self::Import { text: String::new(), file: String::new() } }
    pub fn export(collection: Id, format: usize) -> Self { Self::Export { collection: Some(collection), format } }
    pub fn export_current(app: &AppState) -> Self {
        let collection = app.active_tab().and_then(|t| match &t.kind {
            TabKind::Request(r) => r.collection.clone(),
            TabKind::Container(c) => Some(c.collection.clone()),
            _ => None,
        }).or_else(|| app.ws.collections.first().map(|c| c.id.clone()));
        Self::Export { collection, format: 0 }
    }
    pub fn code_snippet(app: &AppState) -> Option<Self> {
        let TabKind::Request(r) = &app.active_tab()?.kind else { return None };
        if r.draft.protocol != Protocol::Http { return None; }
        let located = app.located(r.collection.as_deref(), &r.draft);
        let scopes = app.scopes_of(r.collection.as_deref(), &r.draft.url);
        // Without auth applied or variables resolved the snippet is still a useful starting point.
        let request = app.engine.prepare(&located, &scopes).unwrap_or_else(|_| scopes.resolve_all(&r.draft).unwrap_or_else(|_| r.draft.clone()));
        // MAX = not chosen yet; the dialog picks the last used language.
        Some(Self::Code { target: usize::MAX, request: Box::new(request) })
    }
    pub fn diff(label: String, old: &Collection, new: &Collection) -> Self { Self::Diff { label, changes: diff::compare(old, new) } }
    pub fn cookies() -> Self { Self::Cookies(Default::default()) }
    pub fn trash(app: &AppState) -> Self { Self::Trash(app.store.trash()) }
    pub fn settings(page: usize) -> Self { Self::Settings(settings::State { page, ..Default::default() }) }

    fn width(&self) -> f32 {
        match self { Self::Prompt { .. } => 380.0, Self::SaveRequest { .. } | Self::Backup { .. } | Self::Restore { .. } => 460.0, Self::Settings(_) => 800.0, Self::Import { .. } | Self::Export { .. } | Self::Cookies(_) | Self::Code { .. } | Self::Diff { .. } => 720.0, _ => 620.0 }
    }
    fn title(&self) -> &'static str {
        match self {
            Self::SaveRequest { .. } => "Save request", Self::Prompt { title, .. } => title, Self::Import { .. } => "Import", Self::Export { .. } => "Export",
            Self::Code { .. } => "Code snippet", Self::Cookies(_) => "Cookies", Self::Trash(_) => "Trash", Self::Diff { .. } => "Compare versions", Self::Settings(_) => "Settings", Self::Backup { .. } => "Back up workspace", Self::Restore { .. } => "Restore workspace",
        }
    }
}

/// The frame of every modal: the popup look with room around the content.
pub fn frame(ctx: &egui::Context) -> egui::Frame { egui::Frame::popup(&ctx.global_style()).inner_margin(20) }

pub fn show(ctx: &egui::Context, app: &mut AppState) {
    // A question about the workspace itself comes first.
    if app.files.ask_convert { return; }
    // Files dropped on the window go to the importer.
    let dropped = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect::<Vec<_>>());
    for path in dropped { transfer::import_path(app, path); }
    if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
        let p = pal(ctx);
        egui::Area::new(egui::Id::unique("drop-hint")).order(egui::Order::Tooltip).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).stroke(egui::Stroke::new(2.0, p.accent)).inner_margin(28).show(ui, |ui| ui.label(theme::semibold("Drop to import").size(17.0)));
        });
    }

    let Some(mut dialog) = app.dialog.take() else { return };
    let mut close = false;
    let screen = ctx.content_rect();
    let modal = egui::Modal::new(egui::Id::unique("dialog")).frame(frame(ctx)).show(ctx, |ui: &mut Ui| {
        ui.set_width(dialog.width().min(screen.width() - 80.0));
        ui.set_max_height(screen.height() - 100.0);
        ui.horizontal(|ui| {
            ui.label(theme::semibold(dialog.title()).size(17.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::icon_button(ui, Icon::Close, "Close").clicked() { close = true; }
            });
        });
        ui.add_space(8.0);
        match &mut dialog {
            Dialog::SaveRequest { .. } => basic::save_request(ui, app, &mut dialog, &mut close),
            Dialog::Prompt { value, kind, .. } => basic::prompt(ui, app, value, kind, &mut close),
            Dialog::Import { text, file } => transfer::import(ui, app, text, file, &mut close),
            Dialog::Export { collection, format } => transfer::export(ui, app, collection, format),
            Dialog::Code { target, request } => transfer::code(ui, app, target, request),
            Dialog::Cookies(s) => cookies::ui(ui, app, s),
            Dialog::Trash(list) => settings::trash(ui, app, list),
            Dialog::Diff { label, changes } => diff::ui(ui, label, changes),
            Dialog::Settings(s) => settings::ui(ui, app, s),
            Dialog::Backup { include } => workspaces::backup_ui(ui, app, include, &mut close),
            Dialog::Restore { zip, name } => workspaces::restore_ui(ui, app, zip, name, &mut close),
        }
    });
    if let Dialog::Settings(s) = &mut dialog {
        if let Some(next) = s.open.take() { app.dialog = Some(*next); return; }
        close |= s.close;
    }
    if !(close || modal.should_close()) && app.dialog.is_none() { app.dialog = Some(dialog); }
}
