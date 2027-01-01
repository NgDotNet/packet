//! Local and remote branches, and the remotes.
use super::{AppState, Snapshot, args, fetch, op, task};
use crate::{theme::{self, pal}, widgets::{self, Icon, confirm::Confirm}};
use packet_engine::git;
use eframe::egui::{self, RichText, Ui};

#[derive(Default)]
pub struct Form {
    pub name: String,
    pub url: String,
    /// The remote whose address is being replaced, and the new address.
    pub editing: Option<(String, String)>,
}

pub fn switch(app: &mut AppState, name: String) {
    op(app, "Switching branch", true, vec![args(&["checkout", &name, "--"])], |_, _| {});
}

pub fn create(app: &mut AppState) {
    let name = app.git.new_branch.trim().to_owned();
    if name.is_empty() || name.starts_with('-') { return app.toasts.error("Enter a branch name that does not start with '-'"); }
    app.git.new_branch.clear();
    op(app, "Creating branch", false, vec![args(&["checkout", "-b", &name])], |_, _| {});
}

fn delete(app: &mut AppState, name: String) {
    app.confirm = Some(Confirm::new("Delete branch?", format!("Delete the local branch “{name}”?"), "Delete", move |app| {
        op(app, "Deleting branch", false, vec![args(&["branch", "-d", &name])], move |app, r| {
            if r.is_err_and(|e| e.contains("not fully merged")) {
                app.confirm = Some(Confirm::new("Branch is not merged", format!("Commits that exist only on “{name}” will be lost."), "Force delete", move |app| {
                    op(app, "Deleting branch", false, vec![args(&["branch", "-D", &name])], |_, _| {});
                }).danger());
            }
        });
    }).danger());
}

pub fn checkout_remote(app: &mut AppState, remote_branch: String) {
    let dir = app.store.root.clone();
    task(app, "Checking out", true, async move { git::checkout_remote(&dir, &remote_branch).await }, |app, r| if r.is_ok() { app.toasts.success("Switched to the new branch") });
}

pub fn add_remote(app: &mut AppState) {
    let (name, url) = (app.git.remote_form.name.trim().to_owned(), app.git.remote_form.url.trim().to_owned());
    let name = if name.is_empty() { "origin".to_owned() } else { name };
    if url.is_empty() { return app.toasts.error("Enter the address of the remote repository"); }
    let dir = app.store.root.clone();
    task(app, "Adding remote", false, async move { git::remote_add(&dir, &name, &url).await }, |app, r| if r.is_ok() { app.git.remote_form = Form::default(); });
}

pub fn set_url(app: &mut AppState, name: String, url: String) {
    let dir = app.store.root.clone();
    task(app, "Changing the address", false, async move { git::remote_set_url(&dir, &name, url.trim()).await }, |app, r| if r.is_ok() { app.git.remote_form.editing = None; });
}

pub fn remove_remote(app: &mut AppState, name: String) {
    app.confirm = Some(Confirm::new("Remove remote?", format!("Forget the remote “{name}” and its branches? Nothing is deleted on the server."), "Remove", move |app| {
        let dir = app.store.root.clone();
        task(app, "Removing remote", false, async move { git::remote_remove(&dir, &name).await }, |_, _| {});
    }).danger());
}

/// A row with text on the left and buttons on the right.
fn line(ui: &mut Ui, text: impl Into<egui::WidgetText>, buttons: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(theme::ROW);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            buttons(ui);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| ui.add(egui::Label::new(text).truncate()));
        });
    });
}

pub fn ui(ui: &mut Ui, app: &mut AppState, snap: &Snapshot) {
    let p = pal(ui.ctx());
    egui::ScrollArea::vertical().id_salt("git-branches").auto_shrink(false).show(ui, |ui| {
        ui.set_max_width(820.0);
        widgets::caption(ui, "Local branches");
        for b in &snap.tracking {
            let mut state = match &b.upstream { Some(u) => format!("  follows {u}"), None => "  only on this computer".into() };
            if b.gone { state = "  its remote branch is gone".into(); }
            if b.ahead > 0 { state.push_str(&format!(", {} to push", b.ahead)); }
            if b.behind > 0 { state.push_str(&format!(", {} to pull", b.behind)); }
            let mut job = egui::text::LayoutJob::default();
            job.append(&b.name, 0.0, egui::TextFormat::simple(theme::mono(12.5), if b.current { p.accent } else { p.text }));
            job.append(&state, 4.0, egui::TextFormat::simple(theme::ui_font(11.5), p.dim));
            line(ui, job, |ui| {
                if b.current { widgets::chip(ui, "current", p.accent); return; }
                if widgets::icon_button(ui, Icon::Trash, "Delete branch").clicked() { delete(app, b.name.clone()); }
                if widgets::secondary(ui, "Switch").clicked() { switch(app, b.name.clone()); }
            });
        }
        ui.horizontal(|ui| {
            widgets::input(ui, &mut app.git.new_branch, "new-branch", 220.0);
            if widgets::secondary(ui, "Create branch").clicked() { create(app); }
        });
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            widgets::caption(ui, "Remote branches");
            if !snap.remotes.is_empty() && widgets::ghost(ui, "Fetch").clicked() { fetch(app); }
        });
        if snap.remote_branches.is_empty() { widgets::hint(ui, "None known yet. Fetch to list the branches of the remote."); }
        for r in &snap.remote_branches {
            let local = r.split_once('/').map_or(r.as_str(), |x| x.1);
            let exists = snap.tracking.iter().any(|b| b.name == local);
            line(ui, RichText::new(r).monospace(), |ui| {
                if exists { ui.label(RichText::new("you have it").size(11.5).color(p.faint)); }
                else if widgets::secondary(ui, "Check out").clicked() { checkout_remote(app, r.clone()); }
            });
        }
        ui.add_space(12.0);
        widgets::caption(ui, "Remotes");
        if snap.remotes.is_empty() { widgets::hint(ui, "A remote is the shared copy of the repository you push to and pull from."); }
        for r in &snap.remotes {
            let mut job = egui::text::LayoutJob::default();
            job.append(&r.name, 0.0, egui::TextFormat::simple(theme::ui_font(13.0), p.text));
            job.append(&git::mask(&r.url), 10.0, egui::TextFormat::simple(theme::mono(11.5), p.dim));
            line(ui, job, |ui| {
                if widgets::icon_button(ui, Icon::Trash, "Remove remote").clicked() { remove_remote(app, r.name.clone()); }
                if widgets::ghost(ui, "Change address").clicked() { app.git.remote_form.editing = Some((r.name.clone(), String::new())); }
            });
            if app.git.remote_form.editing.as_ref().is_some_and(|e| e.0 == r.name) {
                ui.horizontal(|ui| {
                    let Some((name, url)) = &mut app.git.remote_form.editing else { return };
                    widgets::input(ui, url, "New address", 380.0);
                    let (name, url) = (name.clone(), url.clone());
                    if widgets::secondary(ui, "Save").clicked() && !url.trim().is_empty() { set_url(app, name, url); }
                    if widgets::ghost(ui, "Cancel").clicked() { app.git.remote_form.editing = None; }
                });
            }
        }
        ui.horizontal(|ui| {
            widgets::input(ui, &mut app.git.remote_form.name, "origin", 110.0);
            widgets::input(ui, &mut app.git.remote_form.url, "https://host/team/api.git or git@host:team/api.git", 380.0);
            if widgets::secondary(ui, "Add remote").clicked() { add_remote(app); }
        });
    });
}
