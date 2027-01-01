//! Rename, remove from the list, back up and restore workspaces.
use super::Dialog;
use crate::{state::{AppState, TabKind}, theme::{self, pal}, widgets};
use packet_core::store::Store;
use eframe::egui::{self, RichText, Ui};
use std::path::{Path, PathBuf};

pub fn usable_name(name: &str) -> bool { !name.is_empty() && name.len() <= 100 && !name.contains(['/', '\\', ':', '\0']) && !name.starts_with('.') }

pub fn refresh_list(app: &mut AppState) { if app.persist { app.workspaces = Store::workspaces(); } }

fn last_workspace(app: &AppState) -> String {
    // Folders outside the app directory are remembered by their whole path.
    if app.store.root.parent() == Some(&Store::app_dir().join("workspaces")) { app.ws.name.clone() } else { app.store.root.display().to_string() }
}

pub fn remember_last(app: &mut AppState) {
    if !app.persist { return; }
    if let Err(e) = packet_core::store::write_atomic(&Store::app_dir().join("last_workspace"), last_workspace(app).as_bytes()) { app.toasts.error(format!("The open workspace will not be remembered: {e}")); }
}

pub fn rename(app: &mut AppState, name: &str) {
    if app.files.read_only { return app.toasts.error("Convert the workspace before renaming it."); }
    if !app.files.clashes.is_empty() { return app.toasts.error("Decide about the outside changes before renaming."); }
    app.save_ui_state();
    match app.store.rename_workspace(name) {
        Ok(store) => {
            app.store = store;
            app.ws.name = name.into();
            app.start_watching();
            remember_last(app);
            refresh_list(app);
            app.toasts.success(format!("Renamed to “{name}”"));
        }
        Err(e) => app.toasts.error(format!("Not renamed: {e:#}")),
    }
}

/// Takes an added folder off the list; its files stay.
pub fn forget(app: &mut AppState, path: &Path) {
    let path = path.to_owned();
    if path != app.store.root { return forget_now(app, &path); }
    // Forgetting the open one also leaves it.
    crate::views::header::ask_before_leaving(app, move |app| {
        for t in &mut app.tabs { match &mut t.kind { TabKind::Env(e) => e.draft = e.saved.clone(), TabKind::Container(c) => c.draft = c.saved.clone(), _ => {} } }
        forget_now(app, &path);
    });
}

fn forget_now(app: &mut AppState, path: &Path) {
    let current = path == app.store.root;
    match Store::forget_workspace(path) {
        Ok(()) => {
            if current { crate::views::header::switch_workspace(app, "default"); }
            refresh_list(app);
            app.toasts.success("Removed from the list. The files are still in the folder.");
        }
        Err(e) => app.toasts.error(format!("Not removed: {e:#}")),
    }
}

pub fn backup(app: &mut AppState, include_secrets: bool) {
    app.save_ui_state();
    let (store, name) = (app.store.clone(), app.ws.name.clone());
    app.bg.blocking(move || store.backup_zip(include_secrets), move |app, r| match r {
        Ok(bytes) => app.bg.save_as(&format!("{name}-backup.zip"), bytes),
        Err(e) => app.toasts.error(format!("No backup made: {e:#}")),
    });
}

/// Unpacks into a new folder `parent/name`.
pub fn restore_into(zip: &Path, parent: &Path, name: &str) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(usable_name(name), "not a usable workspace name");
    let into = parent.join(name);
    anyhow::ensure!(!into.exists(), "a workspace called “{name}” already exists");
    let size = std::fs::metadata(zip)?.len();
    anyhow::ensure!(size <= 512 << 20, "the file is too large to be a workspace backup");
    Store::restore_zip(&std::fs::read(zip)?, &into)?;
    Ok(into)
}

pub fn pick_restore(app: &mut AppState) {
    if !app.persist { return app.toasts.info("Workspaces are fixed in demo mode"); }
    app.bg.pick_file(|app, zip| {
        let name = zip.file_stem().map(|n| n.to_string_lossy().trim_end_matches("-backup").to_string()).unwrap_or_default();
        app.dialog = Some(Dialog::Restore { zip, name });
    });
}

pub fn backup_ui(ui: &mut Ui, app: &mut AppState, include: &mut bool, close: &mut bool) {
    let p = pal(ui.ctx());
    ui.add(egui::Label::new(format!("Everything in “{}” goes into one ZIP file that “Restore from ZIP” can read.", app.ws.name)).wrap());
    ui.add_space(8.0);
    ui.checkbox(include, "Include secrets");
    if *include {
        ui.add(egui::Label::new(RichText::new("Secret values, .env files, cookies and history are written into the ZIP in plain text. Anyone who has the file can read them.").color(p.warn).size(12.5)).wrap());
    } else {
        widgets::hint(ui, "Left out: secret variable values, saved tokens, .env files, cookies, history and the backup/ folder.");
        let typed = packet_core::store::typed_credentials(&app.ws.collections);
        if !typed.is_empty() {
            ui.add_space(6.0);
            let text = format!("Still included: passwords, tokens and keys typed straight into {} item(s). Move them into secret variables to leave them out.", typed.len());
            ui.add(egui::Label::new(RichText::new(text).color(p.warn).size(12.5)).wrap());
            egui::ScrollArea::vertical().id_salt("typed").max_height(90.0).show(ui, |ui| { for name in typed { ui.add(egui::Label::new(RichText::new(name).size(12.0)).truncate()); } });
        }
    }
    ui.add_space(14.0);
    widgets::right_row(ui, |ui| {
        if widgets::primary(ui, "Back up…").clicked() { backup(app, *include); *close = true; }
        if widgets::ghost(ui, "Cancel").clicked() { *close = true; }
    });
}

pub fn restore_ui(ui: &mut Ui, app: &mut AppState, zip: &Path, name: &mut String, close: &mut bool) {
    let p = pal(ui.ctx());
    ui.add(egui::Label::new(RichText::new(zip.display().to_string()).monospace().size(11.5).color(p.faint)).wrap());
    ui.add_space(8.0);
    ui.label(theme::semibold("Name of the new workspace"));
    widgets::input(ui, name, "Name", ui.available_width());
    widgets::hint(ui, "It is created next to your other workspaces. Nothing existing is overwritten.");
    ui.add_space(14.0);
    widgets::right_row(ui, |ui| {
        if ui.add_enabled_ui(usable_name(name.trim()), |ui| widgets::primary(ui, "Restore")).inner.clicked() {
            match restore_into(zip, &Store::app_dir().join("workspaces"), name.trim()) {
                Ok(_) => {
                    crate::views::header::switch_workspace(app, name.trim());
                    app.toasts.success("Workspace restored");
                    *close = true;
                }
                Err(e) => app.toasts.error(format!("Not restored: {e:#}")),
            }
        }
        if widgets::ghost(ui, "Cancel").clicked() { *close = true; }
    });
}
