//! The bar of notices under the header, the "convert this workspace" question and the choice
//! between two versions of something changed outside Packet.
use crate::{state::{AppState, TabKind, workspace::{Choice, Clash, Theirs}}, theme::{self, pal}, views::reveal, widgets::{self, Icon, Kind, confirm::Confirm}};
use packet_core::store::Store;
use eframe::egui::{self, Frame, Margin, RichText, Ui};

pub fn has_notice(app: &AppState) -> bool {
    let f = &app.files;
    ((f.read_only || f.old_layout) && !f.ask_convert) || (!f.clashes.is_empty() && !f.show_clash) || f.problems.iter().any(|p| !f.dismissed.contains(p))
}

pub fn notices(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    let line = |ui: &mut Ui, color: egui::Color32, text: &str, buttons: &mut dyn FnMut(&mut Ui)| {
        ui.horizontal(|ui| {
            widgets::icon_label(ui, Icon::Refresh, color, 13.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                buttons(ui);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| { ui.add(egui::Label::new(RichText::new(text).size(12.5)).truncate()).on_hover_text(text); });
            });
        });
    };
    if app.files.read_only && !app.files.ask_convert {
        let mut convert = false;
        line(ui, p.warn, "Read-only: this workspace is in the old format. Nothing you change here is saved.", &mut |ui| convert = widgets::secondary(ui, "Convert…").clicked());
        if convert { app.files.ask_convert = true; }
    }
    if app.files.old_layout && !app.files.ask_convert {
        let mut convert = false;
        line(ui, p.warn, "The folder now holds files of an older Packet, for example after switching branch. What is shown is what was loaded before; nothing is saved.", &mut |ui| convert = widgets::secondary(ui, "Convert…").clicked());
        if convert { app.files.ask_convert = true; }
    }
    if !app.files.clashes.is_empty() && !app.files.show_clash {
        let mut review = false;
        let text = match app.files.clashes.len() { 1 => "1 item was changed outside Packet and needs your decision. Nothing of it has been overwritten.".into(), n => format!("{n} items were changed outside Packet and need your decision. Nothing of them has been overwritten.") };
        line(ui, p.warn, &text, &mut |ui| review = widgets::primary(ui, "Review").clicked());
        if review { app.files.show_clash = true; }
    }
    let open: Vec<_> = app.files.problems.iter().filter(|x| !app.files.dismissed.contains(x)).cloned().collect();
    if !open.is_empty() {
        let (mut toggle, mut dismiss) = (false, false);
        let settings_file = open.iter().any(|x| x.path == std::path::Path::new("workspace.json"));
        let text = match open.len() { 1 => "1 file could not be loaded. It is left exactly as it is.".into(), n => format!("{n} files could not be loaded. They are left exactly as they are.") };
        let text: String = if settings_file { "workspace.json cannot be read. It is left as it is; secret values are unavailable and cannot be saved until it is repaired.".into() } else { text };
        let label = if app.files.show_problems { "Hide list" } else { "Show list" };
        line(ui, p.error, &text, &mut |ui| {
            dismiss = widgets::ghost(ui, "Dismiss").clicked();
            toggle = widgets::secondary(ui, label).clicked();
        });
        if toggle { app.files.show_problems = !app.files.show_problems; }
        if app.files.show_problems {
            egui::ScrollArea::vertical().id_salt("problems").max_height(120.0).show(ui, |ui| {
                for x in &open {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(x.path.display().to_string()).monospace().size(11.5));
                        ui.label(RichText::new(&x.message).size(12.0).color(p.dim));
                    });
                }
            });
        }
        if dismiss { app.files.dismissed = open; app.files.show_problems = false; }
    }
}

/// The two questions; drawn above everything else.
pub fn modals(ctx: &egui::Context, app: &mut AppState) {
    if app.files.ask_convert { return convert_question(ctx, app); }
    if app.files.show_clash && !app.files.clashes.is_empty() && app.confirm.is_none() { clash_question(ctx, app); }
}

fn convert_question(ctx: &egui::Context, app: &mut AppState) {
    let p = pal(ctx);
    let (mut convert, mut read_only) = (false, false);
    egui::Modal::new(egui::Id::unique("convert")).frame(crate::views::dialogs::frame(ctx)).show(ctx, |ui| {
        ui.set_width(520.0);
        ui.label(theme::semibold("Convert this workspace?").size(17.0));
        ui.add_space(4.0);
        ui.add(egui::Label::new(RichText::new(app.store.root.display().to_string()).monospace().size(11.5).color(p.faint)).wrap());
        ui.add_space(8.0);
        ui.add(egui::Label::new("It was made by an older Packet. To work with it, Packet rewrites it in the new format.").wrap());
        ui.add_space(6.0);
        for point in [
            "Each request gets its own file, so changes are easy to read and merge.",
            "The original files are kept in the folder backup/ inside the workspace.",
            "Older Packet versions will not see the new files.",
            "The backup keeps secret values in plain text. Delete it once you no longer need it.",
        ] {
            ui.horizontal_top(|ui| {
                ui.label(RichText::new("•").color(p.accent));
                ui.add(egui::Label::new(point).wrap());
            });
        }
        ui.add_space(8.0);
        widgets::hint(ui, "Opening without converting changes nothing on disk, and nothing you edit is saved.");
        ui.add_space(12.0);
        widgets::right_row(ui, |ui| {
            convert = widgets::primary(ui, "Convert").clicked();
            read_only = widgets::secondary(ui, if app.files.old_layout { "Not now" } else { "Open without converting" }).clicked();
        });
    });
    if read_only { app.files.ask_convert = false; }
    if convert { convert_now(app); }
}

/// Converts the open workspace and loads it again.
pub fn convert_now(app: &mut AppState) {
    // Window state is saved where that is allowed; drafts are carried in memory either way.
    app.save_ui_state();
    match Store::open(&app.store.root) {
        Ok((store, mut ws)) => {
            ws.name = app.ws.name.clone();
            let drafts = app.carry_drafts();
            crate::views::header::install(app, store, ws);
            app.place_drafts(drafts);
            app.toasts.success("Workspace converted. The originals are in backup/.");
        }
        Err(e) => app.toasts.error(format!("Not converted: {e:#}")),
    }
}

fn clash_question(ctx: &egui::Context, app: &mut AppState) {
    let p = pal(ctx);
    let name_of = |app: &AppState, id: u64| app.tabs.iter().find(|t| t.id == id).map(|t| t.title()).unwrap_or_default();
    let Some(clash) = app.files.clashes.first() else { return };
    let mut paths = vec![];
    let (title, body, mine, other) = match clash {
        Clash::Tab { tab, theirs: Theirs::Gone(_), .. } => ("Deleted outside Packet".to_string(), format!("“{}” was deleted while you had unsaved edits to it.", name_of(app, *tab)), "Keep mine (create it again)", "Discard my edits"),
        Clash::Tab { tab, theirs, .. } => {
            if matches!(theirs, Theirs::Request(_)) && let Some(TabKind::Request(r)) = app.tabs.iter().find(|t| t.id == *tab).map(|t| &t.kind) && let (Some(c), Some(saved)) = (&r.collection, &r.saved) { paths.push(format!("{} / {}", app.collection(c).map(|c| c.name.as_str()).unwrap_or_default(), saved.name)); }
            ("Changed outside Packet".into(), format!("“{}” was changed (by another program, Git or a spec update) while you had unsaved edits to it.", name_of(app, *tab)), "Keep mine", "Load the other version")
        }
        Clash::Collection { id, paths: files } => {
            paths = files.iter().map(|f| f.strip_prefix(&app.store.root).unwrap_or(f).display().to_string()).collect();
            ("Not saved: changed outside Packet".into(), format!("The collection “{}” has files that another program changed after Packet read them.", app.collection(id).map(|c| c.name.as_str()).unwrap_or_default()), "Keep mine", "Load the other version")
        }
        Clash::Environment { id } => ("Not saved: changed outside Packet".into(), format!("The environment “{}” was changed by another program.", app.ws.environments.iter().find(|e| &e.id == id).map(|e| e.name.as_str()).unwrap_or_default()), "Keep mine", "Load the other version"),
        Clash::Globals => ("Not saved: changed outside Packet".into(), "The globals were changed by another program.".into(), "Keep mine", "Load the other version"),
    };
    let both = !matches!(clash, Clash::Tab { theirs: Theirs::Gone(_), .. });
    let explain = match clash {
        Clash::Collection { .. } => "Keep mine writes your version; the other one is kept under Versions. Load the other version keeps yours under Versions. Keep both saves yours as a copy of the collection.",
        Clash::Tab { theirs: Theirs::Request(_), .. } => "Keep mine saves your version; the other one is kept under Versions. Load the other version moves your edits to Recently closed. Keep both opens yours as a new, unsaved copy.",
        Clash::Tab { theirs: Theirs::Gone(_), .. } => "Nothing is written until you choose.",
        _ => "Keep mine replaces the other version. Load the other version drops your edits. Keep both saves or opens yours as a copy.",
    };
    // Git comes first: nothing here may be written over a conflicted file.
    let blocked = app.clash_blocked(clash);
    let body = if blocked { format!("{body}\n\nGit has unresolved conflicts in these files. Resolve them on the Git page; until then nothing is written.") } else { body };
    let explain = if blocked { "Your changes stay open in Packet." } else { explain };
    let mut choice = None;
    let (mut later, mut to_git) = (false, false);
    egui::Modal::new(egui::Id::unique("clash")).frame(crate::views::dialogs::frame(ctx)).show(ctx, |ui| {
        ui.set_width(560.0);
        ui.label(theme::semibold(&title).size(17.0));
        ui.add_space(6.0);
        ui.add(egui::Label::new(&body).wrap());
        if !paths.is_empty() {
            ui.add_space(6.0);
            egui::ScrollArea::vertical().max_height(90.0).show(ui, |ui| {
                for f in &paths { ui.add(egui::Label::new(RichText::new(f).monospace().size(11.5).color(p.dim)).wrap()); }
            });
        }
        ui.add_space(8.0);
        widgets::hint(ui, explain);
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if widgets::ghost(ui, "Decide later").clicked() { later = true; }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if blocked { to_git = widgets::primary(ui, "Open Git conflicts").clicked(); return; }
                if widgets::button(ui, Kind::Primary, None, mine).clicked() { choice = Some(Choice::Mine); }
                if widgets::secondary(ui, other).clicked() { choice = Some(Choice::Theirs); }
                if both && widgets::secondary(ui, "Keep both").clicked() { choice = Some(Choice::Both); }
            });
        });
    });
    if later { app.files.show_clash = false; }
    if to_git {
        app.files.show_clash = false;
        app.section = crate::state::Section::Git;
        app.git.tab = crate::views::git::Tab::Conflicts;
    }
    if let Some(c) = choice { app.resolve_clash(0, c); }
}

/// Settings > Data: put the original files back.
pub fn undo_conversion(app: &mut AppState) {
    app.confirm = Some(Confirm::new("Undo the conversion?", "The original files are copied back from backup/. The new files are moved to backup/undone-…, not deleted. Edits made since converting are only in those moved files, and secret values return to plain text.", "Undo conversion", |app| {
        app.save_ui_state();
        let drafts = app.carry_drafts();
        // Nothing may write while the files are moved.
        app.shutdown();
        let path = app.store.root.clone();
        match Store::undo_migration(&path).and_then(|done| Ok((done, crate::state::workspace::load(&path)?))) {
            Ok((done, (store, mut ws))) => {
                ws.name = app.ws.name.clone();
                crate::views::header::install(app, store, ws);
                app.place_drafts(drafts);
                app.toasts.success(format!("Restored {} original file(s). Choose “Open without converting” to keep the old format.", done.restored.len()));
            }
            Err(e) => {
                app.start_watching();
                app.toasts.error(format!("Nothing was undone: {e:#}"));
            }
        }
    }).danger());
}

pub fn can_undo(root: &std::path::Path) -> bool {
    std::fs::read_dir(root.join("backup")).into_iter().flatten().flatten().any(|e| e.file_name().to_str().is_some_and(|n| n.parse::<i64>().is_ok()))
}

/// Buttons for the workspace folder.
pub fn folder_buttons(ui: &mut Ui, app: &mut AppState) {
    ui.horizontal(|ui| {
        if widgets::secondary(ui, reveal::REVEAL).clicked() { reveal::reveal(app, app.store.root.clone()); }
        if widgets::secondary(ui, reveal::TERMINAL).clicked() { reveal::terminal(app, app.store.root.clone()); }
    });
}

pub fn frame(ui: &mut Ui, app: &mut AppState) {
    if !has_notice(app) { return; }
    let p = pal(ui.ctx());
    egui::Panel::top("notices").frame(Frame::new().fill(theme::mix(p.chrome, p.warn, 0.10)).inner_margin(Margin::symmetric(14, 6))).show_separator_line(false).show(ui, |ui| notices(ui, app));
}

/// Screens for `--screenshot --demo <name>`.
pub const DEMOS: [&str; 16] = ["old-branch", "clash-git", "convert", "readonly", "clash", "clash-save", "notices", "backup", "restore", "settings-general", "settings-keys", "settings-data", "settings-secrets", "settings-secret-form", "settings-about", "rename-workspace"];

pub fn demo(app: &mut AppState, view: &str) -> bool {
    use crate::views::dialogs::{Dialog, Prompt, secretmgr::Form};
    use packet_core::{SecretManager, store::Problem};
    if !DEMOS.contains(&view) { return false; }
    let settings = |app: &mut AppState, page| app.dialog = Some(Dialog::settings(page));
    match view {
        "convert" => { app.files.read_only = true; app.files.ask_convert = true; }
        "readonly" => app.files.read_only = true,
        "old-branch" => app.files.old_layout = true,
        "clash-git" => {
            app.files.blocked.collections.push("c-orders".into());
            app.files.clashes.push(Clash::Collection { id: "c-orders".into(), paths: vec!["collections/orders-api/orders/list-orders.yaml".into()] });
            app.files.show_clash = true;
        }
        "clash" | "clash-save" | "notices" => {
            app.open_request("c-orders", "r-list", true);
            let id = app.tabs.get(app.active).map(|t| t.id).unwrap_or_default();
            if view == "clash-save" {
                app.files.clashes.push(Clash::Collection { id: "c-orders".into(), paths: vec!["collections/orders-api/orders/list-orders.yaml".into(), "collections/orders-api/collection.yaml".into()] });
            } else if let Some(r) = app.request_tab_mut(id) {
                let theirs = Box::new(r.draft.clone());
                r.draft.url.push_str("/mine");
                app.files.clashes.push(Clash::Tab { tab: id, collection: Some("c-orders".into()), theirs: Theirs::Request(theirs) });
            }
            app.files.show_clash = view != "notices";
            if view == "notices" {
                app.files.problems = vec![
                    Problem { path: "collections/orders-api/orders/broken.yaml".into(), message: "not loaded: mapping values are not allowed in this context at line 3 column 9".into() },
                    Problem { path: "environments/old.yaml".into(), message: "not loaded: it has the same id as another environment file".into() },
                ];
                app.files.show_problems = true;
            }
        }
        "backup" => {
            // One typed credential, so that the warning shows.
            if let Some(packet_core::Item::Request(r)) = app.collection_mut("c-orders").and_then(|c| c.find_mut("r-list")) { r.auth = packet_core::Auth::Bearer { token: "demo".into() }; }
            app.dialog = Some(Dialog::Backup { include: false });
        }
        "restore" => app.dialog = Some(Dialog::Restore { zip: "/Users/you/Downloads/orders-backup.zip".into(), name: "orders".into() }),
        "rename-workspace" => app.dialog = Some(Dialog::Prompt { title: "Rename workspace", value: app.ws.name.clone(), kind: Prompt::RenameWorkspace }),
        "settings-general" => { app.settings.auto_save = true; app.settings.use_os_env = true; settings(app, 0); }
        "settings-keys" => {
            app.settings.keybindings.insert("NewTab".into(), "Cmd+Shift+J".into());
            settings(app, 2);
            if let Some(Dialog::Settings(s)) = &mut app.dialog { s.recording = Some(crate::state::Action::SendAndDownload); s.key_error = Some((crate::state::Action::SendAndDownload, "Already used by “Save”.".into())); }
        }
        "settings-data" => settings(app, 3),
        "settings-secrets" | "settings-secret-form" => {
            app.settings.secret_managers = vec![
                SecretManager { name: "team".into(), provider: "hashicorp".into(), config: Default::default() },
                SecretManager { name: "ops".into(), provider: "1password".into(), config: Default::default() },
            ];
            settings(app, 6);
            if let Some(Dialog::Settings(s)) = &mut app.dialog {
                if view == "settings-secret-form" { s.managers.form = Some(Form { provider: "hashicorp".into(), ..Default::default() }); }
                else { s.managers.tested.insert("ops".into(), Err("1password: sign-in: HTTP 401".into())); }
            }
        }
        "settings-about" => {
            app.files.update.result = Some(Ok(Some(packet_engine::updates::Release { version: "0.2.0".into(), url: "https://github.com/NgDotNet/packet/releases".into(), notes: "One readable file per request.\nShortcuts can be changed.\nWorkspace backups.".into() })));
            app.settings.check_updates = true;
            settings(app, 7);
        }
        _ => {}
    }
    true
}
