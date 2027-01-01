//! Files changed on both sides of a merge: compare, choose or edit, then finish or abort.
use super::{AppState, Snapshot, Tab, guard, names, refresh, task};
use crate::{state::Section, theme::{self, pal}, widgets::{self, Icon, Kind, confirm::Confirm}};
use packet_engine::git::{self, MergeState, Outcome, Resolution};
use eframe::egui::{self, Frame, Margin, RichText, Ui};
use similar::{ChangeTag, TextDiff};
use std::{path::PathBuf, sync::Arc};

/// The two versions and their common ancestor; `None` means that side does not have the file.
#[derive(Default)]
pub struct Texts { pub base: Option<String>, pub ours: Option<String>, pub theirs: Option<String> }

#[derive(Default)]
pub struct State {
    pub path: Option<String>,
    pub texts: Option<Arc<Texts>>,
    pub show_base: bool,
    /// The result being edited by hand.
    pub result: Option<String>,
    pub problem: Option<String>,
    pub message: String,
    /// Files with conflict markers among the ones the store could not load.
    notice: (Vec<PathBuf>, usize),
}

pub fn headline(snap: &Snapshot) -> String {
    let what = match snap.merge { Some(MergeState::Rebase) => "A rebase", Some(MergeState::CherryPick) => "A cherry-pick", Some(MergeState::Revert) => "A revert", Some(MergeState::Merge) => "A merge", None => "A stash" };
    match snap.conflicts.len() { 0 => format!("{what} is waiting to be finished"), 1 => format!("{what} stopped: 1 file needs your decision"), n => format!("{what} stopped: {n} files need your decision") }
}

/// A result must load the way Packet loads it, or the request would silently disappear.
pub fn check(path: &str, content: &[u8]) -> Result<(), String> {
    let text = std::str::from_utf8(content).map_err(|_| "the file is not text".to_owned())?;
    if names::has_markers(text) { return Err("conflict markers (<<<<<<<, =======, >>>>>>>) are still in the text".into()); }
    let parts: Vec<&str> = path.split('/').collect();
    let file = *parts.last().unwrap_or(&path);
    let top = parts[0];
    if matches!(top, "collections" | "environments") && file.ends_with(".yaml") {
        use packet_core::*;
        let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(text).map_err(|e| format!("not valid YAML: {e}"))?;
        for key in ["id", "name"] {
            if value.get(key).and_then(serde_yaml_ng::Value::as_str).is_none() { return Err(format!("`{key}` is missing")); }
        }
        let environment = top == "environments" || (parts.len() == 4 && parts[2] == "environments");
        let parsed = if environment { serde_yaml_ng::from_value::<Environment>(value).map(drop) }
            else if file == "collection.yaml" { serde_yaml_ng::from_value::<Collection>(value).map(drop) }
            else if file == "folder.yaml" { serde_yaml_ng::from_value::<Folder>(value).map(drop) }
            else { serde_yaml_ng::from_value::<Request>(value).map(drop) };
        return parsed.map_err(|e| format!("Packet cannot read it: {e}"));
    }
    if file.ends_with(".json") { serde_json::from_str::<serde_json::Value>(text).map_err(|e| format!("not valid JSON: {e}"))?; }
    Ok(())
}

pub fn open(app: &mut AppState, path: String) {
    let c = &mut app.git.conflict;
    c.path = Some(path.clone());
    c.texts = None;
    c.result = None;
    c.problem = None;
    let dir = app.store.root.clone();
    let file = path.clone();
    app.bg.spawn(async move { git::conflict_sides(&dir, &file).await.map_err(|e| format!("{e:#}")) }, move |app, r| {
        if app.git.conflict.path.as_ref() != Some(&path) { return; }
        match r {
            Ok(s) => {
                let text = |b: Option<Vec<u8>>| b.map(|b| String::from_utf8_lossy(&b).into_owned());
                app.git.conflict.texts = Some(Arc::new(Texts { base: text(s.base), ours: text(s.ours), theirs: text(s.theirs) }));
            }
            Err(e) => app.git.error = Some(e),
        }
    });
}

/// Starts editing from the file as git left it, markers included.
pub fn edit(app: &mut AppState) {
    let Some(path) = &app.git.conflict.path else { return };
    let text = std::fs::read_to_string(app.store.root.join(path)).ok()
        .or_else(|| app.git.conflict.texts.as_ref().and_then(|t| t.ours.clone().or_else(|| t.theirs.clone())));
    app.git.conflict.result = Some(text.unwrap_or_default());
    app.git.conflict.problem = None;
}

/// Settles the open file, after checking that what would be written still loads.
pub fn resolve(app: &mut AppState, resolution: Resolution) {
    let Some(path) = app.git.conflict.path.clone() else { return };
    let Some(texts) = app.git.conflict.texts.clone() else { return };
    let content = match &resolution {
        Resolution::Content(c) => Some(c.clone()),
        Resolution::Ours => texts.ours.clone().map(String::into_bytes),
        Resolution::Theirs => texts.theirs.clone().map(String::into_bytes),
    };
    if let Some(c) = &content && let Err(e) = check(&path, c) {
        app.git.conflict.problem = Some(format!("Not accepted: {e}."));
        return;
    }
    let dir = app.store.root.clone();
    task(app, "Resolving", true, async move { git::resolve(&dir, &path, resolution).await }, |app, r| if r.is_ok() {
        app.git.conflict.path = None;
        app.git.conflict.texts = None;
        app.git.conflict.result = None;
        app.git.conflict.problem = None;
    });
}

pub fn finish(app: &mut AppState) {
    let message = app.git.conflict.message.trim().to_owned();
    guard::checked(app, move |app| {
        let dir = app.store.root.clone();
        task(app, "Finishing", true, async move { git::continue_merge(&dir, &message).await }, |app, r| match r {
            Ok(Outcome::Conflicts(files)) => app.toasts.info(format!("{} more file(s) need your decision", files.len())),
            Ok(_) => { app.git.conflict = State::default(); app.git.tab = Tab::Changes; app.toasts.success("Merge finished"); }
            Err(_) => {}
        });
    });
}

pub fn abort(app: &mut AppState) {
    app.confirm = Some(Confirm::new("Abort the merge?", "Your files return to how they were before it started. Decisions and edits made to resolve it are lost.", "Abort merge", |app| {
        let dir = app.store.root.clone();
        task(app, "Aborting", true, async move { git::abort(&dir).await }, |app, r| if r.is_ok() {
            app.git.conflict = State::default();
            app.git.tab = Tab::Changes;
            app.toasts.success("Merge aborted");
        });
    }).danger());
}

/// Shown above the collection list: files with conflict markers are not loaded, which must not look like deletion.
pub fn sidebar_notice(ui: &mut Ui, app: &mut AppState) {
    let paths: Vec<PathBuf> = app.store.problems().into_iter().map(|p| p.path).collect();
    if app.git.conflict.notice.0 != paths {
        let count = paths.iter().filter(|p| std::fs::read_to_string(app.store.root.join(p)).is_ok_and(|t| names::has_markers(&t))).count();
        app.git.conflict.notice = (paths, count);
    }
    let merging = app.git.snap.as_ref().map_or(0, |s| s.conflicts.len());
    let count = app.git.conflict.notice.1.max(merging);
    if count == 0 { return; }
    let p = pal(ui.ctx());
    Frame::new().fill(theme::alpha(p.warn, 28)).corner_radius(theme::RADIUS).inner_margin(8).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add(egui::Label::new(RichText::new(format!("{count} file(s) have merge conflicts. Nothing is lost, but they may be missing from this list until resolved.")).size(12.0)).wrap());
        if widgets::secondary(ui, "Resolve in Git").clicked() {
            app.section = Section::Git;
            app.git.tab = Tab::Conflicts;
            refresh(app);
        }
    });
    ui.add_space(4.0);
}

/// One version, with the lines that differ from the other one marked.
fn column(ui: &mut Ui, id: &str, text: Option<&str>, other: Option<&str>, mark: egui::Color32, height: f32) {
    let p = pal(ui.ctx());
    Frame::new().fill(p.surface).corner_radius(theme::RADIUS).inner_margin(6).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::both().id_salt(id).max_height(height).auto_shrink(false).show(ui, |ui| {
            let Some(text) = text else { ui.label(RichText::new("The file was deleted on this side.").color(p.dim)); return };
            let diff = TextDiff::from_lines(other.unwrap_or_default(), text);
            for change in diff.iter_all_changes().filter(|c| c.tag() != ChangeTag::Delete) {
                let line = change.value().trim_end_matches(['\r', '\n']);
                let line: String = line.chars().take(400).collect();
                let mut rich = RichText::new(if line.is_empty() { " ".into() } else { line }).monospace();
                if change.tag() == ChangeTag::Insert { rich = rich.background_color(theme::alpha(mark, 45)); }
                ui.add(egui::Label::new(rich).extend().selectable(true));
            }
        });
    });
}

pub fn ui(ui: &mut Ui, app: &mut AppState, snap: &Snapshot) {
    let p = pal(ui.ctx());
    if app.git.conflict.path.as_ref().is_none_or(|x| !snap.conflicts.contains(x)) && let Some(first) = snap.conflicts.first() && app.git.busy.is_none() {
        open(app, first.clone());
    }
    if app.git.conflict.message.is_empty() && snap.merge == Some(MergeState::Merge) { app.git.conflict.message = format!("Merge into {}", snap.status.branch); }
    let width = if ui.available_width() < 900.0 { 260.0 } else { 320.0 };
    egui::Panel::left("git-conflicts").resizable(true).default_size(width).size_range(220.0..=480.0).frame(Frame::new().inner_margin(Margin { left: 0, right: 10, top: 4, bottom: 0 })).show(ui, |ui| {
        ui.take_available_space();
        widgets::hint(ui, &headline(snap));
        ui.add_space(4.0);
        if snap.merge.is_some() {
            ui.add(egui::TextEdit::multiline(&mut app.git.conflict.message).hint_text("Message for the merge").desired_rows(2).desired_width(f32::INFINITY));
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(snap.conflicts.is_empty() && app.git.busy.is_none(), |ui| {
                    if widgets::button(ui, Kind::Primary, Some(Icon::Check), "Finish merge").clicked() { finish(app); }
                });
                if widgets::button(ui, Kind::Danger, None, "Abort…").clicked() { abort(app); }
            });
        }
        ui.add_space(6.0);
        egui::ScrollArea::vertical().id_salt("git-conflict-list").auto_shrink(false).show(ui, |ui| {
            if !snap.conflicts.is_empty() { widgets::caption(ui, "Needs a decision"); }
            for path in &snap.conflicts {
                let name = snap.labels.get(path).map_or(path.as_str(), String::as_str);
                let (rect, r) = widgets::row(ui, theme::ROW, app.git.conflict.path.as_ref() == Some(path));
                super::status_letter(ui, rect, 'U');
                widgets::paint_text(ui.painter(), egui::pos2(rect.left() + 22.0, rect.center().y), rect.width() - 26.0, name, theme::ui_font(12.5), p.text);
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
                if r.on_hover_text(format!("{name}\n{path}")).clicked() { open(app, path.clone()); }
            }
        });
    });
    egui::CentralPanel::default().frame(Frame::new().inner_margin(Margin { left: 10, right: 0, top: 4, bottom: 0 })).show(ui, |ui| {
        if snap.conflicts.is_empty() { return widgets::empty_state(ui, Icon::Check, "Every file is decided", "Finish the merge to record the result, or abort to undo it."); }
        let Some(path) = app.git.conflict.path.clone() else { return };
        ui.add(egui::Label::new(theme::semibold(snap.labels.get(&path).map_or(path.as_str(), String::as_str))).truncate());
        ui.label(RichText::new(&path).monospace().size(11.0).color(p.dim));
        let Some(texts) = app.git.conflict.texts.clone() else { ui.spinner(); return };
        // During a rebase git swaps the sides.
        let (mine, theirs) = if snap.merge == Some(MergeState::Rebase) { ("The branch you rebase onto", "Your commit") } else { ("Mine", "Theirs") };
        if let Some(problem) = &app.git.conflict.problem { ui.add(egui::Label::new(RichText::new(problem).color(p.error)).wrap()); }
        if app.git.conflict.result.is_some() {
            ui.horizontal_wrapped(|ui| {
                if widgets::button(ui, Kind::Primary, Some(Icon::Check), "Accept result").clicked() && let Some(text) = app.git.conflict.result.clone() { resolve(app, Resolution::Content(text.into_bytes())); }
                if widgets::ghost(ui, "Back to both versions").clicked() { app.git.conflict.result = None; app.git.conflict.problem = None; }
            });
            if let Some(text) = &mut app.git.conflict.result {
                egui::ScrollArea::vertical().id_salt("git-result").auto_shrink(false).show(ui, |ui| {
                    ui.add(egui::TextEdit::multiline(text).code_editor().desired_width(f32::INFINITY).desired_rows(20));
                });
            }
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(app.git.busy.is_none(), |ui| {
                let label = |side: &Option<String>, name: &str| if side.is_some() { format!("Keep {name}") } else { format!("Delete ({name})") };
                if widgets::button(ui, Kind::Secondary, None, &label(&texts.ours, "mine")).clicked() { resolve(app, Resolution::Ours); }
                if widgets::button(ui, Kind::Secondary, None, &label(&texts.theirs, "theirs")).clicked() { resolve(app, Resolution::Theirs); }
                if widgets::secondary(ui, "Edit result…").clicked() { edit(app); }
                ui.checkbox(&mut app.git.conflict.show_base, "Show the common starting point");
            });
        });
        let base = app.git.conflict.show_base;
        let height = (ui.available_height() - 34.0).max(80.0);
        ui.columns(if base { 3 } else { 2 }, |cols| {
            let last = cols.len() - 1;
            widgets::caption(&mut cols[0], mine);
            column(&mut cols[0], "conflict-mine", texts.ours.as_deref(), texts.theirs.as_deref(), p.success, height);
            if base {
                widgets::caption(&mut cols[1], "Common starting point");
                column(&mut cols[1], "conflict-base", texts.base.as_deref(), texts.base.as_deref(), p.info, height);
            }
            widgets::caption(&mut cols[last], theirs);
            column(&mut cols[last], "conflict-theirs", texts.theirs.as_deref(), texts.ours.as_deref(), p.info, height);
        });
    });
}

pub fn demo(app: &mut AppState) {
    let text = |url: &str, limit: &str| Some(format!("id: r-list\nname: List orders\nmethod: GET\nurl: '{{{{base_url}}}}{url}'\nparams:\n- key: limit\n  value: '{limit}'\n"));
    app.git.conflict.path = Some("collections/orders-api/orders/list-orders.yaml".into());
    app.git.conflict.texts = Some(Arc::new(Texts { base: text("/orders", "20"), ours: text("/v1/orders", "20"), theirs: text("/orders", "50") }));
    app.git.conflict.message = "Merge into feature/refunds".into();
}
