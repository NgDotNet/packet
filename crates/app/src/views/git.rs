//! Git for the workspace folder: status, staging, diff, commit, branches, pull/push, log.
mod diff;
mod guard;

pub use diff::{diff_view, unified};
pub use guard::{commit, known_secrets};
use crate::{state::{AppState, TabKind}, theme::{self, pal}, widgets::{self, Icon, Kind, confirm::Confirm}};
use packet_core::{Item, store::{Store, write_atomic}};
use packet_engine::git::{self, Commit, Status};
use eframe::egui::{self, Frame, Margin, RichText, Sense, Ui, vec2};
use std::{path::{Path, PathBuf}, sync::Arc};

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Tab { #[default] Changes, History }

#[derive(Default)]
pub struct Snapshot {
    /// The workspace folder itself is a repository (not just inside one).
    pub repo: bool,
    pub inside_other: bool,
    pub status: Status,
    pub log: Vec<Commit>,
    pub branches: Vec<String>,
    pub remote: String,
    /// Ignore rules the repository lacks, and ignored-by-policy files that are tracked anyway.
    pub missing: Vec<&'static str>,
    pub tracked_private: Vec<&'static str>,
}

#[derive(Default)]
pub struct State {
    pub snap: Option<Arc<Snapshot>>,
    pub busy: Option<String>,
    pub error: Option<String>,
    pub tab: Tab,
    /// (path, staged side)
    pub selected: Option<(String, bool)>,
    pub diff: Arc<String>,
    diff_generation: u64,
    pub message: String,
    pub new_branch: String,
    pub remote_url: String,
    seen_frame: u64,
    refresh_generation: u64,
}

/// Files that hold secrets or machine-local state and must never be committed.
pub const IGNORED: [&str; 10] = ["cookies.json", "history.jsonl", "vault.json", "vault_ui.json", "ui_state.json", "data_ui.json", "trash/", "versions/", "*.corrupt", "*.tmp"];

pub fn ensure_gitignore(dir: &Path) -> anyhow::Result<()> {
    let path = dir.join(".gitignore");
    let mut text = std::fs::read_to_string(&path).unwrap_or_default();
    let missing = missing_rules(&text);
    if missing.is_empty() { return Ok(()); }
    if !text.is_empty() && !text.ends_with('\n') { text.push('\n'); }
    text.push_str("# Packet: secrets and local state\n");
    for m in missing { text.push_str(m); text.push('\n'); }
    write_atomic(&path, text.as_bytes())
}

fn missing_rules(gitignore: &str) -> Vec<&'static str> {
    IGNORED.into_iter().filter(|r| !gitignore.lines().any(|l| l.trim().trim_start_matches('/') == *r)).collect()
}

async fn snapshot(dir: PathBuf) -> anyhow::Result<Snapshot> {
    let mut s = Snapshot::default();
    let Some(status) = git::status(&dir).await? else { return Ok(s) };
    if !dir.join(".git").exists() { s.inside_other = true; return Ok(s); }
    s.repo = true;
    s.status = status;
    s.log = git::log(&dir, 100).await?;
    s.branches = git::run(&dir, &["branch", "--format=%(refname:short)"]).await?.lines().map(str::to_owned).filter(|l| !l.starts_with('(')).collect();
    s.remote = git::run(&dir, &["remote", "-v"]).await?.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or_default().to_owned();
    s.missing = missing_rules(&std::fs::read_to_string(dir.join(".gitignore")).unwrap_or_default());
    for file in ["cookies.json", "history.jsonl", "vault.json", "ui_state.json"] {
        if git::run(&dir, &["show", &format!(":{file}")]).await.is_ok() { s.tracked_private.push(file); }
    }
    Ok(s)
}

pub fn refresh(app: &mut AppState) {
    let dir = app.store.root.clone();
    // A slower, older snapshot must not replace a newer one.
    app.git.refresh_generation += 1;
    let generation = app.git.refresh_generation;
    app.bg.spawn(snapshot(dir), move |app, r| if generation == app.git.refresh_generation { match r {
        Ok(s) => {
            if let Some((path, staged)) = app.git.selected.clone() {
                if s.status.changes.iter().any(|(code, p)| p == &path && side(code, staged)) { load_diff(app, path, staged, &s.status); }
                else { app.git.selected = None; app.git.diff = Default::default(); }
            }
            app.git.snap = Some(Arc::new(s));
        }
        Err(e) => { app.git.error = Some(format!("{e:#}")); app.git.snap = Some(Default::default()); }
    } });
}

fn side(code: &str, staged: bool) -> bool {
    let mut c = code.chars();
    let (x, y) = (c.next().unwrap_or(' '), c.next().unwrap_or(' '));
    if staged { x != ' ' && x != '?' } else { y != ' ' }
}

/// Runs git commands in order, then refreshes. `reload` re-reads the workspace after commands that rewrite files.
pub fn op(app: &mut AppState, label: &str, reload: bool, commands: Vec<Vec<String>>, then: impl FnOnce(&mut AppState, Result<(), String>) + Send + 'static) {
    if app.git.busy.is_some() { return app.toasts.info("Another git operation is still running"); }
    app.git.busy = Some(label.into());
    app.git.error = None;
    let dir = app.store.root.clone();
    app.bg.spawn(async move {
        for c in &commands {
            let args: Vec<&str> = c.iter().map(String::as_str).collect();
            git::run(&dir, &args).await.map_err(|e| format!("{e:#}"))?;
        }
        Ok(())
    }, move |app, r: Result<(), String>| {
        app.git.busy = None;
        if let Err(e) = &r { app.git.error = Some(e.clone()); }
        if reload { reload_workspace(app); }
        refresh(app);
        then(app, r);
    });
}

fn args(a: &[&str]) -> Vec<String> { a.iter().map(|s| s.to_string()).collect() }
/// Stops git from treating characters in file names as glob patterns.
fn literal(path: &str) -> String { format!(":(literal){path}") }

pub fn init(app: &mut AppState) {
    if let Err(e) = ensure_gitignore(&app.store.root) { return app.toasts.error(format!("Could not write .gitignore: {e}")); }
    // An initial commit gives HEAD, which unstaging and discarding rely on.
    op(app, "Creating repository", false, vec![args(&["init"]), args(&["add", "--", ".gitignore"]), args(&["commit", "-m", "Initial commit"])], |app, r| {
        if r.is_ok() { app.toasts.success("Repository created; cookies, history and vault files are ignored"); }
        else if let Some(e) = &mut app.git.error && (e.contains("identity") || e.contains("user.email")) {
            e.push_str("\nSet your name once in a terminal: git config --global user.name \"You\" and user.email \"you@example.com\".");
        }
    });
}

pub fn stage(app: &mut AppState, path: &str) { op(app, "Staging", false, vec![args(&["add", "-A", "--", &literal(path)])], |_, _| {}); }
pub fn unstage(app: &mut AppState, path: &str) { op(app, "Unstaging", false, vec![args(&["restore", "--staged", "--", &literal(path)])], |_, _| {}); }
pub fn stage_all(app: &mut AppState) { op(app, "Staging", false, vec![args(&["add", "-A"])], |_, _| {}); }

fn discard(app: &mut AppState, code: &str, path: &str) {
    let untracked = code == "??";
    let path = path.to_owned();
    let body = if untracked { format!("“{path}” is not tracked by git. It will be deleted and cannot be recovered.") } else { format!("Unstaged changes in “{path}” will be lost.") };
    app.confirm = Some(Confirm::new("Discard changes?", body, "Discard", move |app| {
        if untracked {
            let full = app.store.root.join(&path);
            let r = if full.is_dir() { std::fs::remove_dir_all(full) } else { std::fs::remove_file(full) };
            if let Err(e) = r { app.toasts.error(format!("Not deleted: {e}")); }
            reload_workspace(app);
            refresh(app);
        } else {
            op(app, "Discarding", true, vec![args(&["restore", "--", &literal(&path)])], |_, _| {});
        }
    }).danger());
}

pub fn load_diff(app: &mut AppState, path: String, staged: bool, status: &Status) {
    let untracked = status.changes.iter().any(|(c, p)| p == &path && c == "??");
    app.git.selected = Some((path.clone(), staged));
    app.git.diff_generation += 1;
    let generation = app.git.diff_generation;
    let dir = app.store.root.clone();
    app.bg.spawn(async move {
        if untracked { return Ok(diff::untracked(&dir.join(&path))); }
        let mut a = vec!["diff", "--no-color", "--no-ext-diff", "--no-textconv"];
        if staged { a.push("--cached"); }
        let spec = literal(&path);
        a.extend(["--", spec.as_str()]);
        git::run(&dir, &a).await.map_err(|e| format!("{e:#}"))
    }, move |app, r| {
        if app.git.diff_generation == generation { app.git.diff = Arc::new(r.unwrap_or_else(|e| e)); }
    });
}

/// Re-reads collections, environments and globals after git rewrote them. Unsaved tabs keep their edits.
pub fn reload_workspace(app: &mut AppState) {
    let Ok((_, ws)) = Store::open(&app.store.root) else { return app.toasts.error("The workspace could not be re-read") };
    app.ws.collections = ws.collections;
    app.ws.environments = ws.environments;
    app.ws.globals = ws.globals;
    if !app.ws.environments.iter().any(|e| Some(&e.id) == app.ws.active_env.as_ref()) { app.ws.active_env = None; }
    let collections = app.ws.collections.clone();
    let environments = app.ws.environments.clone();
    app.tabs.retain_mut(|t| {
        let dirty = t.dirty();
        match &mut t.kind {
            TabKind::Request(r) => {
                let Some(id) = r.saved.as_ref().map(|s| s.id.clone()) else { return true };
                let fresh = r.collection.as_ref().and_then(|c| collections.iter().find(|x| &x.id == c)).and_then(|c| match c.find(&id) { Some(Item::Request(x)) => Some((**x).clone()), _ => None });
                match fresh {
                    Some(f) => { if !dirty { r.draft = f.clone(); } r.saved = Some(f); true }
                    // Deleted on this branch: keep unsaved work as a new request.
                    None => { r.saved = None; r.collection = None; dirty }
                }
            }
            TabKind::Env(e) => {
                if dirty { return true; }
                match e.env.as_ref().and_then(|id| environments.iter().find(|x| &x.id == id)) {
                    Some(f) => { e.draft = f.clone(); e.saved = f.clone(); true }
                    None => false,
                }
            }
            TabKind::Container(_) => dirty,
            TabKind::Taken => true,
        }
    });
    app.active = app.active.min(app.tabs.len().saturating_sub(1));
}

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    // Refresh when the page becomes visible again.
    let frame = ui.ctx().cumulative_pass_nr();
    if frame > app.git.seen_frame + 2 || app.git.seen_frame == 0 { if app.persist || app.git.snap.is_none() { refresh(app); } }
    app.git.seen_frame = frame;
    let p = pal(ui.ctx());
    let Some(snap) = app.git.snap.clone() else {
        ui.centered_and_justified(|ui| { ui.spinner(); });
        return;
    };
    ui.horizontal(|ui| {
        widgets::title(ui, "Git");
        if snap.repo { header(ui, app, &snap); }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Refresh, "Refresh").clicked() { refresh(app); }
            if let Some(b) = &app.git.busy { ui.label(RichText::new(format!("{b}…")).color(p.dim)); ui.spinner(); }
        });
    });
    if let Some(e) = app.git.error.clone() {
        Frame::new().fill(theme::alpha(p.error, 22)).corner_radius(theme::RADIUS).inner_margin(10).show(ui, |ui| {
            ui.horizontal(|ui| {
                if widgets::icon_button(ui, Icon::Close, "Dismiss").clicked() { app.git.error = None; }
                egui::ScrollArea::vertical().max_height(90.0).show(ui, |ui| ui.add(egui::Label::new(RichText::new(e).color(p.error).monospace()).wrap().selectable(true)));
            });
        });
    }
    if !snap.repo {
        let note = if snap.inside_other { " This folder sits inside another repository; a separate one will be created for the workspace." } else { "" };
        widgets::empty_state(ui, Icon::Git, "Version this workspace with git", &format!("Collections and environments are plain JSON files, so they diff and merge well. Cookies, history and the vault are excluded automatically.{note}"));
        ui.add_space(14.0);
        ui.vertical_centered(|ui| {
            if widgets::button(ui, Kind::Primary, Some(Icon::Git), "Initialise repository").clicked() { init(app); }
            ui.add_space(6.0);
            ui.label(RichText::new(app.store.root.display().to_string()).monospace().size(11.0).color(p.faint));
        });
        return;
    }
    if !snap.missing.is_empty() || !snap.tracked_private.is_empty() {
        ui.horizontal_wrapped(|ui| {
            if !snap.missing.is_empty() {
                widgets::chip(ui, &format!(".gitignore lacks {}", snap.missing.join(", ")), p.warn);
                if widgets::secondary(ui, "Add rules").clicked() {
                    match ensure_gitignore(&app.store.root) { Ok(()) => refresh(app), Err(e) => app.toasts.error(format!("{e}")) }
                }
            }
            if !snap.tracked_private.is_empty() { widgets::chip(ui, &format!("Already tracked, may contain secrets: {}", snap.tracked_private.join(", ")), p.error); }
        });
    }
    ui.add_space(4.0);
    widgets::tabs(ui, &mut app.git.tab, &[(Tab::Changes, "Changes", if snap.status.changes.is_empty() { String::new() } else { snap.status.changes.len().to_string() }), (Tab::History, "History", String::new())]);
    match app.git.tab {
        Tab::Changes => changes(ui, app, &snap),
        Tab::History => history(ui, &snap),
    }
}

fn header(ui: &mut Ui, app: &mut AppState, snap: &Snapshot) {
    let p = pal(ui.ctx());
    ui.add_space(8.0);
    let current = snap.status.branch.clone();
    ui.menu_button(RichText::new(format!("{current} ⏷")).monospace(), |ui| {
        ui.set_min_width(280.0);
        for b in &snap.branches {
            ui.horizontal(|ui| {
                if ui.selectable_label(*b == current, b).clicked() && *b != current {
                    op(app, "Switching branch", true, vec![args(&["checkout", b])], |_, _| {});
                    ui.close();
                }
                if *b != current && widgets::icon_button_sized(ui, Icon::Trash, "Delete branch", 20.0, false).clicked() { delete_branch(app, b.clone()); ui.close(); }
            });
        }
        ui.separator();
        ui.horizontal(|ui| {
            widgets::input(ui, &mut app.git.new_branch, "new-branch", 180.0);
            if widgets::secondary(ui, "Create").clicked() {
                let name = app.git.new_branch.trim().to_owned();
                if name.is_empty() || name.starts_with('-') { app.toasts.error("Enter a branch name that does not start with '-'"); }
                else { app.git.new_branch.clear(); op(app, "Creating branch", false, vec![args(&["checkout", "-b", &name])], |_, _| {}); ui.close(); }
            }
        });
    });
    if snap.status.ahead > 0 { widgets::chip(ui, &format!("{} to push", snap.status.ahead), p.info); }
    if snap.status.behind > 0 { widgets::chip(ui, &format!("{} to pull", snap.status.behind), p.warn); }
    if snap.remote.is_empty() {
        ui.menu_button("Add remote ⏷", |ui| {
            widgets::input(ui, &mut app.git.remote_url, "git@host:team/api.git", 300.0);
            if widgets::secondary(ui, "Add as origin").clicked() {
                let url = app.git.remote_url.trim().to_owned();
                if url.is_empty() || url.starts_with('-') { app.toasts.error("Enter a remote URL"); }
                else { op(app, "Adding remote", false, vec![args(&["remote", "add", "origin", &url])], |_, _| {}); ui.close(); }
            }
        });
    } else {
        let idle = app.git.busy.is_none();
        ui.add_enabled_ui(idle, |ui| {
            if widgets::button(ui, Kind::Secondary, Some(Icon::Download), "Pull").on_hover_text("Fast-forward only, so JSON files are never left with conflict markers.").clicked() {
                op(app, "Pulling", true, vec![args(&["pull", "--ff-only"])], |app, r| if r.is_ok() { app.toasts.success("Pulled") });
            }
            if widgets::button(ui, Kind::Secondary, Some(Icon::Send), "Push").clicked() {
                op(app, "Pushing", false, vec![args(&["push", "-u", "origin", &current])], |app, r| if r.is_ok() { app.toasts.success("Pushed") });
            }
            if widgets::icon_button(ui, Icon::More, "Force push…").clicked() {
                let branch = current.clone();
                app.confirm = Some(Confirm::new("Force push?", format!("This overwrites “{branch}” on the remote. It is refused if the remote has commits you have not fetched."), "Force push", move |app| {
                    op(app, "Force pushing", false, vec![args(&["push", "--force-with-lease", "-u", "origin", &branch])], |app, r| if r.is_ok() { app.toasts.success("Pushed") });
                }).danger());
            }
        });
    }
}

fn delete_branch(app: &mut AppState, name: String) {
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

fn changes(ui: &mut Ui, app: &mut AppState, snap: &Snapshot) {
    let p = pal(ui.ctx());
    if snap.status.changes.is_empty() {
        return widgets::empty_state(ui, Icon::Check, "Nothing to commit", "The workspace matches the last commit. Edit a collection or environment and it shows up here.");
    }
    let width = if ui.available_width() < 900.0 { 280.0 } else { 360.0 };
    egui::Panel::left("git-files").resizable(true).default_size(width).size_range(230.0..=520.0).frame(Frame::new().inner_margin(Margin { left: 0, right: 10, top: 4, bottom: 0 })).show(ui, |ui| {
        ui.take_available_space();
        let staged_count = snap.status.changes.iter().filter(|(c, _)| side(c, true)).count();
        ui.add(egui::TextEdit::multiline(&mut app.git.message).hint_text("Commit message").desired_rows(3).desired_width(f32::INFINITY));
        ui.horizontal(|ui| {
            let ready = staged_count > 0 && !app.git.message.trim().is_empty() && app.git.busy.is_none();
            ui.add_enabled_ui(ready, |ui| {
                if widgets::button(ui, Kind::Primary, Some(Icon::Check), &format!("Commit {staged_count} file{}", if staged_count == 1 { "" } else { "s" })).clicked() { commit(app); }
            });
            if widgets::ghost(ui, "Stage all").clicked() { stage_all(app); }
        });
        ui.add_space(4.0);
        egui::ScrollArea::vertical().id_salt("changes").auto_shrink(false).show(ui, |ui| {
            for staged in [true, false] {
                let rows: Vec<&(String, String)> = snap.status.changes.iter().filter(|(c, _)| side(c, staged)).collect();
                if rows.is_empty() { continue; }
                widgets::caption(ui, if staged { "Staged" } else { "Changes" });
                for (code, path) in rows {
                    let on = app.git.selected.as_ref().is_some_and(|(s, st)| s == path && *st == staged);
                    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), theme::ROW), Sense::click());
                    if on { ui.painter().rect_filled(rect, theme::RADIUS_SMALL, theme::mix(p.bg, p.accent, 0.15)); }
                    else if ui.rect_contains_pointer(rect) { ui.painter().rect_filled(rect, theme::RADIUS_SMALL, p.hover); }
                    let letter = if code == "??" { 'N' } else { code.chars().nth(if staged { 0 } else { 1 }).unwrap_or(' ') };
                    let color = match letter { 'N' | 'A' => p.success, 'D' | 'U' => p.error, _ => p.warn };
                    ui.painter().text(egui::pos2(rect.left() + 10.0, rect.center().y), egui::Align2::CENTER_CENTER, letter, theme::mono(11.0), color);
                    let buttons = if staged { 28.0 } else { 56.0 };
                    widgets::paint_text(ui.painter(), egui::pos2(rect.left() + 22.0, rect.center().y), rect.width() - 30.0 - buttons, &label(app, path), theme::ui_font(12.5), p.text);
                    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, path));
                    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::right_to_left(egui::Align::Center)));
                    inner.spacing_mut().item_spacing.x = 2.0;
                    if staged {
                        if widgets::icon_button_sized(&mut inner, Icon::Close, "Unstage", 24.0, false).clicked() { unstage(app, path); }
                    } else {
                        if widgets::icon_button_sized(&mut inner, Icon::Plus, "Stage", 24.0, false).clicked() { stage(app, path); }
                        if widgets::icon_button_sized(&mut inner, Icon::Trash, "Discard changes", 24.0, false).clicked() { discard(app, code, path); }
                    }
                    if r.on_hover_text(path).clicked() { load_diff(app, path.clone(), staged, &snap.status); }
                }
                ui.add_space(8.0);
            }
        });
    });
    egui::CentralPanel::default().frame(Frame::new().inner_margin(Margin { left: 10, right: 0, top: 4, bottom: 0 })).show(ui, |ui| {
        let Some((path, _)) = &app.git.selected else { return widgets::empty_state(ui, Icon::Code, "No file selected", "Select a file to see what changed.") };
        ui.label(RichText::new(path).monospace().color(p.dim));
        diff_view(ui, "git-diff", &app.git.diff);
    });
}

/// Collection and environment files are named by id; show the human name too.
fn label(app: &AppState, path: &str) -> String {
    let stem = Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or_default();
    let name = if path.starts_with("collections/") { app.collection(stem).map(|c| c.name.clone()) }
        else if path.starts_with("environments/") { app.ws.environments.iter().find(|e| e.id == stem).map(|e| e.name.clone()) }
        else { None };
    match name { Some(n) => format!("{n}  ({})", path.split('/').next().unwrap_or_default()), None => path.to_owned() }
}

fn history(ui: &mut Ui, snap: &Snapshot) {
    let p = pal(ui.ctx());
    if snap.log.is_empty() { return widgets::empty_state(ui, Icon::History, "No commits yet", "Stage files and commit them to start a history."); }
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        for c in &snap.log {
            let (rect, r) = widgets::row(ui, 42.0, false);
            widgets::paint_text(ui.painter(), egui::pos2(rect.left() + 10.0, rect.top() + 13.0), rect.width() - 110.0, &c.subject, theme::ui_font(13.0), p.text);
            widgets::paint_text(ui.painter(), egui::pos2(rect.left() + 10.0, rect.top() + 30.0), rect.width() - 110.0, &format!("{} · {}", c.author, c.date.replace('T', " ").chars().take(16).collect::<String>()), theme::ui_font(11.0), p.dim);
            ui.painter().text(egui::pos2(rect.right() - 10.0, rect.center().y), egui::Align2::RIGHT_CENTER, c.hash.chars().take(8).collect::<String>(), theme::mono(11.0), p.faint);
            r.on_hover_text(&c.hash);
        }
    });
}

pub fn demo(app: &mut AppState) {
    let change = |c: &str, p: &str| (c.to_string(), p.to_string());
    let commit = |h: &str, s: &str, d: &str| Commit { hash: h.into(), author: "Sam Rivera".into(), date: d.into(), subject: s.into() };
    app.git.snap = Some(Arc::new(Snapshot {
        repo: true,
        status: Status { branch: "feature/refunds".into(), ahead: 2, behind: 0, changes: vec![change("M ", "collections/c-orders.json"), change("A ", "specs/orders.yaml"), change(" M", "environments/e-stage.json"), change("??", "packages/auth-helpers.js")] },
        log: vec![commit("9f3c2a1b77d0", "Add refund requests and tests", "2026-12-30T16:12:00+01:00"), commit("41be90cc12aa", "Document pagination parameters", "2026-12-28T09:40:00+01:00"), commit("0a11fe34b9c2", "Initial commit", "2026-12-20T11:02:00+01:00")],
        branches: vec!["main".into(), "feature/refunds".into()],
        remote: "git@example.com:acme/api-workspace.git".into(),
        ..Default::default()
    }));
    app.git.selected = Some(("collections/c-orders.json".into(), true));
    app.git.diff = Arc::new("diff --git a/collections/c-orders.json b/collections/c-orders.json\nindex 1b2c3d4..5e6f7a8 100644\n--- a/collections/c-orders.json\n+++ b/collections/c-orders.json\n@@ -12,7 +12,9 @@\n       \"name\": \"List orders\",\n       \"method\": \"GET\",\n-      \"url\": \"{{base_url}}/orders\",\n+      \"url\": \"{{base_url}}/v1/orders\",\n+      \"params\": [\n+        { \"key\": \"limit\", \"value\": \"20\" }\n       ],\n".into());
    app.git.message = "Version the orders endpoints".into();
}
