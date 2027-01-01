//! Authorization editor used by requests, folders and collections.
use crate::{state::AppState, theme::{self, pal}, widgets::{self, highlight::VarCtx, kvtable::Table, varfield::Field}};
use packet_core::*;
use packet_net::auth::FieldKind;
use eframe::egui::{self, RichText, Ui};
use indexmap::IndexMap;
use tokio_util::sync::CancellationToken;

pub struct Ctx<'a> {
    pub vars: &'a VarCtx,
    pub tab: u64,
    pub collection: Option<Id>,
    /// What "inherit" resolves to; `None` for a collection, which has no parent.
    pub inherited: Option<&'a Auth>,
}

const TYPES: &[(&str, &str)] = &[
    ("inherit", "Inherit from parent"), ("none", "No auth"), ("basic", "Basic auth"), ("bearer", "Bearer token"), ("apikey", "API key"), ("oauth2", "OAuth 2.0"),
    ("jwt", "JWT bearer"), ("digest", "Digest auth"), ("oauth1", "OAuth 1.0"), ("hawk", "Hawk"), ("awsv4", "AWS Signature"), ("ntlm", "NTLM"), ("edgegrid", "Akamai EdgeGrid"), ("asap", "ASAP (Atlassian)"),
];

fn kind(a: &Auth) -> &'static str {
    match a {
        Auth::Inherit => "inherit", Auth::None => "none", Auth::Basic { .. } => "basic", Auth::Bearer { .. } => "bearer", Auth::ApiKey { .. } => "apikey",
        Auth::OAuth2 { .. } => "oauth2", Auth::Digest { .. } => "digest", Auth::OAuth1 { .. } => "oauth1", Auth::Hawk { .. } => "hawk", Auth::AwsV4 { .. } => "awsv4",
        Auth::Ntlm { .. } => "ntlm", Auth::EdgeGrid { .. } => "edgegrid", Auth::Asap { .. } => "asap", Auth::Jwt { .. } => "jwt",
    }
}
fn label(k: &str) -> &'static str { TYPES.iter().find(|t| t.0 == k).map_or("", |t| t.1) }

fn make(k: &str) -> Auth {
    let params = IndexMap::new();
    match k {
        "none" => Auth::None, "basic" => Auth::Basic { username: String::new(), password: String::new() }, "bearer" => Auth::Bearer { token: String::new() },
        "apikey" => Auth::ApiKey { key: String::new(), value: String::new(), placement: Placement::Header }, "oauth2" => Auth::OAuth2 { config: Default::default() },
        "digest" => Auth::Digest { params }, "oauth1" => Auth::OAuth1 { params }, "hawk" => Auth::Hawk { params }, "awsv4" => Auth::AwsV4 { params },
        "ntlm" => Auth::Ntlm { params }, "edgegrid" => Auth::EdgeGrid { params }, "asap" => Auth::Asap { params }, "jwt" => Auth::Jwt { params },
        _ => Auth::Inherit,
    }
}

fn row(ui: &mut Ui, ctx: &Ctx, name: &str, value: &mut String, secret: bool) {
    let id = ui.scope_id().with(("auth", name));
    widgets::form_row(ui, name, |ui| {
        // Secrets stay hidden until the field is being edited; variable names remain readable.
        let hide = secret && !value.is_empty() && !value.starts_with("{{") && !ui.memory(|m| m.has_focus(id));
        Field::new(id).vars(ctx.vars).width(ui.available_width().min(420.0)).password(hide).show(ui, value);
    });
}

fn placement(ui: &mut Ui, label: &str, p: &mut Placement, options: &[(Placement, &str)]) {
    widgets::form_row(ui, label, |ui| widgets::segmented(ui, p, options));
}

pub fn editor(ui: &mut Ui, app: &mut AppState, auth: &mut Auth, ctx: &Ctx) {
    let p = pal(ui.ctx());
    let current = kind(auth);
    widgets::form_row(ui, "Type", |ui| {
        widgets::combo("auth-type").width(220.0).selected_text(label(current)).show_ui(ui, |ui| {
            for (k, name) in TYPES {
                if ctx.inherited.is_none() && *k == "inherit" { continue; }
                if ui.selectable_label(current == *k, *name).clicked() && current != *k { *auth = make(k); }
            }
        });
    });
    ui.add_space(8.0);
    match auth {
        Auth::Inherit => {
            let from = ctx.inherited.map_or("No auth", |a| label(kind(a)));
            widgets::hint(ui, &format!("Uses the authorization of the nearest parent folder or collection, currently: {from}."));
        }
        Auth::None => widgets::hint(ui, "This request is sent without authorization."),
        Auth::Basic { username, password } => {
            row(ui, ctx, "Username", username, false);
            row(ui, ctx, "Password", password, true);
        }
        Auth::Bearer { token } => row(ui, ctx, "Token", token, true),
        Auth::ApiKey { key, value, placement: place } => {
            row(ui, ctx, "Key", key, false);
            row(ui, ctx, "Value", value, true);
            placement(ui, "Add to", place, &[(Placement::Header, "Header"), (Placement::Query, "Query params")]);
        }
        Auth::OAuth2 { config } => oauth2(ui, app, config, ctx),
        Auth::Digest { params } | Auth::OAuth1 { params } | Auth::Hawk { params } | Auth::AwsV4 { params } | Auth::Ntlm { params } | Auth::EdgeGrid { params } | Auth::Asap { params } | Auth::Jwt { params } => {
            let fields = packet_net::auth::fields(current);
            if fields.is_empty() { ui.label(RichText::new("No fields are available for this type.").color(p.warn)); }
            param_fields(ui, ctx, params, fields, false);
            if fields.iter().any(|f| f.advanced) {
                ui.add_space(4.0);
                egui::CollapsingHeader::new("Advanced").id_salt(("adv", current)).show(ui, |ui| param_fields(ui, ctx, params, fields, true));
            }
        }
    }
}

fn param_fields(ui: &mut Ui, ctx: &Ctx, params: &mut IndexMap<String, String>, fields: &[packet_net::auth::Field], advanced: bool) {
    for f in fields.iter().filter(|f| f.advanced == advanced) {
        let stored = params.get(f.key).cloned();
        let mut v = stored.clone().unwrap_or_else(|| f.default.to_string());
        match &f.kind {
            FieldKind::Text => row(ui, ctx, f.label, &mut v, false),
            FieldKind::Secret => row(ui, ctx, f.label, &mut v, true),
            FieldKind::Bool => {
                let mut on = v == "true";
                widgets::form_row(ui, f.label, |ui| if ui.checkbox(&mut on, "").changed() { v = on.to_string(); });
            }
            FieldKind::Choice(options) => {
                widgets::form_row(ui, f.label, |ui| {
                    widgets::combo(f.key).width(220.0).selected_text(v.clone()).show_ui(ui, |ui| {
                        for o in options.iter() { ui.selectable_value(&mut v, o.to_string(), *o); }
                    });
                });
            }
            FieldKind::Multiline => {
                widgets::form_row(ui, f.label, |ui| {
                    ui.add(egui::TextEdit::multiline(&mut v).id_salt(f.key).code_editor().desired_rows(4).desired_width(ui.available_width().min(520.0)));
                });
            }
        }
        if stored.as_deref() != Some(&v) && (stored.is_some() || v != f.default) { params.insert(f.key.into(), v); }
    }
}

fn oauth2(ui: &mut Ui, app: &mut AppState, c: &mut OAuth2, ctx: &Ctx) {
    let p = pal(ui.ctx());
    widgets::card(ui, |ui| {
        widgets::caption(ui, "Current token");
        // A named token lives in memory and is shared by every request using the same name.
        let resolved = (!c.credentials_id.is_empty()).then(|| app.scopes_of(ctx.collection.as_deref(), "").resolve_all(c).unwrap_or_else(|_| c.clone()));
        if let Some(cfg) = &resolved {
            match app.engine.shared_token(cfg) {
                Some(t) => {
                    let head: String = t.access_token.chars().take(6).collect();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("Shared \"{}\": {head}••••••••••", cfg.credentials_id)).monospace());
                        if widgets::ghost(ui, "Copy").clicked() { ui.ctx().copy_text(t.access_token.clone()); app.toasts.info("Token copied"); }
                        if widgets::ghost(ui, "Clear shared token").clicked() { app.engine.forget_shared_tokens(&cfg.credentials_id); c.token = Default::default(); }
                    });
                }
                None => widgets::hint(ui, "No shared token yet. It is fetched on the first send, or with the button below, and kept until Packet closes."),
            }
        }
        if resolved.is_none() && c.token.access_token.is_empty() {
            widgets::hint(ui, "No token yet. Configure a grant below, then request one.");
        } else if resolved.is_none() {
            let head: String = c.token.access_token.chars().take(6).collect();
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{head}••••••••••")).monospace());
                if widgets::ghost(ui, "Copy").clicked() { ui.ctx().copy_text(c.token.access_token.clone()); app.toasts.info("Token copied"); }
                if widgets::ghost(ui, "Clear").clicked() { c.token = Default::default(); }
            });
            if let Some(exp) = c.token.expires_in {
                let left = c.token.obtained_at + exp - chrono::Utc::now().timestamp();
                ui.label(RichText::new(if left > 0 { format!("Expires in {} min", left / 60 + 1) } else { "Expired".into() }).size(12.0).color(if left > 0 { p.dim } else { p.error }));
            }
        }
        ui.horizontal(|ui| {
            let key = egui::Id::unique(("oauth-cancel", ctx.tab));
            if widgets::primary(ui, "Get new access token").clicked() {
                let cancel = CancellationToken::new();
                ui.data_mut(|d| d.insert_temp(key, cancel.clone()));
                app.fetch_token(ctx.tab, c.clone(), ctx.collection.clone(), false, cancel);
                app.toasts.info("Waiting for the authorization server…");
            }
            if !c.token.refresh_token.is_empty() && widgets::secondary(ui, "Refresh").clicked() { app.fetch_token(ctx.tab, c.clone(), ctx.collection.clone(), true, CancellationToken::new()); }
            if let Some(t) = ui.data(|d| d.get_temp::<CancellationToken>(key)) && !t.is_cancelled() && widgets::ghost(ui, "Stop waiting").clicked() { t.cancel(); }
        });
    });
    ui.add_space(8.0);
    widgets::form_row(ui, "Grant type", |ui| {
        let names = [(Grant::AuthorizationCode, "Authorization code"), (Grant::AuthorizationCodePkce, "Authorization code with PKCE"), (Grant::Implicit, "Implicit"), (Grant::Password, "Password credentials"), (Grant::ClientCredentials, "Client credentials")];
        widgets::combo("grant").width(260.0).selected_text(names.iter().find(|n| n.0 == c.grant).map_or("", |n| n.1)).show_ui(ui, |ui| {
            for (g, n) in names { ui.selectable_value(&mut c.grant, g, n); }
        });
    });
    row(ui, ctx, "Token name", &mut c.token_name, false);
    row(ui, ctx, "Share token as", &mut c.credentials_id, false);
    widgets::form_row(ui, "", |ui| { ui.checkbox(&mut c.auto_fetch, "Get a token automatically when sending").on_hover_text("For sign-in grants your browser opens. Only for sends you start yourself."); });
    let interactive = matches!(c.grant, Grant::AuthorizationCode | Grant::AuthorizationCodePkce | Grant::Implicit);
    if interactive {
        row(ui, ctx, "Callback URL", &mut c.redirect_uri, false);
        row(ui, ctx, "Auth URL", &mut c.auth_url, false);
    }
    if c.grant != Grant::Implicit { row(ui, ctx, "Access token URL", &mut c.token_url, false); }
    row(ui, ctx, "Client ID", &mut c.client_id, false);
    if c.grant != Grant::Implicit { row(ui, ctx, "Client secret", &mut c.client_secret, true); }
    if c.grant == Grant::Password {
        row(ui, ctx, "Username", &mut c.username, false);
        row(ui, ctx, "Password", &mut c.password, true);
    }
    row(ui, ctx, "Scope", &mut c.scope, false);
    if interactive { row(ui, ctx, "State", &mut c.state, false); }
    if c.grant == Grant::AuthorizationCodePkce {
        widgets::form_row(ui, "Code challenge", |ui| widgets::segmented(ui, &mut c.pkce_plain, &[(false, "SHA-256"), (true, "Plain")]));
        row(ui, ctx, "Code verifier", &mut c.code_verifier, false);
    }
    widgets::form_row(ui, "Client authentication", |ui| widgets::segmented(ui, &mut c.client_auth_in_body, &[(false, "Basic header"), (true, "In body")]));
    ui.add_space(6.0);
    ui.label(theme::semibold("Using the token"));
    placement(ui, "Add to", &mut c.placement, &[(Placement::Header, "Header"), (Placement::Query, "Query params")]);
    row(ui, ctx, "Header prefix", &mut c.header_prefix, false);
    widgets::form_row(ui, "Options", |ui| {
        ui.checkbox(&mut c.use_id_token, "Send ID token instead");
        ui.checkbox(&mut c.auto_refresh, "Auto refresh");
    });
    egui::CollapsingHeader::new("Advanced").id_salt("oauth-adv").show(ui, |ui| {
        row(ui, ctx, "Refresh token URL", &mut c.refresh_url, false);
        for (name, list) in [("Auth request parameters", &mut c.auth_params), ("Token request parameters", &mut c.token_params), ("Refresh request parameters", &mut c.refresh_params)] {
            widgets::caption(ui, name);
            Table::new(ui.scope_id().with(name)).vars(ctx.vars).show_tight(ui, list);
        }
        for (kind, title, list) in [("token", "Send token parameters in", &c.token_params), ("refresh", "Send refresh parameters in", &c.refresh_params)] {
            let named: Vec<String> = list.iter().filter(|p| p.enabled && !p.key.is_empty()).map(|p| p.key.clone()).collect();
            if named.is_empty() { continue; }
            widgets::caption(ui, title);
            for name in named {
                let key = format!("{kind}:{name}");
                let mut place = c.param_places.get(&key).copied().unwrap_or(Placement::Body);
                let before = place;
                placement(ui, &name, &mut place, &[(Placement::Body, "Body"), (Placement::Header, "Header"), (Placement::Query, "Query")]);
                if place != before {
                    if place == Placement::Body { c.param_places.shift_remove(&key); } else { c.param_places.insert(key, place); }
                }
            }
        }
        for (name, list) in [("Resources (one per line)", &mut c.resources), ("Audiences (one per line)", &mut c.audiences)] {
            widgets::caption(ui, name);
            let mut text = list.join("\n");
            if ui.add(egui::TextEdit::multiline(&mut text).id_salt(name).desired_rows(2).desired_width(420.0)).changed() {
                *list = if text.is_empty() { vec![] } else { text.split('\n').map(Into::into).collect() };
            }
        }
    });
}
