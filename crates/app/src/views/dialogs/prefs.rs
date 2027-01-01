//! Settings pages: keyboard shortcuts, data and updates.
use super::settings::State;
use crate::{state::{Action, AppState}, theme::{self, pal}, views::{outside, shortcuts}, widgets::{self, Icon}};
use packet_core::store::{Store, secrets::Status};
use eframe::egui::{self, Event, Key, RichText, Ui};

const EDITOR_KEYS: [(&str, &str); 8] = [("Find in editor", "Cmd/Ctrl+F"), ("Editor: toggle comment / format", "Cmd/Ctrl+/ / Cmd/Ctrl+B"), ("Editor: delete / duplicate line", "Cmd/Ctrl+D / Cmd/Ctrl+Shift+D"), ("Editor: indent / outdent", "Tab / Shift+Tab"), ("Editor: fold / unfold block", "Option+L / Option+Shift+L"), ("Editor: fold / unfold all", "Option+0 / Option+Shift+0"), ("Collection tree: duplicate / group / delete", "Cmd/Ctrl+D / G / Delete"), ("Collection tree: move up / down", "Cmd/Ctrl+Shift+Arrows")];

/// Takes the next key press while a shortcut is being recorded.
fn record(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let Some(action) = s.recording else { return };
    let mut pressed = None;
    let mut cancel = false;
    ui.input_mut(|i| i.events.retain(|e| match e {
        Event::Key { key, pressed: true, modifiers, .. } => {
            if *key == Key::Escape && modifiers.is_none() { cancel = true; } else { pressed = Some(egui::KeyboardShortcut::new(*modifiers, *key)); }
            false
        }
        // The clipboard keys arrive as their own events.
        Event::Copy => { pressed = Some(egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::C)); false }
        Event::Cut => { pressed = Some(egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::X)); false }
        Event::Paste(_) => { pressed = Some(egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::V)); false }
        _ => true,
    }));
    if cancel { s.recording = None; s.key_error = None; return; }
    let Some(keys) = pressed else { return };
    assign(app, s, action, keys);
}

/// Stores `keys` for `action`, or says why not and keeps recording.
pub fn assign(app: &mut AppState, s: &mut State, action: Action, keys: egui::KeyboardShortcut) {
    match shortcuts::check(&app.settings.keybindings, action, keys, cfg!(target_os = "macos")) {
        Ok(()) => {
            let name = shortcuts::name(action);
            let text = shortcuts::encode(&keys);
            if shortcuts::default_of(action).is_some_and(|d| shortcuts::encode(&d) == text) { app.settings.keybindings.shift_remove(&name); }
            else { app.settings.keybindings.insert(name, text); }
            s.recording = None;
            s.key_error = None;
        }
        Err(e) => s.key_error = Some((action, e)),
    }
}

pub fn keys(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let p = pal(ui.ctx());
    record(ui, app, s);
    ui.horizontal(|ui| {
        ui.checkbox(&mut app.ui.shortcuts_enabled, "Enable keyboard shortcuts");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add_enabled_ui(!app.settings.keybindings.is_empty(), |ui| widgets::secondary(ui, "Reset all")).inner.clicked() { app.settings.keybindings.clear(); s.recording = None; s.key_error = None; }
        });
    });
    widgets::hint(ui, "Click a shortcut, then press the new keys. Esc keeps the old ones.");
    ui.add_space(6.0);
    for (a, name, _) in shortcuts::SHORTCUTS {
        if name.ends_with("(alt)") { continue; }
        let recording = s.recording == Some(*a);
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(egui::vec2(220.0, 24.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_min_width(220.0);
                ui.add(egui::Label::new(*name).truncate());
            });
            let shown = if recording { "Press keys…".to_string() } else { Some(shortcuts::text(ui.ctx(), *a)).filter(|t| !t.is_empty()).unwrap_or_else(|| "None".into()) };
            let r = ui.add_sized([170.0, 24.0], egui::Button::new(RichText::new(shown).monospace().color(if recording { p.accent } else { p.text })).selected(recording));
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Change {name}")));
            if r.clicked() { s.recording = Some(*a); s.key_error = None; }
            let changed = app.settings.keybindings.contains_key(&shortcuts::name(*a));
            if widgets::icon_button_sized(ui, Icon::Close, "Remove shortcut", 24.0, false).clicked() { app.settings.keybindings.insert(shortcuts::name(*a), String::new()); s.recording = None; }
            if changed && widgets::icon_button_sized(ui, Icon::Refresh, "Reset to default", 24.0, false).clicked() {
                // The default may meanwhile belong to something else.
                let default = shortcuts::default_of(*a);
                let mut rest = app.settings.keybindings.clone();
                rest.shift_remove(&shortcuts::name(*a));
                match default.map(|d| shortcuts::check(&rest, *a, d, cfg!(target_os = "macos"))) {
                    Some(Err(e)) => s.key_error = Some((*a, e)),
                    _ => { app.settings.keybindings = rest; s.key_error = None; }
                }
            }
        });
        if let Some((at, why)) = &s.key_error && at == a { ui.add(egui::Label::new(RichText::new(why).color(p.error).size(12.0)).wrap()); }
    }
    ui.add_space(10.0);
    widgets::caption(ui, "Fixed keys");
    egui::Grid::new("fixed-keys").num_columns(2).striped(true).spacing([30.0, 6.0]).show(ui, |ui| {
        for (name, keys) in EDITOR_KEYS {
            ui.label(name);
            ui.label(RichText::new(keys).monospace().color(p.dim));
            ui.end_row();
        }
    });
}

fn secrets_text(status: &Result<Status, String>) -> (String, bool) {
    match status {
        Ok(Status::Keychain) => ("Secret variable values are kept encrypted outside the workspace folder. The key is in your system keychain.".into(), false),
        Ok(Status::KeyFile) => ("Secret variable values are kept encrypted outside the workspace folder, but no system keychain is available, so the key is a file in the Packet data folder that only your user can read. This is weaker: anyone who can copy both files can read the values.".into(), true),
        Err(e) => (format!("Secret values cannot be stored right now: {e}"), true),
    }
}

pub fn data(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let p = pal(ui.ctx());
    let path = |ui: &mut Ui, text: String| ui.add(egui::Label::new(RichText::new(text).monospace().size(12.0)).wrap().selectable(true));
    widgets::caption(ui, "Workspace folder");
    path(ui, app.store.root.display().to_string());
    outside::folder_buttons(ui, app);
    widgets::hint(ui, "One readable file per request, safe to keep under version control. Values typed straight into a request are stored as written: put secrets in a secret variable or the Vault.");
    ui.add_space(10.0);
    widgets::caption(ui, "Secrets");
    if s.secret_status.is_none() && !s.asked_status {
        s.asked_status = true;
        let store = app.store.clone();
        // May ask the keychain, so not on the UI thread.
        app.bg.blocking(move || store.secret_status().map_err(|e| format!("{e:#}")), |app, r| {
            if let Some(super::Dialog::Settings(s)) = &mut app.dialog { s.secret_status = Some(r); }
        });
    }
    match &s.secret_status {
        Some(status) => {
            let (text, weak) = secrets_text(status);
            ui.add(egui::Label::new(RichText::new(text).size(12.5).color(if weak { p.warn } else { p.dim })).wrap());
        }
        None => { ui.spinner(); }
    }
    ui.add_space(10.0);
    widgets::caption(ui, "Vault file");
    path(ui, app.vault_path().display().to_string());
    ui.add_space(10.0);
    widgets::caption(ui, "Backup");
    ui.horizontal(|ui| {
        if widgets::secondary(ui, "Back up to ZIP…").clicked() { s.open = Some(Box::new(super::Dialog::Backup { include: false })); }
        if widgets::secondary(ui, "Restore from ZIP…").clicked() { super::workspaces::pick_restore(app); }
        if widgets::secondary(ui, "Clear cookies").clicked() { app.jar.0.write().clear(); app.save_cookies(); app.toasts.success("Cookies cleared"); }
    });
    if outside::can_undo(&app.store.root) {
        ui.add_space(10.0);
        widgets::caption(ui, "Old format");
        widgets::hint(ui, "This workspace was converted. The original files are in backup/ and can be put back. The backup holds secret values in plain text.");
        if widgets::secondary(ui, "Undo conversion…").clicked() { outside::undo_conversion(app); s.close = true; }
    }
}

pub fn about(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    widgets::title(ui, "Packet");
    ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
    widgets::hint(ui, "A local-first API client. Everything stays on this computer: no account, no telemetry.");
    ui.add_space(8.0);
    ui.add(egui::Label::new(RichText::new(format!("App data: {}", Store::app_dir().display())).monospace().size(11.5)).wrap());
    ui.add_space(14.0);
    widgets::caption(ui, "Updates");
    ui.checkbox(&mut app.settings.check_updates, "Check for a new version once a day");
    widgets::hint(ui, "The check asks GitHub for the latest release and sends nothing about you. Nothing is downloaded or installed.");
    ui.horizontal(|ui| {
        if ui.add_enabled_ui(!app.files.update.checking, |ui| widgets::secondary(ui, "Check now")).inner.clicked() { app.check_updates(); }
        if app.files.update.checking { ui.spinner(); }
    });
    match &app.files.update.result {
        None => {}
        Some(Err(e)) => { ui.add(egui::Label::new(RichText::new(format!("Could not check: {e}")).color(p.error)).wrap()); }
        Some(Ok(None)) => { ui.label(RichText::new("You have the latest version.").color(p.success)); }
        Some(Ok(Some(release))) => {
            ui.add_space(6.0);
            widgets::card(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(theme::semibold(&format!("Version {} is available", release.version)));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::primary(ui, "Open release page").clicked() && let Err(e) = webbrowser::open(&release.url) { app.toasts.error(format!("No browser opened: {e}")); }
                    });
                });
                // Shown as plain text: nothing in it can be clicked or run.
                egui::ScrollArea::vertical().id_salt("notes").max_height(170.0).show(ui, |ui| { ui.add(egui::Label::new(&release.notes).wrap().selectable(true)); });
            });
        }
    }
}
