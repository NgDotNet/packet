//! Settings page for external secret managers. The settings keep addresses and names; the
//! credential is the vault entry `sm:<name>`.
use super::settings::State;
use crate::{state::{AppState, Section}, theme::{self, pal}, widgets::{self, Icon, confirm::Confirm}};
use packet_core::{SecretManager, vault::Secret};
use eframe::egui::{self, RichText, Ui};
use indexmap::IndexMap;

const PROVIDERS: [(&str, &str); 5] = [("hashicorp", "HashiCorp Vault"), ("aws", "AWS Secrets Manager"), ("azure", "Azure Key Vault"), ("gcp", "Google Secret Manager"), ("1password", "1Password Connect")];

/// `(key, label, hint, secret)`.
type Field = (&'static str, &'static str, &'static str, bool);

fn fields(provider: &str, auth: &str) -> (&'static [Field], &'static [Field]) {
    match provider {
        "hashicorp" => (
            &[("url", "Address", "https://vault.example.com:8200", false), ("namespace", "Namespace", "Optional", false), ("mount", "Secrets mount", "secret", false), ("kv_version", "KV version", "2", false)],
            match auth {
                "approle" => &[("role_id", "Role id", "", false), ("secret_id", "Secret id", "", true)],
                "ldap" => &[("username", "Username", "", false), ("password", "Password", "", true)],
                _ => &[("token", "Token", "", true)],
            },
        ),
        "aws" => (
            &[("region", "Region", "eu-west-1", false), ("profile", "Profile", "Optional: use keys from ~/.aws", false), ("endpoint", "Endpoint", "Optional", false)],
            &[("access_key_id", "Access key id", "Empty with a profile", false), ("secret_access_key", "Secret access key", "", true), ("session_token", "Session token", "Optional", true)],
        ),
        "azure" => (&[("vault_url", "Vault address", "https://name.vault.azure.net", false), ("tenant_id", "Tenant id", "", false), ("client_id", "Client id", "", false)], &[("client_secret", "Client secret", "", true)]),
        "gcp" => (&[("project_id", "Project id", "Empty: taken from the key file", false), ("endpoint", "Endpoint", "Optional", false)], &[("service_account", "Service account key", "Paste the whole JSON key file", true)]),
        _ => (&[("url", "Connect server", "http://localhost:8080", false)], &[("token", "Connect token", "", true)]),
    }
}

#[derive(Default, Clone)]
pub struct Form {
    /// Name of the entry being edited; `None` for a new one.
    pub original: Option<String>,
    pub name: String,
    pub provider: String,
    pub config: IndexMap<String, String>,
    /// Empty fields keep what the vault already holds.
    pub credential: IndexMap<String, String>,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct Page { pub form: Option<Form>, pub testing: Option<String>, pub tested: IndexMap<String, Result<(), String>> }

fn example(name: &str, provider: &str) -> String {
    let path = match provider { "1password" => "Vault name/Item name#password", "aws" => "prod/api#token", "gcp" => "api-token", "azure" => "api-token", _ => "apps/api#token" };
    format!("{{{{secret:{name}/{path}}}}}")
}

/// Writes the settings entry and, when something was typed, the credential in the vault.
pub fn save(app: &mut AppState, form: &Form) -> Result<(), String> {
    let name = form.name.trim();
    if name.is_empty() || name.contains(['/', '#', '{', '}', ':']) { return Err("Give it a name without / # { } or :".into()); }
    if app.settings.secret_managers.iter().any(|m| m.name == name && Some(&m.name) != form.original.as_ref()) { return Err("Another secret manager already has this name.".into()); }
    let typed: Vec<(&String, &String)> = form.credential.iter().filter(|(_, v)| !v.trim().is_empty()).collect();
    let entry = format!("sm:{name}");
    let old_entry = form.original.as_ref().filter(|o| o.as_str() != name).map(|o| format!("sm:{o}"));
    let profile_only = form.provider == "aws" && form.config.get("profile").is_some_and(|p| !p.trim().is_empty());
    let mut guard = app.engine.vault.lock();
    match guard.as_mut() {
        None if !typed.is_empty() || old_entry.is_some() || (form.original.is_none() && !profile_only) => return Err("Unlock the vault first: that is where the credential is kept.".into()),
        None => {}
        Some(vault) => {
            if app.vault.dirty { return Err("The Vault page has unsaved changes. Save or revert them first.".into()); }
            let stored = vault.secrets.iter().find(|s| Some(&s.name) == old_entry.as_ref() || s.name == entry).map(|s| s.value.clone());
            let mut credential: serde_json::Map<String, serde_json::Value> = stored.as_deref().and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
            for (key, value) in typed {
                if key == "service_account" {
                    let parsed: serde_json::Map<String, serde_json::Value> = serde_json::from_str(value).map_err(|_| "The service account key is not a JSON object.".to_string())?;
                    credential.extend(parsed);
                } else { credential.insert(key.clone(), value.trim().into()); }
            }
            if credential.is_empty() && !profile_only { return Err("Enter the credential.".into()); }
            let before = vault.secrets.clone();
            vault.secrets.retain(|s| s.name != entry && Some(&s.name) != old_entry.as_ref());
            if !credential.is_empty() { vault.secrets.push(Secret { name: entry, value: serde_json::Value::Object(credential).to_string(), domains: vec![], enabled: true }); }
            if let Err(e) = vault.save() {
                vault.secrets = before;
                return Err(format!("The vault could not be saved: {e:#}"));
            }
        }
    }
    drop(guard);
    let config = form.config.iter().map(|(k, v)| (k.clone(), v.trim().to_string())).filter(|(_, v)| !v.is_empty()).collect();
    let manager = SecretManager { name: name.into(), provider: form.provider.clone(), config };
    let list = &mut app.settings.secret_managers;
    match list.iter_mut().find(|m| Some(&m.name) == form.original.as_ref()) { Some(m) => *m = manager, None => list.push(manager) }
    app.settings_changed();
    packet_engine::secretmgr::clear();
    Ok(())
}

pub fn delete(app: &mut AppState, name: &str) {
    let entry = format!("sm:{name}");
    if app.vault.dirty { return app.toasts.error("The Vault page has unsaved changes. Save or revert them first."); }
    if let Some(vault) = app.engine.vault.lock().as_mut() {
        let before = vault.secrets.clone();
        vault.secrets.retain(|s| s.name != entry);
        if let Err(e) = vault.save() { vault.secrets = before; return app.toasts.error(format!("The vault could not be saved: {e:#}")); }
    } else {
        app.toasts.info(format!("The vault is locked, so its entry “{entry}” is still there."));
    }
    app.settings.secret_managers.retain(|m| m.name != name);
    app.settings_changed();
    packet_engine::secretmgr::clear();
}

fn test(app: &mut AppState, s: &mut State, name: String) {
    s.managers.testing = Some(name.clone());
    s.managers.tested.shift_remove(&name);
    let engine = app.engine.clone();
    let n = name.clone();
    app.bg.spawn(async move { packet_engine::secretmgr::test(&engine, &n).await.map_err(|e| format!("{e:#}")) }, move |app, r| {
        if let Some(super::Dialog::Settings(s)) = &mut app.dialog { s.managers.testing = None; s.managers.tested.insert(name, r); }
    });
}

pub fn ui(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let p = pal(ui.ctx());
    widgets::hint(ui, "Read values from a secret manager when a request is sent, by writing {{secret:name/path}} in it. Add #field to pick one field. 1Password needs a Connect server: service accounts are not supported.");
    ui.add_space(6.0);
    if app.engine.vault.lock().is_none() {
        widgets::card(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(egui::Label::new("The vault is locked. Credentials are kept in the vault, so unlock it to add or test a secret manager.").wrap());
            if widgets::secondary(ui, "Unlock the vault").clicked() { app.section = Section::Vault; s.close = true; }
        });
        ui.add_space(6.0);
    }
    if s.managers.form.is_some() { return form(ui, app, s); }
    let list = app.settings.secret_managers.clone();
    if list.is_empty() { ui.label(RichText::new("No secret managers yet.").color(p.faint)); }
    for m in &list {
        widgets::card(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(theme::semibold(&m.name));
                widgets::chip(ui, PROVIDERS.iter().find(|x| x.0 == m.provider).map_or(m.provider.as_str(), |x| x.1), p.info);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::icon_button(ui, Icon::Trash, "Delete").clicked() {
                        let name = m.name.clone();
                        app.confirm = Some(Confirm::new("Delete secret manager?", format!("“{name}” and its credential are removed. Requests that use it will stop working."), "Delete", move |app| delete(app, &name)).danger());
                    }
                    if widgets::secondary(ui, "Edit").clicked() { s.managers.form = Some(Form { original: Some(m.name.clone()), name: m.name.clone(), provider: m.provider.clone(), config: m.config.clone(), ..Default::default() }); }
                    if ui.add_enabled_ui(s.managers.testing.is_none(), |ui| widgets::secondary(ui, "Test")).inner.clicked() { test(app, s, m.name.clone()); }
                    if s.managers.testing.as_ref() == Some(&m.name) { ui.spinner(); }
                });
            });
            ui.add(egui::Label::new(RichText::new(example(&m.name, &m.provider)).monospace().size(11.5).color(p.dim)).wrap().selectable(true));
            match s.managers.tested.get(&m.name) {
                Some(Ok(())) => { ui.label(RichText::new("Signed in successfully.").color(p.success)); }
                Some(Err(e)) => { ui.add(egui::Label::new(RichText::new(e).color(p.error)).wrap()); }
                None => {}
            }
        });
        ui.add_space(4.0);
    }
    if widgets::button(ui, widgets::Kind::Primary, Some(Icon::Plus), "Add secret manager").clicked() { s.managers.form = Some(Form { provider: "hashicorp".into(), ..Default::default() }); }
}

fn form(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let p = pal(ui.ctx());
    let Some(f) = &mut s.managers.form else { return };
    let width = (ui.available_width() - 160.0).max(200.0);
    widgets::form_row(ui, "Name", |ui| widgets::input(ui, &mut f.name, "team", width));
    widgets::form_row(ui, "Provider", |ui| {
        let label = PROVIDERS.iter().find(|x| x.0 == f.provider).map_or("", |x| x.1);
        widgets::combo("sm-provider").selected_text(label).show_ui(ui, |ui| {
            for (id, name) in PROVIDERS { if ui.selectable_label(f.provider == id, name).clicked() && f.provider != id { f.provider = id.into(); f.config.clear(); f.credential.clear(); } }
        });
    });
    let auth = f.config.get("auth").cloned().unwrap_or_else(|| "token".into());
    if f.provider == "hashicorp" {
        widgets::form_row(ui, "Sign in with", |ui| {
            let mut chosen = auth.clone();
            widgets::combo("sm-auth").selected_text(chosen.clone()).show_ui(ui, |ui| { for a in ["token", "approle", "ldap"] { ui.selectable_value(&mut chosen, a.to_string(), a); } });
            if chosen != auth { f.config.insert("auth".into(), chosen); f.credential.clear(); }
        });
    }
    let (config, credential) = fields(&f.provider, &auth);
    for (key, label, hint, _) in config {
        widgets::form_row(ui, label, |ui| widgets::input(ui, f.config.entry((*key).into()).or_default(), hint, width));
    }
    widgets::form_row(ui, "Only send to these hosts", |ui| widgets::input(ui, f.config.entry("allowed_hosts".into()).or_default(), "api.example.com, *.example.org", width));
    widgets::hint(ui, "Optional, comma separated; empty means any host. Filling it in is recommended: an imported request then cannot send your secrets somewhere else.");
    ui.add_space(6.0);
    widgets::caption(ui, "Credential (kept in the vault)");
    if f.original.is_some() { widgets::hint(ui, "Leave a field empty to keep the stored value."); }
    for (key, label, hint, secret) in credential {
        let value = f.credential.entry((*key).into()).or_default();
        widgets::form_row(ui, label, |ui| if *secret { widgets::password(ui, value, hint, width) } else { widgets::input(ui, value, hint, width) });
    }
    if let Some(e) = &f.error { ui.add(egui::Label::new(RichText::new(e).color(p.error)).wrap()); }
    ui.add_space(8.0);
    let (mut go, mut cancel) = (false, false);
    ui.horizontal(|ui| {
        go = widgets::primary(ui, "Save").clicked();
        cancel = widgets::ghost(ui, "Cancel").clicked();
    });
    if cancel { s.managers.form = None; }
    if go && let Some(f) = s.managers.form.take() {
        if let Err(e) = save(app, &f) { s.managers.form = Some(Form { error: Some(e), ..f }); }
    }
}
