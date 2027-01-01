//! Git for the workspace folder: changes, history, branches, remotes, stashes and merge conflicts.
mod branches;
mod conflicts;
mod diff;
mod guard;
mod history;
mod names;
mod stash;
#[cfg(test)]
pub(crate) mod tests;

pub use conflicts::sidebar_notice;
pub use diff::{diff_view, unified};
pub use guard::{commit, known_secrets};
pub use history::open_request_history;
pub use names::ensure_gitignore;
use crate::{state::AppState, theme::{self, pal}, widgets::{self, Icon, Kind, confirm::Confirm}};
use packet_engine::git::{self, BranchTracking, Commit, MergeState, Outcome, Remote, Stash, Status};
use eframe::egui::{self, Frame, Margin, RichText, Sense, Ui, vec2};
use std::{collections::HashMap, future::Future, path::{Path, PathBuf}, sync::Arc};

#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum Tab { #[default] Changes, History, Branches, Stash, Conflicts }

#[derive(Default)]
pub struct Snapshot {
    /// What the folder's git settings would run; not empty means git was not run at all.
    pub untrusted: Vec<String>,
    /// The workspace folder itself is a repository (not just inside one).
    pub repo: bool,
    pub inside_other: bool,
    pub status: Status,
    pub log: Vec<Commit>,
    pub tracking: Vec<BranchTracking>,
    pub remote_branches: Vec<String>,
    pub remotes: Vec<Remote>,
    pub stashes: Vec<Stash>,
    pub merge: Option<MergeState>,
    pub conflicts: Vec<String>,
    /// Changed or conflicted path -> name read from the file.
    pub labels: HashMap<String, String>,
    /// Ignore rules the repository lacks, and private files that are tracked anyway.
    pub missing: Vec<&'static str>,
    pub tracked_private: Vec<String>,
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
    /// The user chose not to use git for this folder (until the next start).
    pub declined: bool,
    diff_generation: u64,
    pub message: String,
    pub new_branch: String,
    pub history: history::State,
    pub remote_form: branches::Form,
    pub stash: stash::State,
    pub conflict: conflicts::State,
    pub transfer: crate::views::dialogs::TransferState,
    seen_frame: u64,
    refresh_generation: u64,
}

async fn changes_of(dir: &Path) -> anyhow::Result<Vec<(String, String)>> {
    // Every new file on its own line, not collapsed into its folder.
    let out = git::run(dir, &["status", "--porcelain=v1", "-z", "--untracked-files=all"]).await?;
    let mut fields = out.split('\0').filter(|f| !f.is_empty());
    let mut list = vec![];
    while let Some(f) = fields.next() {
        let (Some(code), Some(path)) = (f.get(..2), f.get(3..)) else { continue };
        list.push((code.to_owned(), path.to_owned()));
        if code.contains(['R', 'C']) { fields.next(); }
    }
    Ok(list)
}

async fn snapshot(dir: PathBuf) -> anyhow::Result<Snapshot> {
    let mut s = Snapshot::default();
    if let Err(e) = git::check_trust(&dir).await { s.untrusted = e.commands; return Ok(s); }
    let Some(status) = git::status(&dir).await? else { return Ok(s) };
    if !dir.join(".git").exists() { s.inside_other = true; return Ok(s); }
    s.repo = true;
    s.status = status;
    s.status.changes = changes_of(&dir).await?;
    s.log = git::log(&dir, 200).await?;
    s.tracking = git::ahead_behind(&dir).await?;
    s.remote_branches = git::remote_branches(&dir).await?;
    s.remotes = git::remotes(&dir).await?;
    s.stashes = git::stash_list(&dir).await?;
    s.merge = git::merge_state(&dir).await?;
    s.conflicts = git::conflicts(&dir).await?;
    for (_, path) in &s.status.changes {
        // A deleted or conflicted file no longer says its name.
        let old = if dir.join(path).exists() && !s.conflicts.contains(path) { None } else { git::run(&dir, &["show", &format!("HEAD:{path}")]).await.ok() };
        s.labels.insert(path.clone(), names::label(&dir, path, old.as_deref()));
    }
    s.missing = names::missing_rules(&std::fs::read_to_string(dir.join(".gitignore")).unwrap_or_default());
    // Two commands for all of them: starting git is slow on Windows.
    const PRIVATE: [&str; 6] = [".env", "cookies.json", "history.jsonl", "vault.json", "ui_state.json", "backup"];
    let mut tracked = String::new();
    for query in [["ls-files", "-z", "--"].as_slice(), &["ls-tree", "-z", "--name-only", "HEAD", "--"]] {
        // `ls-tree` fails before the first commit.
        if let Ok(out) = git::run(&dir, &[query, &PRIVATE].concat()).await { tracked.push_str(&out); tracked.push('\0'); }
    }
    for file in PRIVATE {
        if tracked.split('\0').any(|t| t == file || t.strip_prefix(file).is_some_and(|r| r.starts_with('/'))) { s.tracked_private.push(file.into()); }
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
            if app.git.tab == Tab::Conflicts && s.merge.is_none() && s.conflicts.is_empty() { app.git.tab = Tab::Changes; }
            app.git.stash.retain(&s.stashes);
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

/// Runs an engine operation off the UI thread, then refreshes. `reload` re-reads the workspace,
/// for operations that may rewrite files (also when they fail half way).
fn task<T: Send + 'static>(app: &mut AppState, label: &str, reload: bool, work: impl Future<Output = anyhow::Result<T>> + Send + 'static, then: impl FnOnce(&mut AppState, Result<T, String>) + Send + 'static) {
    if app.git.busy.is_some() { return app.toasts.info("Another git operation is still running"); }
    app.git.busy = Some(label.into());
    app.git.error = None;
    app.bg.spawn(async move { work.await.map_err(|e| format!("{e:#}")) }, move |app, r| {
        app.git.busy = None;
        if let Err(e) = &r { app.git.error = Some(e.clone()); }
        if reload { reload_workspace(app); }
        refresh(app);
        then(app, r);
    });
}

/// Runs git commands in order, then refreshes.
pub fn op(app: &mut AppState, label: &str, reload: bool, commands: Vec<Vec<String>>, then: impl FnOnce(&mut AppState, Result<(), String>) + Send + 'static) {
    let dir = app.store.root.clone();
    task(app, label, reload, async move {
        for c in &commands {
            let args: Vec<&str> = c.iter().map(String::as_str).collect();
            git::run(&dir, &args).await?;
        }
        Ok(())
    }, then);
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

/// Brings the app in line with what git wrote, through the store. Nothing is ever converted: files of
/// the old one-file-per-collection layout are left unread and the screen stays as it is.
pub fn reload_workspace(app: &mut AppState) {
    if crate::state::workspace::needs_conversion(&app.store.root) {
        app.git.error = Some("These files use the old one-file-per-collection layout. Packet has not read or converted them; what is on screen is unchanged. Switch back to your branch, or close and reopen the workspace to decide about converting.".into());
        return;
    }
    app.sync_outside();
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
    if !snap.untrusted.is_empty() { return untrusted(ui, app, &snap.untrusted); }
    if !snap.repo {
        let note = if snap.inside_other { " This folder sits inside another repository; a separate one will be created for the workspace." } else { "" };
        widgets::empty_state(ui, Icon::Git, "Version this workspace with git", &format!("Every request is its own text file, so changes are easy to review and merge. Passwords marked secret, .env files, cookies, history and the vault stay out of the repository.{note}"));
        ui.add_space(14.0);
        ui.vertical_centered(|ui| {
            ui.allocate_ui(vec2(420.0, 34.0), |ui| ui.horizontal(|ui| {
                if widgets::button(ui, Kind::Primary, Some(Icon::Git), "Initialise repository").clicked() { init(app); }
                if widgets::button(ui, Kind::Secondary, Some(Icon::Download), "Clone a repository…").clicked() { crate::views::dialogs::open_git_import(app); }
            }));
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
    let merging = snap.merge.is_some() || !snap.conflicts.is_empty();
    if merging && app.git.tab != Tab::Conflicts {
        ui.horizontal_wrapped(|ui| {
            widgets::chip(ui, &conflicts::headline(&snap), p.warn);
            if widgets::secondary(ui, "Resolve conflicts").clicked() { app.git.tab = Tab::Conflicts; }
        });
    }
    ui.add_space(4.0);
    let count = |n: usize| if n == 0 { String::new() } else { n.to_string() };
    let changed = snap.status.changes.iter().filter(|(_, path)| !snap.conflicts.contains(path)).count();
    let mut tabs = vec![(Tab::Changes, "Changes", count(changed)), (Tab::History, "History", String::new()), (Tab::Branches, "Branches", String::new()), (Tab::Stash, "Stashes", count(snap.stashes.len()))];
    if merging { tabs.push((Tab::Conflicts, "Conflicts", count(snap.conflicts.len()))); }
    widgets::tabs(ui, &mut app.git.tab, &tabs);
    match app.git.tab {
        Tab::Changes => changes(ui, app, &snap),
        Tab::History => history::ui(ui, app, &snap),
        Tab::Branches => branches::ui(ui, app, &snap),
        Tab::Stash => stash::ui(ui, app, &snap),
        Tab::Conflicts => conflicts::ui(ui, app, &snap),
    }
}

/// Asked before git runs in a folder that brings its own programs.
fn untrusted(ui: &mut Ui, app: &mut AppState, commands: &[String]) {
    let p = pal(ui.ctx());
    if app.git.declined {
        widgets::empty_state(ui, Icon::Git, "Git is off for this folder", "Your requests work as usual. Nothing from the folder's git settings is run.");
        ui.add_space(14.0);
        ui.vertical_centered(|ui| if widgets::secondary(ui, "Review the settings").clicked() { app.git.declined = false; });
        return;
    }
    ui.add_space(8.0);
    ui.label(theme::semibold("This folder wants to run programs when git is used").size(15.0));
    ui.add(egui::Label::new(RichText::new("Its git settings came with the folder. Trust it only if you know where it came from and expect the items below. Packet asks again if they change.").color(p.dim)).wrap());
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if widgets::button(ui, Kind::Primary, None, "Open without Git").clicked() { app.git.declined = true; }
        if widgets::button(ui, Kind::Danger, None, "Trust this repository").clicked() { trust(app, commands.to_vec()); }
    });
    ui.add_space(8.0);
    egui::ScrollArea::vertical().id_salt("git-untrusted").auto_shrink([false, true]).show(ui, |ui| {
        for c in commands { widgets::card(ui, |ui| { ui.set_width(ui.available_width().min(820.0)); ui.add(egui::Label::new(c).wrap().selectable(true)); }); }
    });
}

pub fn trust(app: &mut AppState, shown: Vec<String>) {
    let dir = app.store.root.clone();
    task(app, "Saving your choice", false, async move { git::trust(&dir, &shown).await }, |_, _| {});
}

/// The remote push and pull use: `origin`, or the only other one.
fn main_remote(snap: &Snapshot) -> Option<&str> {
    snap.remotes.iter().find(|r| r.name == "origin").or_else(|| snap.remotes.first()).map(|r| r.name.as_str())
}

pub fn fetch(app: &mut AppState) {
    let dir = app.store.root.clone();
    task(app, "Fetching", false, async move { git::fetch(&dir, None).await }, |app, r| if r.is_ok() { app.toasts.success("Fetched") });
}

/// Fast-forwards; when both sides have new commits the user chooses whether to merge.
pub fn pull(app: &mut AppState, merge: bool) {
    let dir = app.store.root.clone();
    task(app, "Pulling", true, async move { git::pull(&dir, merge).await }, move |app, r| match r {
        Ok(Outcome::UpToDate) => app.toasts.success("Already up to date"),
        Ok(Outcome::Done) => app.toasts.success("Pulled"),
        Ok(Outcome::Conflicts(files)) => {
            app.git.tab = Tab::Conflicts;
            app.toasts.info(format!("{} file(s) changed on both sides and need your decision", files.len()));
        }
        Err(e) if !merge && (e.contains("fast-forward") || e.contains("diverg")) => {
            app.git.error = None;
            app.confirm = Some(Confirm::new("Merge the remote changes?", "Both you and the remote have new commits. Merging combines them; if the same file changed on both sides you choose which version to keep.", "Merge", |app| pull(app, true)));
        }
        Err(_) => {}
    });
}

fn push(app: &mut AppState, remote: &str, branch: &str, force: bool) {
    let mut a = args(&["push", "-u"]);
    if force { a.push("--force-with-lease".into()); }
    a.extend([remote.to_owned(), branch.to_owned()]);
    op(app, "Pushing", false, vec![a], |app, r| if r.is_ok() { app.toasts.success("Pushed") });
}

fn header(ui: &mut Ui, app: &mut AppState, snap: &Snapshot) {
    let p = pal(ui.ctx());
    ui.add_space(8.0);
    let current = snap.status.branch.clone();
    let short: String = if current.chars().count() > 28 { format!("{}…", current.chars().take(27).collect::<String>()) } else { current.clone() };
    ui.menu_button(RichText::new(format!("{short} ⏷")).monospace(), |ui| {
        ui.set_min_width(280.0);
        for b in &snap.tracking {
            if ui.selectable_label(b.current, &b.name).clicked() && !b.current { branches::switch(app, b.name.clone()); ui.close(); }
        }
        ui.separator();
        ui.horizontal(|ui| {
            widgets::input(ui, &mut app.git.new_branch, "new-branch", 180.0);
            if widgets::secondary(ui, "Create").clicked() { branches::create(app); ui.close(); }
        });
    });
    if snap.status.ahead > 0 { widgets::chip(ui, &format!("{} to push", snap.status.ahead), p.info); }
    if snap.status.behind > 0 { widgets::chip(ui, &format!("{} to pull", snap.status.behind), p.warn); }
    let idle = app.git.busy.is_none();
    let Some(remote) = main_remote(snap).map(str::to_owned) else {
        if widgets::secondary(ui, "Add a remote").clicked() { app.git.tab = Tab::Branches; }
        return;
    };
    ui.add_enabled_ui(idle, |ui| {
        if widgets::ghost(ui, "Fetch").on_hover_text("Look for new commits without changing your files").clicked() { fetch(app); }
        if widgets::button(ui, Kind::Secondary, Some(Icon::Download), "Pull").clicked() { pull(app, false); }
        if widgets::button(ui, Kind::Secondary, Some(Icon::Send), "Push").clicked() { push(app, &remote, &current, false); }
        let more = widgets::icon_button(ui, Icon::More, "More");
        egui::Popup::menu(&more).show(|ui| {
            if ui.button("Pull and merge").clicked() { pull(app, true); ui.close(); }
            if ui.button("Force push…").clicked() {
                let (remote, branch) = (remote.clone(), current.clone());
                app.confirm = Some(Confirm::new("Force push?", format!("This overwrites “{branch}” on the remote. It is refused if the remote has commits you have not fetched."), "Force push", move |app| push(app, &remote, &branch, true)).danger());
                ui.close();
            }
        });
    });
}

pub fn unstage_all(app: &mut AppState) {
    let dir = app.store.root.clone();
    task(app, "Unstaging", false, async move { git::unstage_all(&dir).await }, |_, _| {});
}

fn changes(ui: &mut Ui, app: &mut AppState, snap: &Snapshot) {
    let p = pal(ui.ctx());
    let listed: Vec<&(String, String)> = snap.status.changes.iter().filter(|(_, path)| !snap.conflicts.contains(path)).collect();
    if listed.is_empty() {
        return widgets::empty_state(ui, Icon::Check, "Nothing to commit", "The workspace matches the last commit. Edit a request or environment and it shows up here.");
    }
    let width = if ui.available_width() < 900.0 { 320.0 } else { 400.0 };
    egui::Panel::left("git-files").resizable(true).default_size(width).size_range(250.0..=560.0).frame(Frame::new().inner_margin(Margin { left: 0, right: 10, top: 4, bottom: 0 })).show(ui, |ui| {
        ui.take_available_space();
        let staged_count = listed.iter().filter(|(c, _)| side(c, true)).count();
        ui.add(egui::TextEdit::multiline(&mut app.git.message).hint_text("Commit message").desired_rows(3).desired_width(f32::INFINITY));
        ui.horizontal_wrapped(|ui| {
            let ready = staged_count > 0 && snap.merge.is_none() && !app.git.message.trim().is_empty() && app.git.busy.is_none();
            ui.add_enabled_ui(ready, |ui| {
                if widgets::button(ui, Kind::Primary, Some(Icon::Check), &format!("Commit {staged_count} file{}", if staged_count == 1 { "" } else { "s" })).clicked() { commit(app); }
            });
            if widgets::ghost(ui, "Stage all").clicked() { stage_all(app); }
            if staged_count > 0 && snap.merge.is_none() && widgets::ghost(ui, "Unstage all").clicked() { unstage_all(app); }
        });
        if snap.merge.is_some() { widgets::hint(ui, "Finish the merge on the Conflicts tab."); }
        ui.add_space(4.0);
        egui::ScrollArea::vertical().id_salt("changes").auto_shrink(false).show(ui, |ui| {
            for staged in [true, false] {
                let rows: Vec<&&(String, String)> = listed.iter().filter(|(c, _)| side(c, staged)).collect();
                if rows.is_empty() { continue; }
                widgets::caption(ui, if staged { "Staged" } else { "Changes" });
                for (code, path) in rows.into_iter().map(|r| &**r) {
                    let on = app.git.selected.as_ref().is_some_and(|(s, st)| s == path && *st == staged);
                    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), theme::ROW), Sense::click());
                    if on { ui.painter().rect_filled(rect, theme::RADIUS_SMALL, theme::mix(p.bg, p.accent, 0.15)); }
                    else if ui.rect_contains_pointer(rect) { ui.painter().rect_filled(rect, theme::RADIUS_SMALL, p.hover); }
                    let letter = if code == "??" { 'N' } else { code.chars().nth(if staged { 0 } else { 1 }).unwrap_or(' ') };
                    status_letter(ui, rect, letter);
                    let buttons = if staged { 28.0 } else { 56.0 };
                    let name = snap.labels.get(path).map_or(path.as_str(), String::as_str);
                    widgets::paint_text(ui.painter(), egui::pos2(rect.left() + 22.0, rect.center().y), rect.width() - 30.0 - buttons, name, theme::ui_font(12.5), p.text);
                    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, name));
                    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::right_to_left(egui::Align::Center)));
                    inner.spacing_mut().item_spacing.x = 2.0;
                    if staged {
                        if widgets::icon_button_sized(&mut inner, Icon::Close, "Unstage", 24.0, false).clicked() { unstage(app, path); }
                    } else {
                        if widgets::icon_button_sized(&mut inner, Icon::Plus, "Stage", 24.0, false).clicked() { stage(app, path); }
                        if widgets::icon_button_sized(&mut inner, Icon::Trash, "Discard changes", 24.0, false).clicked() { discard(app, code, path); }
                    }
                    if r.on_hover_text(format!("{name}\n{path}")).clicked() { load_diff(app, path.clone(), staged, &snap.status); }
                }
                ui.add_space(8.0);
            }
        });
    });
    egui::CentralPanel::default().frame(Frame::new().inner_margin(Margin { left: 10, right: 0, top: 4, bottom: 0 })).show(ui, |ui| {
        let Some((path, _)) = &app.git.selected else { return widgets::empty_state(ui, Icon::Code, "No file selected", "Select a file to see what changed.") };
        if let Some(name) = snap.labels.get(path) { ui.label(theme::semibold(name)); }
        ui.label(RichText::new(path).monospace().size(11.0).color(p.dim));
        diff_view(ui, "git-diff", &app.git.diff);
    });
}

/// The one-letter change marker at the left of a file row.
fn status_letter(ui: &Ui, rect: egui::Rect, letter: char) {
    let p = pal(ui.ctx());
    let color = match letter { 'N' | 'A' => p.success, 'D' | 'U' => p.error, _ => p.warn };
    ui.painter().text(egui::pos2(rect.left() + 10.0, rect.center().y), egui::Align2::CENTER_CENTER, letter, theme::mono(11.0), color);
}

pub fn demo(app: &mut AppState) { demo_tab(app, Tab::Changes) }

pub fn demo_tab(app: &mut AppState, tab: Tab) {
    let change = |c: &str, p: &str| (c.to_string(), p.to_string());
    let commit = |h: &str, s: &str, d: &str| Commit { hash: h.into(), author: "Sam Rivera".into(), date: d.into(), subject: s.into() };
    let file = "collections/orders-api/orders/list-orders.yaml";
    let mut snap = Snapshot {
        repo: true,
        status: Status { branch: "feature/refunds".into(), ahead: 2, behind: 1, changes: vec![change("M ", file), change("A ", "collections/orders-api/payments/replace-refund.yaml"), change(" M", "environments/staging.yaml"), change("??", "packages/auth-helpers.js")] },
        log: vec![commit("9f3c2a1b77d04c0e9a10", "Add refund requests and tests", "2026-12-30T16:12:00+01:00"), commit("41be90cc12aa7b3f0d55", "Document pagination parameters", "2026-12-28T09:40:00+01:00"), commit("0a11fe34b9c2d8e1f4a7", "Initial commit", "2026-12-20T11:02:00+01:00")],
        tracking: vec![BranchTracking { name: "feature/refunds".into(), upstream: Some("origin/feature/refunds".into()), ahead: 2, behind: 1, current: true, gone: false }, BranchTracking { name: "main".into(), upstream: Some("origin/main".into()), ..Default::default() }],
        remote_branches: vec!["origin/main".into(), "origin/feature/refunds".into(), "origin/feature/webhooks".into()],
        remotes: vec![Remote { name: "origin".into(), url: "https://sam:token@git.example.com/acme/api-workspace.git".into() }],
        stashes: vec![Stash { index: 0, hash: "5c0d".into(), date: "2026-12-31T18:02:00+01:00".into(), message: "On feature/refunds: half-done webhook tests".into() }],
        labels: [(file, "List orders  (Orders API / Orders)"), ("collections/orders-api/payments/replace-refund.yaml", "Replace refund  (Orders API / Payments)"), ("environments/staging.yaml", "Staging  (environment)")].into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
        ..Default::default()
    };
    if tab == Tab::Conflicts {
        snap.merge = Some(MergeState::Merge);
        snap.conflicts = vec![file.into(), "environments/staging.yaml".into()];
    }
    app.git.snap = Some(Arc::new(snap));
    app.git.tab = tab;
    app.git.selected = Some((file.into(), true));
    app.git.diff = Arc::new(format!("diff --git a/{file} b/{file}\nindex 1b2c3d4..5e6f7a8 100644\n--- a/{file}\n+++ b/{file}\n@@ -1,6 +1,9 @@\n id: r-list\n name: List orders\n method: GET\n-url: '{{{{base_url}}}}/orders'\n+url: '{{{{base_url}}}}/v1/orders'\n+params:\n+- key: limit\n+  value: '20'\n"));
    app.git.message = "Version the orders endpoints".into();
    history::demo(app);
    stash::demo(app);
    if tab == Tab::Conflicts { conflicts::demo(app); }
}

pub fn demo_trust(app: &mut AppState) {
    app.git.snap = Some(Arc::new(Snapshot { untrusted: vec!["File filter “lfs” runs `git-lfs clean -- %f` when files are read, staged or checked out".into(), "Setting core.sshcommand runs `ssh -i ./deploy_key` when connecting over SSH".into(), "Hook script “pre-commit” (.git/hooks/pre-commit)".into()], ..Default::default() }));
}
