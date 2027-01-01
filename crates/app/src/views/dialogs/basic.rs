use super::{Dialog, Prompt};
use crate::{state::{AppState, TabKind}, theme::{self, pal}, widgets};
use packet_core::*;
use eframe::egui::{self, Key, RichText, Ui};

fn footer(ui: &mut Ui, ok: &str, enabled: bool, close: &mut bool) -> bool {
    let mut go = false;
    ui.add_space(14.0);
    widgets::right_row(ui, |ui| {
        go = ui.add_enabled_ui(enabled, |ui| widgets::primary(ui, ok)).inner.clicked();
        if widgets::ghost(ui, "Cancel").clicked() { *close = true; }
    });
    go || (enabled && ui.input(|i| i.key_pressed(Key::Enter)))
}

pub fn prompt(ui: &mut Ui, app: &mut AppState, value: &mut String, kind: &Prompt, close: &mut bool) {
    let r = widgets::input(ui, value, "Name", ui.available_width());
    if ui.memory(|m| m.focused().is_none()) { r.request_focus(); }
    let name = value.trim().to_string();
    let valid = !name.is_empty() && !(matches!(kind, Prompt::NewWorkspace | Prompt::RenameWorkspace) && !super::workspaces::usable_name(&name));
    if !footer(ui, if matches!(kind, Prompt::NewCollection | Prompt::NewWorkspace) { "Create" } else { "Rename" }, valid, close) { return; }
    *close = true;
    match kind {
        Prompt::NewCollection => {
            let c = Collection { name, ..Default::default() };
            let id = c.id.clone();
            app.upsert_collection(c);
            app.section = crate::state::Section::Collections;
            app.open_container(&id, None, true);
        }
        Prompt::NewWorkspace => {
            crate::views::header::switch_workspace(app, &name);
            super::workspaces::refresh_list(app);
        }
        Prompt::RenameWorkspace => super::workspaces::rename(app, &name),
        Prompt::RenameItem(cid, item) => {
            let Some(c) = app.collection_mut(cid) else { return };
            match item {
                None => c.name = name.clone(),
                Some(id) => match c.find_mut(id) { Some(Item::Folder(f)) => f.name = name.clone(), Some(Item::Request(r)) => r.name = name.clone(), None => return },
            }
            app.save_collection(cid);
            // Keep open editors in step without marking them dirty.
            for t in &mut app.tabs {
                match &mut t.kind {
                    TabKind::Request(r) if item.as_deref() == Some(r.draft.id.as_str()) => { r.draft.name = name.clone(); if let Some(s) = &mut r.saved { s.name = name.clone(); } }
                    TabKind::Container(c) if &c.collection == cid && &c.folder == item => { c.draft.name = name.clone(); c.saved.name = name.clone(); }
                    _ => {}
                }
            }
        }
        Prompt::RenameEnv(id) => {
            if let Some(e) = app.ws.environments.iter_mut().find(|e| &e.id == id) { e.name = name.clone(); app.save_environment(id); }
            for t in &mut app.tabs { if let TabKind::Env(e) = &mut t.kind && e.env.as_ref() == Some(id) { e.draft.name = name.clone(); e.saved.name = name.clone(); } }
        }
        Prompt::RenameTab(tab) => {
            let saved_in = match app.request_tab_mut(*tab) {
                Some(r) => {
                    r.draft.name = name.clone();
                    match (&r.collection, &mut r.saved) { (Some(c), Some(s)) => { s.name = name.clone(); Some((c.clone(), r.draft.id.clone())) } _ => None }
                }
                None => None,
            };
            if let Some((c, id)) = saved_in && let Some(Item::Request(r)) = app.collection_mut(&c).and_then(|c| c.find_mut(&id)) { r.name = name; app.save_collection(&c); }
        }
    }
}

fn folders<'a>(items: &'a [Item], depth: usize, out: &mut Vec<(&'a str, &'a str, usize)>) {
    for i in items { if let Item::Folder(f) = i { out.push((&f.id, &f.name, depth)); folders(&f.items, depth + 1, out); } }
}

pub fn save_request(ui: &mut Ui, app: &mut AppState, d: &mut Dialog, close: &mut bool) {
    let Dialog::SaveRequest { tab, name, collection, folder, new_collection, close_after } = d else { return };
    let p = pal(ui.ctx());
    widgets::caption(ui, "Name");
    widgets::input(ui, name, "Request name", ui.available_width());
    ui.add_space(8.0);
    widgets::caption(ui, "Save to");
    widgets::card(ui, |ui| {
        ui.set_width(ui.available_width());
        egui::ScrollArea::vertical().max_height(220.0).auto_shrink([false, true]).show(ui, |ui| {
            for c in &app.ws.collections {
                let on = collection.as_ref() == Some(&c.id);
                if ui.selectable_label(on && folder.is_none(), theme::semibold(&c.name)).clicked() { *collection = Some(c.id.clone()); *folder = None; }
                if on {
                    let mut list = vec![];
                    folders(&c.items, 1, &mut list);
                    for (id, fname, depth) in list {
                        ui.horizontal(|ui| {
                            ui.add_space(depth as f32 * 16.0);
                            if ui.selectable_label(folder.as_deref() == Some(id), fname).clicked() { *folder = Some(id.into()); }
                        });
                    }
                }
            }
            if app.ws.collections.is_empty() { ui.label(RichText::new("No collections yet. Name a new one below.").color(p.faint)); }
        });
    });
    ui.add_space(6.0);
    if widgets::input(ui, new_collection, "…or create a new collection", ui.available_width()).changed() && !new_collection.is_empty() { *collection = None; *folder = None; }
    let valid = !name.trim().is_empty() && (collection.is_some() || !new_collection.trim().is_empty());
    if !footer(ui, "Save", valid, close) { return; }
    let cid = match collection.clone() {
        Some(c) => c,
        None => {
            let c = Collection { name: new_collection.trim().into(), ..Default::default() };
            let id = c.id.clone();
            app.upsert_collection(c);
            id
        }
    };
    let Some(r) = app.request_tab_mut(*tab) else { *close = true; return };
    let mut req = r.draft.clone();
    req.name = name.trim().into();
    // "Save as" of an already saved request creates a copy.
    if r.saved.is_some() { req.id = new_id(); req.examples.clear(); }
    if !app.upsert_request(&cid, folder.as_deref(), req.clone()) { app.toasts.error("Could not save into that folder"); return; }
    if let Some(r) = app.request_tab_mut(*tab) {
        r.draft = req.clone();
        r.saved = Some(req);
        r.collection = Some(cid.clone());
    }
    app.ui.expanded.insert(cid);
    if let Some(f) = folder { app.ui.expanded.insert(f.clone()); }
    app.toasts.success("Request saved");
    *close = true;
    if *close_after { app.close_tab(*tab, true); }
}
