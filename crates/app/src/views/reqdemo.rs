//! Screenshot setups for the request-editing screens (`--demo req-…`).
use crate::{state::{AppState, ContainerSection, ReqSection, Section, TabKind}, views::{examples, prompts::Pending, response, reqvars::Captured}};
use packet_core::*;
use std::sync::Arc;

fn var(k: &str, v: &str) -> Variable { Variable { key: k.into(), value: v.into(), ..Default::default() } }

/// Adds inherited headers, tags and environments to the demo collection.
fn enrich(app: &mut AppState) {
    let env = |id: &str, name: &str, color: &str, extends: Option<&str>, variables: Vec<Variable>| Environment { id: id.into(), name: name.into(), color: color.into(), extends: extends.map(Into::into), variables };
    if let Some(c) = app.collection_mut("c-orders") {
        c.headers = vec![KeyValue::new("X-Client", "packet"), KeyValue::new("Accept", "*/*")];
        c.tags = vec!["orders".into()];
        c.environments = vec![
            env("ce-base", "Shared", "", None, vec![var("api_version", "v1"), var("timeout", "30")]),
            env("ce-prod", "Production", "#d9534f", Some("ce-base"), vec![var("base_url", "https://api.example.com")]),
        ];
        c.client_certs = vec![ClientCert { host: "api.example.com".into(), crt: "/certs/client.pem".into(), key: "/certs/client.key".into(), passphrase: "{{process.env.CERT_PASS}}".into(), ..Default::default() }];
        c.proxy = Some(ProxySettings { custom: true, use_system: false, host: "proxy.internal".into(), username: "me".into(), password: "secret".into(), ..Default::default() });
        if let Some(Item::Folder(f)) = c.find_mut("f-orders") {
            f.headers = vec![KeyValue::new("X-Team", "orders")];
            f.tags = vec!["smoke".into()];
            f.variables = vec![var("page_size", "20")];
        }
    }
    app.ws.collection_envs.insert("c-orders".into(), "ce-prod".into());
    if let Some(e) = app.ws.environments.iter_mut().find(|e| e.id == "e-prod") { e.color = "#d9534f".into(); }
    if let Some(e) = app.ws.environments.iter_mut().find(|e| e.id == "e-stage") { e.color = "#3fa66a".into(); }
}

pub fn setup(app: &mut AppState, view: &str, list_tab: u64) -> bool {
    let Some(name) = view.strip_prefix("req-") else { return false };
    enrich(app);
    let request = |app: &mut AppState, section: ReqSection| if let Some(r) = app.request_tab_mut(list_tab) {
        r.section = section;
        r.draft.tags = vec!["regression".into()];
        r.draft.variables = vec![var("status", "shipped")];
        r.draft.captures = vec![
            Capture { name: "first_order".into(), expr: "res.body.data[0].id".into(), scope: CaptureScope::Environment, ..Default::default() },
            Capture { name: "cursor".into(), expr: "$.next_cursor".into(), ..Default::default() },
        ];
        r.draft.asserts = vec![
            Assertion { value: "200".into(), ..Default::default() },
            Assertion { expr: "res.body.data".into(), op: "isArray".into(), ..Default::default() },
            Assertion { expr: "res.time".into(), op: "lt".into(), value: "500".into(), ..Default::default() },
        ];
        r.view.captured = vec![
            Captured { name: "first_order".into(), expr: "res.body.data[0].id".into(), scope: CaptureScope::Environment, value: Ok(Some("ord_1001".into())) },
            Captured { name: "cursor".into(), expr: "$.next_cursor".into(), scope: CaptureScope::Local, value: Ok(None) },
        ];
    };
    let container = |app: &mut AppState, folder: Option<&str>, section: ContainerSection| {
        // The tab opened earlier holds the data from before `enrich`.
        app.drop_tabs(|t| matches!(t.kind, TabKind::Container(_)));
        app.open_container("c-orders", folder, true);
        if let Some(t) = app.active_tab_mut() && let TabKind::Container(c) = &mut t.kind { c.section = section; }
    };
    match name {
        "variables" => { request(app, ReqSection::Variables); if let Some(r) = app.request_tab_mut(list_tab) { r.view.tab = response::Tab::Tests; } }
        "checks" => { request(app, ReqSection::Checks); if let Some(r) = app.request_tab_mut(list_tab) { r.view.tab = response::Tab::Tests; } }
        "headers" => request(app, ReqSection::Headers),
        "filter" => {
            request(app, ReqSection::Params);
            if let Some(r) = app.request_tab_mut(list_tab) { r.view.show_filter = true; r.view.filter = "$.data[*].id".into(); }
        }
        "script-error" => {
            request(app, ReqSection::Scripts);
            if let Some(r) = app.request_tab_mut(list_tab) {
                r.draft.scripts.post_response = "const body = pm.response.json();\npm.environment.set(\"first\", body.items[0].id);\n".into();
                r.view.goto = Some((true, 2));
                if let Some(res) = &r.result {
                    let mut res = (**res).clone();
                    let own = 2;
                    res.script_errors = vec![packet_script::ScriptError { phase: packet_script::Phase::PostResponse, script: own, line: 2, column: 20, message: "TypeError: cannot read property '0' of undefined".into(), test: None }];
                    res.error = Some("post-response script failed".into());
                    r.result = Some(Arc::new(res));
                }
            }
        }
        "examples" => {
            request(app, ReqSection::Params);
            if let Some(r) = app.request_tab_mut(list_tab) {
                let mut e = examples::blank(&r.draft);
                e.name = "Shipped orders".into();
                e.body = "{\n    \"data\": []\n}".into();
                e.rules = vec![MockRule { target: "query".into(), key: "status".into(), op: "equals".into(), value: "shipped".into() }, MockRule { target: "header".into(), key: "X-Tenant".into(), op: "exists".into(), value: String::new() }];
                examples::edit(r, e, false);
            }
        }
        "prompts" => {
            request(app, ReqSection::Params);
            if let Some(r) = app.request_tab_mut(list_tab) { r.draft.url = "{{base_url}}/v1/orders/{{?Order number}}".into(); r.draft.headers.push(KeyValue::new("X-OTP", "{{?One-time code}}")); }
            app.asks.hidden.insert("One-time code".into());
            let Some(r) = app.tabs.iter().find(|t| t.id == list_tab).and_then(|t| match &t.kind { TabKind::Request(r) => Some(r), _ => None }) else { return true };
            let located = app.located(r.collection.as_deref(), &r.draft);
            let scopes = app.scopes_of(r.collection.as_deref(), &r.draft.url);
            app.hold_for_references(Pending::Send { tab: list_tab, download: false }, &located, &scopes, false);
        }
        "folder" => container(app, Some("f-orders"), ContainerSection::Variables),
        "overview" => container(app, Some("f-orders"), ContainerSection::Overview),
        "environments" => container(app, None, ContainerSection::Environments),
        "network" => container(app, None, ContainerSection::Network),
        "environment" => { app.section = Section::Environments; app.open_env(Some("e-prod"), true); if let Some(t) = app.active_tab_mut() && let TabKind::Env(e) = &mut t.kind { e.draft.extends = Some("e-stage".into()); } }
        "oauth" => if let Some(r) = app.request_tab_mut(list_tab) {
            r.section = ReqSection::Auth;
            r.result = None;
            r.draft.auth = Auth::OAuth2 { config: Box::new(OAuth2 { grant: Grant::ClientCredentials, credentials_id: "orders-api".into(), ..Default::default() }) };
        },
        _ => return false,
    }
    true
}
