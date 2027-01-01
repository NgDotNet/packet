//! Commit list, commit details with per-file diffs, comparing two commits and the history of one file.
use super::{AppState, Snapshot, Tab, diff_view, names, status_letter};
use crate::{state::Section, theme::{self, pal}, widgets::{self, Icon}};
use packet_engine::git::{self, FileChange, FileVersion};
use eframe::egui::{self, Frame, Margin, RichText, Ui, vec2};
use std::{path::Path, sync::Arc};

/// Two revisions and the files that differ between them.
pub struct View {
    pub title: String,
    pub detail: String,
    pub body: String,
    pub from: String,
    pub to: String,
    pub files: Vec<(FileChange, String)>,
}

#[derive(Default)]
pub struct State {
    pub view: Option<Arc<View>>,
    pub selected: usize,
    pub diff: Arc<String>,
    /// The older side of a comparison that is being picked.
    pub base: Option<String>,
    /// History of one file: its path, name and the commits that touched it.
    pub of: Option<(String, String)>,
    pub versions: Vec<FileVersion>,
    generation: u64,
}

fn short(hash: &str) -> String { hash.chars().take(8).collect() }
fn when(date: &str) -> String { date.replace('T', " ").chars().take(16).collect() }

async fn named(dir: &Path, from: &str, to: &str, files: Vec<FileChange>) -> Vec<(FileChange, String)> {
    let mut out = vec![];
    for change in files {
        let old = if dir.join(&change.path).exists() { None } else {
            let rev = if change.status == 'D' { from } else { to };
            git::file_at(dir, rev, &change.path).await.ok().map(|b| String::from_utf8_lossy(&b).into_owned())
        };
        let name = names::label(dir, &change.path, old.as_deref());
        out.push((change, name));
    }
    out
}

fn show(app: &mut AppState, work: impl Future<Output = anyhow::Result<View>> + Send + 'static, prefer: Option<String>) {
    app.git.history.generation += 1;
    let generation = app.git.history.generation;
    app.bg.spawn(async move { work.await.map_err(|e| format!("{e:#}")) }, move |app, r| {
        if app.git.history.generation != generation { return; }
        match r {
            Ok(view) => {
                let at = prefer.and_then(|p| view.files.iter().position(|f| f.0.path == p)).unwrap_or(0);
                app.git.history.view = Some(Arc::new(view));
                select(app, at);
            }
            Err(e) => app.git.error = Some(e),
        }
    });
}

pub fn open_commit(app: &mut AppState, rev: String, prefer: Option<String>) {
    let dir = app.store.root.clone();
    show(app, async move {
        let (d, base) = git::show_commit(&dir, &rev).await?;
        let files = named(&dir, &base, &d.commit.hash, d.files).await;
        Ok(View { title: d.commit.subject, detail: format!("{} · {} · {}", d.commit.author, when(&d.commit.date), short(&d.commit.hash)), body: d.body, from: base, to: d.commit.hash, files })
    }, prefer);
}

pub fn compare(app: &mut AppState, from: String, to: String) {
    let dir = app.store.root.clone();
    show(app, async move {
        let files = git::compare(&dir, &from, &to).await?;
        let files = named(&dir, &from, &to, files).await;
        Ok(View { title: format!("Changes from {} to {}", short(&from), short(&to)), detail: format!("{} file(s) differ", files.len()), body: String::new(), from, to, files })
    }, None);
}

pub fn select(app: &mut AppState, i: usize) {
    let h = &mut app.git.history;
    h.selected = i;
    h.diff = Default::default();
    let Some(view) = h.view.clone() else { return };
    let Some((change, _)) = view.files.get(i).cloned() else { return };
    let dir = app.store.root.clone();
    let (from, to) = (view.from.clone(), view.to.clone());
    let generation = app.git.history.generation;
    app.bg.spawn(async move { git::file_diff(&dir, &from, &to, &change).await.unwrap_or_else(|e| format!("{e:#}")) }, move |app, diff| {
        if app.git.history.generation == generation && app.git.history.selected == i { app.git.history.diff = Arc::new(diff); }
    });
}

impl AppState {
    /// Opens the Git page on the history of one file (path relative to the workspace).
    pub fn open_git_history(&mut self, path: &str) {
        self.section = Section::Git;
        self.git.tab = Tab::History;
        self.git.history = State { generation: self.git.history.generation + 1, of: Some((path.to_owned(), names::label(&self.store.root, path, None))), ..Default::default() };
        let (dir, file) = (self.store.root.clone(), path.to_owned());
        self.bg.spawn(async move { git::history(&dir, &file, 200).await.map_err(|e| format!("{e:#}")) }, |app, r| match r {
            Ok(versions) => {
                let first = versions.first().map(|v| (v.commit.hash.clone(), v.change.path.clone()));
                app.git.history.versions = versions;
                if let Some((hash, path)) = first { open_commit(app, hash, Some(path)); }
            }
            Err(e) => app.git.error = Some(e),
        });
    }
}

/// From a request's context menu.
pub fn open_request_history(app: &mut AppState, collection: &str, request: &str) {
    match names::request_file(&app.store.root, collection, request) {
        Some(path) if app.store.root.join(".git").exists() => app.open_git_history(&path),
        Some(_) => app.toasts.info("This workspace is not a git repository yet. Initialise one on the Git page."),
        None => app.toasts.info("This request has no file of its own yet"),
    }
}

pub fn ui(ui: &mut Ui, app: &mut AppState, snap: &Snapshot) {
    let p = pal(ui.ctx());
    if snap.log.is_empty() { return widgets::empty_state(ui, Icon::History, "No commits yet", "Stage files and commit them to start a history."); }
    let width = if ui.available_width() < 900.0 { 300.0 } else { 390.0 };
    egui::Panel::left("git-log").resizable(true).default_size(width).size_range(250.0..=560.0).frame(Frame::new().inner_margin(Margin { left: 0, right: 10, top: 4, bottom: 0 })).show(ui, |ui| {
        ui.take_available_space();
        let filtered = app.git.history.of.clone();
        if let Some((path, name)) = &filtered {
            ui.horizontal(|ui| {
                if widgets::secondary(ui, "All commits").clicked() { app.git.history = State::default(); }
                ui.add(egui::Label::new(theme::semibold(name)).truncate()).on_hover_text(path);
            });
        } else if let Some(base) = app.git.history.base.clone() {
            ui.horizontal_wrapped(|ui| {
                widgets::chip(ui, &format!("Comparing from {}: pick the other commit", short(&base)), p.info);
                if widgets::ghost(ui, "Cancel").clicked() { app.git.history.base = None; }
            });
        }
        let shown = app.git.history.view.as_ref().map(|v| v.to.clone());
        egui::ScrollArea::vertical().id_salt("git-commits").auto_shrink(false).show(ui, |ui| {
            let rows: Vec<(&git::Commit, Option<&FileChange>)> = match filtered {
                Some(_) => app.git.history.versions.iter().map(|v| (&v.commit, Some(&v.change))).collect(),
                None => snap.log.iter().map(|c| (c, None)).collect(),
            };
            if rows.is_empty() { widgets::hint(ui, "No commit has touched this file yet."); }
            let mut picked = None;
            for (c, change) in rows {
                let (rect, r) = widgets::row(ui, 44.0, shown.as_deref() == Some(&c.hash));
                widgets::paint_text(ui.painter(), egui::pos2(rect.left() + 10.0, rect.top() + 14.0), rect.width() - 20.0, &c.subject, theme::ui_font(13.0), p.text);
                widgets::paint_text(ui.painter(), egui::pos2(rect.left() + 10.0, rect.top() + 31.0), rect.width() - 20.0, &format!("{} · {} · {}", short(&c.hash), c.author, when(&c.date)), theme::ui_font(11.0), p.dim);
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &c.subject));
                if r.clicked() { picked = Some((c.hash.clone(), change.map(|c| c.path.clone()))); }
            }
            if let Some((hash, path)) = picked {
                match app.git.history.base.take() {
                    Some(base) if base != hash => compare(app, base, hash),
                    _ => open_commit(app, hash, path),
                }
            }
        });
    });
    egui::CentralPanel::default().frame(Frame::new().inner_margin(Margin { left: 10, right: 0, top: 4, bottom: 0 })).show(ui, |ui| {
        let Some(view) = app.git.history.view.clone() else { return widgets::empty_state(ui, Icon::History, "No commit selected", "Select a commit to see its files. Use “Compare from here” to compare two commits.") };
        ui.add(egui::Label::new(theme::semibold(&view.title).size(14.0)).wrap());
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&view.detail).size(11.5).color(p.dim));
            if app.git.history.of.is_none() && widgets::ghost(ui, "Compare from here").clicked() { app.git.history.base = Some(view.to.clone()); }
        });
        if !view.body.is_empty() {
            egui::ScrollArea::vertical().id_salt("git-body").max_height(60.0).show(ui, |ui| widgets::hint(ui, &view.body));
        }
        if view.files.is_empty() { return widgets::hint(ui, "No files differ."); }
        let list = (view.files.len() as f32 * theme::ROW).min((ui.available_height() * 0.3).max(theme::ROW));
        egui::ScrollArea::vertical().id_salt("git-commit-files").max_height(list).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (i, (change, name)) in view.files.iter().enumerate() {
                let (rect, r) = widgets::row(ui, theme::ROW, i == app.git.history.selected);
                status_letter(ui, rect, change.status);
                widgets::paint_text(ui.painter(), egui::pos2(rect.left() + 22.0, rect.center().y), rect.width() - 26.0, name, theme::ui_font(12.5), p.text);
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
                if r.on_hover_text(&change.path).clicked() { select(app, i); }
            }
        });
        ui.allocate_space(vec2(0.0, 4.0));
        diff_view(ui, "git-history-diff", &app.git.history.diff);
    });
}

pub fn demo(app: &mut AppState) {
    let change = |status, path: &str| FileChange { status, path: path.into(), old_path: None };
    app.git.history.view = Some(Arc::new(View {
        title: "Add refund requests and tests".into(), detail: "Sam Rivera · 2026-12-30 16:12 · 9f3c2a1b".into(), body: "Covers full and partial refunds.".into(), from: "41be".into(), to: "9f3c2a1b77d04c0e9a10".into(),
        files: vec![(change('A', "collections/orders-api/payments/replace-refund.yaml"), "Replace refund  (Orders API / Payments)".into()), (change('M', "collections/orders-api/orders/list-orders.yaml"), "List orders  (Orders API / Orders)".into())],
    }));
    app.git.history.diff = Arc::new("@@ -0,0 +1,4 @@\n+id: r-refund\n+name: Replace refund\n+method: PUT\n+url: '{{base_url}}/v1/refunds/:id'\n".into());
}
