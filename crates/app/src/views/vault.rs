//! Encrypted local secrets: unlock, edit, auto-lock.
use crate::{state::{AppState, Section}, theme::{self, pal}, widgets::{self, Icon, Kind, confirm::Confirm}};
use packet_core::{store::{Store, write_atomic}, vault::{Secret, Vault}};
use eframe::egui::{self, RichText, Ui};
use std::path::PathBuf;

pub struct Row { pub name: String, pub value: String, pub domains: String, pub enabled: bool, pub reveal: bool }
impl Row {
    fn new(s: &Secret) -> Self { Self { name: s.name.clone(), value: s.value.clone(), domains: s.domains.join(", "), enabled: s.enabled, reveal: false } }
    fn secret(&self) -> Secret { Secret { name: self.name.trim().into(), value: self.value.clone(), domains: self.domains.split(',').map(str::trim).filter(|d| !d.is_empty()).map(str::to_owned).collect(), enabled: self.enabled } }
}

pub struct State {
    pub passphrase: String,
    pub confirm: String,
    pub remember: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub rows: Vec<Row>,
    /// Serialized vault contents the rows were built from.
    synced: Option<String>,
    pub dirty: bool,
    /// 0 = never.
    pub idle_minutes: u32,
    last_activity: f64,
}
impl Default for State {
    fn default() -> Self { Self { passphrase: String::new(), confirm: String::new(), remember: false, busy: false, error: None, rows: vec![], synced: None, dirty: false, idle_minutes: 15, last_activity: 0.0 } }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Prefs { idle_minutes: u32 }

/// Same file as the CLI; demo and test runs stay inside their temp workspace.
pub fn path(app: &AppState) -> PathBuf {
    if app.persist { Store::app_dir() } else { app.store.root.clone() }.join("vault.json")
}

/// Loads preferences and, when the passphrase is remembered, unlocks in the background.
pub fn load(app: &mut AppState) {
    if let Some(p) = std::fs::read(app.store.root.join("vault_ui.json")).ok().and_then(|b| serde_json::from_slice::<Prefs>(&b).ok()) {
        app.vault.idle_minutes = p.idle_minutes;
    }
    if !app.persist { return; }
    let path = path(app);
    if !Vault::exists(&path) { return; }
    app.vault.busy = true;
    app.bg.blocking(move || Vault::keychain_load(&path).map(|pass| Vault::unlock(&path, &pass)), |app, r| {
        app.vault.busy = false;
        match r {
            Some(Ok(v)) => { *app.engine.vault.lock() = Some(v); app.vault.remember = true; }
            Some(Err(e)) => app.vault.error = Some(format!("The remembered passphrase did not work: {e:#}")),
            None => {}
        }
    });
}

pub fn unlock(app: &mut AppState) {
    let path = path(app);
    let exists = Vault::exists(&path);
    if app.vault.passphrase.is_empty() { app.vault.error = Some("Enter a passphrase.".into()); return; }
    if !exists && app.vault.passphrase != app.vault.confirm { app.vault.error = Some("The passphrases do not match.".into()); return; }
    let pass = std::mem::take(&mut app.vault.passphrase);
    app.vault.confirm.clear();
    app.vault.error = None;
    app.vault.busy = true;
    let remember = app.vault.remember && app.persist;
    app.bg.blocking(move || {
        let v = Vault::unlock(&path, &pass)?;
        let kept = if remember { Vault::keychain_store(&path, &pass) } else { Ok(()) };
        anyhow::Ok((v, kept))
    }, |app, r| {
        app.vault.busy = false;
        match r {
            Ok((v, kept)) => {
                *app.engine.vault.lock() = Some(v);
                if let Err(e) = kept { app.toasts.error(format!("Unlocked, but the keychain refused to store the passphrase: {e:#}")); }
            }
            Err(e) => app.vault.error = Some(format!("{e:#}")),
        }
    });
}

pub fn lock(app: &mut AppState) {
    *app.engine.vault.lock() = None;
    app.vault.rows.clear();
    app.vault.synced = None;
    app.vault.dirty = false;
}

/// Auto-lock; runs every frame whichever page is shown.
pub fn tick(ctx: &egui::Context, app: &mut AppState) {
    let now = ctx.input(|i| i.time);
    let active = ctx.input(|i| i.events.iter().any(|e| !matches!(e, egui::Event::WindowFocused(_))));
    let unlocked = app.engine.vault.lock().is_some();
    if !unlocked { app.vault.last_activity = now; return; }
    let limit = app.vault.idle_minutes as f64 * 60.0;
    if limit > 0.0 && now - app.vault.last_activity >= limit {
        lock(app);
        app.toasts.info("Vault locked after being idle");
    } else if active {
        app.vault.last_activity = now;
    }
    if limit > 0.0 && app.engine.vault.lock().is_some() {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64((limit - (now - app.vault.last_activity)).clamp(0.5, limit)));
    }
}

fn snapshot(v: &[Secret]) -> String { serde_json::to_string(v).unwrap_or_default() }

/// Rebuilds the rows when a script or the AI page changed the vault and there are no unsaved edits.
fn sync(app: &mut AppState) {
    let guard = app.engine.vault.lock();
    let Some(v) = guard.as_ref() else { return };
    let now = snapshot(&v.secrets);
    if app.vault.synced.as_ref() != Some(&now) && !app.vault.dirty {
        app.vault.rows = v.secrets.iter().map(Row::new).collect();
        app.vault.synced = Some(now);
    }
}

pub fn save(app: &mut AppState) {
    let secrets: Vec<Secret> = app.vault.rows.iter().filter(|r| !r.name.trim().is_empty() || !r.value.is_empty()).map(Row::secret).collect();
    let mut seen = std::collections::HashSet::new();
    if let Some(s) = secrets.iter().find(|s| s.name.is_empty() || !seen.insert(s.name.clone())) {
        let msg = if s.name.is_empty() { "Every secret needs a name.".to_string() } else { format!("Two secrets are called “{}”.", s.name) };
        return app.toasts.error(msg);
    }
    let mut guard = app.engine.vault.lock();
    let Some(v) = guard.as_mut() else { return };
    let old = std::mem::replace(&mut v.secrets, secrets);
    match v.save() {
        Ok(()) => { app.vault.dirty = false; app.vault.synced = None; app.toasts.success("Vault saved"); }
        Err(e) => { v.secrets = old; app.toasts.error(format!("Vault not saved: {e:#}")); }
    }
}

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    let unlocked = app.engine.vault.lock().is_some();
    ui.horizontal(|ui| {
        widgets::title(ui, "Vault");
        let p = pal(ui.ctx());
        widgets::chip(ui, if unlocked { "Unlocked" } else { "Locked" }, if unlocked { p.success } else { p.dim });
        if unlocked {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::button(ui, Kind::Secondary, Some(Icon::Lock), "Lock now").clicked() { lock(app); }
                if app.persist && widgets::ghost(ui, "Forget keychain entry").on_hover_text("Stop unlocking automatically on this computer.").clicked() {
                    let path = path(app);
                    app.bg.blocking(move || Vault::keychain_delete(&path).map_err(|e| e.to_string()), |app, r| match r {
                        Ok(()) => { app.vault.remember = false; app.toasts.success("Passphrase removed from the keychain"); }
                        Err(e) => app.toasts.error(format!("Nothing removed: {e}")),
                    });
                }
            });
        }
    });
    ui.add_space(4.0);
    widgets::hint(ui, "Secrets are encrypted on this computer and never written into collections. Use {{vault:name}} in a URL, header, body, auth field or data source; the value is filled in only when the request is sent, and only to the hosts you allow.");
    ui.add_space(10.0);
    if unlocked { secrets(ui, app) } else { locked(ui, app) }
}

fn locked(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    let exists = Vault::exists(&path(app));
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.1).min(70.0));
        ui.allocate_ui(egui::vec2(420.0, 0.0), |ui| {
            widgets::card(ui, |ui| {
                ui.set_width(390.0);
                ui.vertical_centered(|ui| {
                    widgets::icon_label(ui, Icon::Lock, p.accent, 28.0);
                    ui.add_space(6.0);
                    ui.label(theme::semibold(if exists { "Unlock your vault" } else { "Create your vault" }).size(16.0));
                });
                ui.add_space(10.0);
                let first = widgets::password(ui, &mut app.vault.passphrase, "Passphrase", f32::INFINITY);
                let mut enter = first.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if !exists {
                    let second = widgets::password(ui, &mut app.vault.confirm, "Repeat passphrase", f32::INFINITY);
                    enter = second.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    widgets::hint(ui, "There is no recovery. If you forget the passphrase, the secrets are lost.");
                }
                ui.checkbox(&mut app.vault.remember, "Remember in the system keychain");
                if let Some(e) = &app.vault.error { ui.add(egui::Label::new(RichText::new(e).color(p.error)).wrap()); }
                ui.add_space(8.0);
                ui.vertical_centered(|ui| {
                    if app.vault.busy { ui.spinner(); }
                    else if widgets::button(ui, Kind::Primary, Some(Icon::Lock), if exists { "Unlock" } else { "Create vault" }).clicked() || enter { unlock(app); }
                });
            });
        });
    });
}

fn secrets(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    sync(app);
    let mut add = None;
    ui.horizontal_wrapped(|ui| {
        if widgets::button(ui, Kind::Secondary, Some(Icon::Plus), "Add secret").clicked() { add = Some(String::new()); }
        ui.add_enabled_ui(app.vault.dirty, |ui| {
            if widgets::button(ui, Kind::Primary, Some(Icon::Save), "Save changes").clicked() { save(app); }
            if widgets::ghost(ui, "Revert").clicked() { app.vault.dirty = false; app.vault.synced = None; }
        });
        if app.vault.dirty { widgets::chip(ui, "unsaved", p.warn); }
        ui.add_space(16.0);
        ui.label(RichText::new("Lock after").color(p.dim));
        let before = app.vault.idle_minutes;
        crate::widgets::combo("idle").selected_text(idle_label(before)).show_ui(ui, |ui| {
            for m in [1, 5, 15, 60, 240, 0] { ui.selectable_value(&mut app.vault.idle_minutes, m, idle_label(m)); }
        });
        if before != app.vault.idle_minutes && let Ok(b) = serde_json::to_vec(&Prefs { idle_minutes: app.vault.idle_minutes }) {
            let _ = write_atomic(&app.store.root.join("vault_ui.json"), &b);
        }
    });
    if let Some(name) = add {
        app.vault.rows.push(Row { name, value: String::new(), domains: String::new(), enabled: true, reveal: true });
        app.vault.dirty = true;
    }
    ui.add_space(8.0);
    if app.vault.rows.is_empty() {
        return widgets::empty_state(ui, Icon::Vault, "No secrets yet", "Add a token or password, give it a short name, then write {{vault:name}} where you need it.");
    }
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let ai: Vec<usize> = (0..app.vault.rows.len()).filter(|&i| app.vault.rows[i].name.starts_with("ai:")).collect();
        let own: Vec<usize> = (0..app.vault.rows.len()).filter(|i| !ai.contains(i)).collect();
        let mut delete = None;
        for (heading, note, indexes) in [("Secrets", "", own), ("AI provider keys", "Used only by the AI features. Requests and scripts can never read these.", ai)] {
            if indexes.is_empty() { continue; }
            widgets::caption(ui, heading);
            if !note.is_empty() { widgets::hint(ui, note); }
            let ai_group = !note.is_empty();
            // Checkbox, three row buttons and the gaps between them take a fixed share.
            let w = (ui.available_width() - 130.0).min(1100.0);
            let widths = if ai_group { [w * 0.3, w * 0.7, 0.0] } else { [w * 0.24, w * 0.42, w * 0.34] };
            // Column titles are painted once the first row has fixed the input positions.
            let (header, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 16.0), egui::Sense::hover());
            let mut columns = [None; 3];
            for i in indexes {
                let r = &mut app.vault.rows[i];
                ui.push_id(i, |ui| ui.horizontal(|ui| {
                    let mut changed = ui.checkbox(&mut r.enabled, "").on_hover_text("Enabled").changed();
                    // TextEdit's desired width excludes its margin.
                    ui.add_enabled_ui(!ai_group, |ui| { let x = widgets::input(ui, &mut r.name, "name", widths[0] - 18.0); columns[0] = Some(x.rect.left()); changed |= x.changed(); });
                    let value = egui::TextEdit::singleline(&mut r.value).password(!r.reveal).hint_text("value").margin(egui::Margin::symmetric(9, 6)).desired_width(widths[1] - 18.0);
                    let x = ui.add(value);
                    columns[1] = Some(x.rect.left());
                    changed |= x.changed();
                    if !ai_group {
                        let x = widgets::input(ui, &mut r.domains, "api.example.com, *.acme.io", widths[2] - 18.0);
                        columns[2] = Some(x.rect.left());
                        changed |= x.changed();
                    }
                    ui.spacing_mut().item_spacing.x = 0.0;
                    if widgets::icon_button_sized(ui, Icon::Search, if r.reveal { "Hide value" } else { "Show value" }, 24.0, r.reveal).clicked() { r.reveal = !r.reveal; }
                    if !ai_group && widgets::icon_button_sized(ui, Icon::Copy, "Copy {{vault:name}} reference", 24.0, false).clicked() { ui.ctx().copy_text(format!("{{{{vault:{}}}}}", r.name)); }
                    if widgets::icon_button_sized(ui, Icon::Trash, "Delete", 24.0, false).clicked() { delete = Some(i); }
                    app.vault.dirty |= changed;
                }));
            }
            for (text, x) in ["Name", "Value", "Allowed hosts (blank = any)"].into_iter().zip(columns) {
                if let Some(x) = x { ui.painter().text(egui::pos2(x, header.center().y), egui::Align2::LEFT_CENTER, text, theme::ui_font(11.0), p.faint); }
            }
            ui.add_space(12.0);
        }
        if let Some(i) = delete {
            let name = app.vault.rows[i].name.clone();
            app.confirm = Some(Confirm::new("Delete secret?", format!("“{name}” is removed from the vault. Requests that reference it will stop working."), "Delete", move |app| {
                if i < app.vault.rows.len() && app.vault.rows[i].name == name { app.vault.rows.remove(i); app.vault.dirty = true; save(app); }
            }).danger());
        }
    });
}

fn idle_label(m: u32) -> &'static str {
    match m { 0 => "Never", 1 => "1 minute", 5 => "5 minutes", 15 => "15 minutes", 60 => "1 hour", _ => "4 hours" }
}

/// Opens the vault page (used by pages that need a secret).
pub fn open(app: &mut AppState) { app.section = Section::Vault; }

/// Throwaway vault in the demo workspace.
pub fn demo(app: &mut AppState, locked: bool) {
    if locked { return; }
    let path = path(app);
    let Ok(mut v) = Vault::unlock(&path, "demo") else { return };
    let s = |name: &str, value: &str, domains: &[&str]| Secret { name: name.into(), value: value.into(), domains: domains.iter().map(|d| d.to_string()).collect(), enabled: true };
    v.secrets = vec![s("stripe_key", "demo-value-not-a-real-key", &["api.stripe.com"]), s("pg_password", "demo-password", &["db.internal"]), s("acme_token", "demo-token-value", &["*.acme.io", "localhost"]), s("ai:anthropic", "demo-ai-key", &[])];
    let _ = v.save();
    *app.engine.vault.lock() = Some(v);
}
