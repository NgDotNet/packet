//! Changes put aside for later.
use super::{AppState, Snapshot, Tab, diff_view, names, task};
use crate::{theme::{self, pal}, widgets::{self, Icon, Kind, confirm::Confirm}};
use packet_engine::git::{self, Outcome, Stash};
use eframe::egui::{self, Frame, Margin, RichText, Ui};
use std::sync::Arc;

pub struct State {
    pub message: String,
    pub untracked: bool,
    /// Hash of the stash being looked at; indexes move when stashes come and go.
    pub selected: Option<String>,
    /// (name, diff) per file of the selected stash.
    pub files: Arc<Vec<(String, String)>>,
}
impl Default for State { fn default() -> Self { Self { message: String::new(), untracked: true, selected: None, files: Default::default() } } }
impl State {
    pub fn retain(&mut self, stashes: &[Stash]) {
        if self.selected.as_ref().is_some_and(|h| !stashes.iter().any(|s| &s.hash == h)) { self.selected = None; self.files = Default::default(); }
    }
}

pub fn push(app: &mut AppState) {
    let dir = app.store.root.clone();
    let (message, untracked) = (app.git.stash.message.trim().to_owned(), app.git.stash.untracked);
    task(app, "Stashing", true, async move { git::stash_push(&dir, &message, untracked).await }, |app, r| match r {
        Ok(true) => { app.git.stash.message.clear(); app.toasts.success("Changes put aside"); }
        Ok(false) => app.toasts.info("There was nothing to stash"),
        Err(_) => {}
    });
}

pub fn view(app: &mut AppState, stash: &Stash) {
    app.git.stash.selected = Some(stash.hash.clone());
    app.git.stash.files = Default::default();
    let dir = app.store.root.clone();
    let (index, hash) = (stash.index, stash.hash.clone());
    app.bg.spawn(async move {
        git::stash_show(&dir, index).await.map(|files| files.into_iter().map(|(c, diff)| (names::label(&dir, &c.path, Some(&added(&diff))), diff)).collect::<Vec<_>>()).map_err(|e| format!("{e:#}"))
    }, move |app, r| {
        if app.git.stash.selected.as_ref() != Some(&hash) { return; }
        match r { Ok(files) => app.git.stash.files = Arc::new(files), Err(e) => app.git.error = Some(e) }
    });
}

/// The new side of a diff, enough to read the name of a file that is not on disk.
fn added(diff: &str) -> String {
    diff.lines().filter(|l| !l.starts_with("+++")).filter_map(|l| l.strip_prefix('+')).collect::<Vec<_>>().join("\n")
}

pub fn apply(app: &mut AppState, index: usize) {
    let dir = app.store.root.clone();
    task(app, "Applying stash", true, async move { git::stash_apply(&dir, index).await }, |app, r| match r {
        Ok(Outcome::Conflicts(files)) => { app.git.tab = Tab::Conflicts; app.toasts.info(format!("{} file(s) need your decision", files.len())); }
        Ok(_) => app.toasts.success("Stash applied; it is kept until you drop it"),
        Err(_) => {}
    });
}

pub fn drop_stash(app: &mut AppState, stash: Stash) {
    app.confirm = Some(Confirm::new("Drop stash?", format!("“{}” will be deleted and cannot be brought back from Packet.", stash.message), "Drop", move |app| {
        let dir = app.store.root.clone();
        task(app, "Dropping stash", false, async move { git::stash_drop(&dir, stash.index).await }, |_, _| {});
    }).danger());
}

pub fn ui(ui: &mut Ui, app: &mut AppState, snap: &Snapshot) {
    let p = pal(ui.ctx());
    let width = if ui.available_width() < 900.0 { 320.0 } else { 400.0 };
    egui::Panel::left("git-stashes").resizable(true).default_size(width).size_range(250.0..=560.0).frame(Frame::new().inner_margin(Margin { left: 0, right: 10, top: 4, bottom: 0 })).show(ui, |ui| {
        ui.take_available_space();
        widgets::input(ui, &mut app.git.stash.message, "What is this? (optional)", f32::INFINITY);
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(app.git.busy.is_none() && !snap.status.changes.is_empty() && snap.merge.is_none(), |ui| {
                if widgets::button(ui, Kind::Primary, Some(Icon::Save), "Stash changes").clicked() { push(app); }
            });
            ui.checkbox(&mut app.git.stash.untracked, "Include new files");
        });
        ui.add_space(6.0);
        egui::ScrollArea::vertical().id_salt("git-stash-list").auto_shrink(false).show(ui, |ui| {
            if snap.stashes.is_empty() { widgets::hint(ui, "A stash puts your uncommitted changes aside, for example before switching branches, so you can bring them back later."); }
            for s in &snap.stashes {
                let (rect, r) = widgets::row(ui, 44.0, app.git.stash.selected.as_ref() == Some(&s.hash));
                widgets::paint_text(ui.painter(), egui::pos2(rect.left() + 10.0, rect.top() + 14.0), rect.width() - 20.0, &s.message, theme::ui_font(13.0), p.text);
                widgets::paint_text(ui.painter(), egui::pos2(rect.left() + 10.0, rect.top() + 31.0), rect.width() - 20.0, &s.date.replace('T', " ").chars().take(16).collect::<String>(), theme::ui_font(11.0), p.dim);
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &s.message));
                if r.clicked() { view(app, s); }
            }
        });
    });
    egui::CentralPanel::default().frame(Frame::new().inner_margin(Margin { left: 10, right: 0, top: 4, bottom: 0 })).show(ui, |ui| {
        let Some(s) = snap.stashes.iter().find(|s| Some(&s.hash) == app.git.stash.selected.as_ref()) else { return widgets::empty_state(ui, Icon::Save, "No stash selected", "Select a stash to see what it holds.") };
        ui.horizontal_wrapped(|ui| {
            if widgets::button(ui, Kind::Primary, Some(Icon::Check), "Apply").clicked() { apply(app, s.index); }
            if widgets::button(ui, Kind::Danger, Some(Icon::Trash), "Drop").clicked() { drop_stash(app, s.clone()); }
        });
        let files = app.git.stash.files.clone();
        egui::ScrollArea::vertical().id_salt("git-stash-files").auto_shrink(false).show(ui, |ui| {
            for (i, (name, diff)) in files.iter().enumerate() {
                ui.add_space(6.0);
                ui.label(theme::semibold(name));
                ui.push_id(i, |ui| {
                    let lines = diff.lines().count() as f32 + 1.0;
                    ui.allocate_ui(egui::vec2(ui.available_width(), 0.0), |ui| { ui.set_max_height((lines * ui.text_style_height(&egui::TextStyle::Monospace) + 16.0).min(260.0)); diff_view(ui, "git-stash-diff", diff); });
                });
            }
            if files.is_empty() { ui.label(RichText::new("Reading…").color(p.dim)); }
        });
    });
}

pub fn demo(app: &mut AppState) {
    app.git.stash.selected = Some("5c0d".into());
    app.git.stash.files = Arc::new(vec![("List orders  (Orders API / Orders)".into(), "@@ -6,3 +6,4 @@\n params:\n - key: limit\n-  value: '20'\n+  value: '50'\n".into())]);
}
