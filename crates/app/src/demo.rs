//! Sample data and the `--screenshot` mode used to check the look. Runs against a temp directory only.
use crate::{state::*, views::{self, dialogs::Dialog, response}};
use packet_core::{store::Workspace, *};
use packet_engine::SendResult;
use eframe::egui;
use std::{path::PathBuf, sync::Arc};

fn req(id: &str, name: &str, method: &str, url: &str) -> Item {
    Item::Request(Box::new(Request { id: id.into(), name: name.into(), method: method.into(), url: url.into(), ..Default::default() }))
}
fn folder(id: &str, name: &str, items: Vec<Item>) -> Item { Item::Folder(Folder { id: id.into(), name: name.into(), items, ..Default::default() }) }
fn var(k: &str, v: &str) -> Variable { Variable { key: k.into(), value: v.into(), initial: v.into(), ..Default::default() } }

pub fn workspace() -> Workspace {
    let list = Request {
        id: "r-list".into(), name: "List orders".into(), url: "{{base_url}}/v1/orders".into(),
        params: vec![KeyValue { description: "Page size, max 100".into(), ..KeyValue::new("limit", "20") }, KeyValue::new("status", "{{status}}"), KeyValue { enabled: false, description: "Opaque cursor".into(), ..KeyValue::new("cursor", "") }],
        headers: vec![KeyValue::new("Accept", "application/json"), KeyValue { description: "Tenant".into(), ..KeyValue::new("X-Tenant", "{{tenant}}") }],
        scripts: Scripts { pre_request: String::new(), post_response: "pm.test(\"Status is 200\", () => {\n    pm.response.to.have.status(200);\n});\n".into() },
        ..Default::default()
    };
    let create = Request {
        id: "r-create".into(), name: "Create order".into(), method: "POST".into(), url: "{{base_url}}/v1/orders".into(),
        body: Body::Raw { lang: RawLang::Json, text: "{\n    \"customer\": \"{{customer_id}}\",\n    \"currency\": \"EUR\",\n    \"express\": true,\n    \"items\": [\n        { \"sku\": \"BLD-001\", \"quantity\": 2 },\n        { \"sku\": \"BLD-014\", \"quantity\": 1 }\n    ],\n    \"note\": \"{{missing_note}}\"\n}".into() },
        ..Default::default()
    };
    let orders = Collection {
        id: "c-orders".into(), name: "Orders API".into(), docs: "# Orders API\n\nEverything about **orders**, payments and fulfilment.\n\n- Authentication uses a bearer token\n- All amounts are in minor units".into(),
        auth: Auth::Bearer { token: "{{token}}".into() }, variables: vec![var("status", "open")],
        items: vec![
            folder("f-orders", "Orders", vec![Item::Request(Box::new(list)), Item::Request(Box::new(create)), req("r-get", "Get order", "GET", "{{base_url}}/v1/orders/:orderId"), req("r-patch", "Update order", "PATCH", "{{base_url}}/v1/orders/:orderId"), req("r-del", "Cancel order", "DELETE", "{{base_url}}/v1/orders/:orderId")]),
            folder("f-pay", "Payments", vec![req("r-pay", "Capture payment", "POST", "{{base_url}}/v1/payments"), req("r-refund", "Replace refund", "PUT", "{{base_url}}/v1/refunds/:id")]),
            req("r-health", "Health check", "HEAD", "{{base_url}}/health"),
        ],
        ..Default::default()
    };
    let identity = Collection {
        id: "c-id".into(), name: "Identity".into(),
        items: vec![req("r-token", "Issue token", "POST", "{{base_url}}/oauth/token"), req("r-me", "Current user", "GET", "{{base_url}}/me")],
        ..Default::default()
    };
    let secret = Variable { secret: true, ..var("token", "eyJhbGciOiJIUzI1NiJ9.demo") };
    Workspace {
        name: "Demo workspace".into(),
        collections: vec![orders, identity],
        environments: vec![
            Environment { id: "e-stage".into(), name: "Staging".into(), variables: vec![var("base_url", "https://api.staging.example.com"), var("tenant", "acme"), var("customer_id", "cus_8812"), secret], ..Default::default() },
            Environment { id: "e-prod".into(), name: "Production".into(), variables: vec![var("base_url", "https://api.example.com")], ..Default::default() },
        ],
        globals: vec![var("locale", "en-GB")],
        active_env: Some("e-stage".into()),
        cookies: vec![], ..Default::default()
    }
}

fn response() -> Response {
    let orders: Vec<String> = (1..=14).map(|i| format!("{{\"id\":\"ord_{:04}\",\"status\":\"{}\",\"total\":{},\"currency\":\"EUR\",\"paid\":{},\"customer\":{{\"name\":\"Customer {i}\",\"email\":\"user{i}@example.com\"}}}}", 1000 + i, if i % 3 == 0 { "shipped" } else { "open" }, 1299 * i, i % 2 == 0)).collect();
    let body = format!("{{\"data\":[{}],\"next_cursor\":null,\"has_more\":false}}", orders.join(",")).into_bytes();
    Response {
        status: 200, reason: "OK".into(),
        headers: vec![KeyValue::new("content-type", "application/json; charset=utf-8"), KeyValue::new("cache-control", "no-store"), KeyValue::new("x-request-id", "7f2c9a41-3b1e-4d0c-9a57-0a1b2c3d4e5f"), KeyValue::new("set-cookie", "session=abc; Path=/; HttpOnly")],
        response_body_bytes: body.len() as u64, response_header_bytes: 212,
        body,
        timings: Timings { prepare_ms: 3.2, dns_ms: 12.4, tcp_ms: 18.0, tls_ms: 41.5, ttfb_ms: 96.3, download_ms: 8.1, total_ms: 179.5 },
        net: NetInfo { http_version: "HTTP/2".into(), local_addr: "192.168.1.20:53211".into(), remote_addr: "203.0.113.10:443".into(), tls_protocol: "TLSv1.3".into(), cipher: "TLS_AES_128_GCM_SHA256".into(), cert_cn: "api.staging.example.com".into(), issuer_cn: "Example CA".into(), cert_expires: "2027-09-01".into(), tls_error: None },
        cookies: vec![Cookie { domain: "api.staging.example.com".into(), path: "/".into(), name: "session".into(), value: "abc".into(), http_only: true, secure: true, ..Default::default() }],
        ..Default::default()
    }
}

pub fn setup(app: &mut AppState, view: &str) {
    let now = chrono::Utc::now().timestamp_millis();
    for (i, (m, u, s)) in [("GET", "https://api.staging.example.com/v1/orders?limit=20", 200u16), ("POST", "https://api.staging.example.com/v1/orders", 201), ("DELETE", "https://api.staging.example.com/v1/orders/ord_1004", 404), ("GET", "https://api.staging.example.com/health", 200), ("POST", "https://api.staging.example.com/oauth/token", 401)].iter().enumerate() {
        app.history.push(HistoryEntry { id: new_id(), at_ms: now - (i as i64) * 9 * 3_600_000, request: Request { method: m.to_string(), url: u.to_string(), ..Default::default() }, status: Some(*s), total_ms: 120.0, response: None });
    }
    app.ui.expanded.extend(["c-orders", "f-orders", "f-pay"].map(String::from));
    *app.jar.0.write() = vec![
        Cookie { domain: "api.staging.example.com".into(), path: "/".into(), name: "session".into(), value: "9f8e7d6c5b4a".into(), ..Default::default() },
        Cookie { domain: "example.com".into(), path: "/".into(), name: "locale".into(), value: "en-GB".into(), ..Default::default() },
    ];
    for (level, text) in [(Level::Info, "Environment switched to Staging"), (Level::Log, "script: 14 orders received"), (Level::Network, "GET https://api.staging.example.com/v1/orders  200  180 ms"), (Level::Warn, "Cookie access for example.org is not allowed"), (Level::Error, "POST https://api.staging.example.com/oauth/token: connection reset by peer")] {
        let mut e = ConsoleEntry::new(level, text);
        if level == Level::Network { e.detail = Some(serde_json::json!({ "Request headers": { "Accept": "application/json" } })); }
        app.log(e);
    }

    if view == "welcome" { return; }
    app.open_request("c-orders", "r-create", true);
    app.open_container("c-orders", None, true);
    app.open_request("c-orders", "r-list", true);
    let list_tab = app.tabs[app.active].id;
    let result = SendResult {
        request: Request::default(), response: Some(response()),
        tests: vec![TestResult { name: "Status is 200".into(), passed: true, ..Default::default() }, TestResult { name: "Body has data".into(), passed: true, ..Default::default() }, TestResult { name: "Responds under 150 ms".into(), passed: false, error: Some("expected 179 to be below 150".into()), ..Default::default() }],
        ..Default::default()
    };
    if let Some(r) = app.request_tab_mut(list_tab) { r.result = Some(Arc::new(result)); }
    let section = |app: &mut AppState, s| if let Some(r) = app.request_tab_mut(list_tab) { r.section = s; };
    let resp_tab = |app: &mut AppState, t| if let Some(r) = app.request_tab_mut(list_tab) { r.view.tab = t; };
    match view {
        "body" => {
            app.open_request("c-orders", "r-create", true);
            if let Some(Tab { kind: TabKind::Request(r), .. }) = app.active_tab_mut() { r.section = ReqSection::Body; }
        }
        "auth" => { if let Some(r) = app.request_tab_mut(list_tab) { r.draft.auth = Auth::OAuth2 { config: Default::default() }; r.section = ReqSection::Auth; r.result = None; } }
        "headers" => { section(app, ReqSection::Headers); resp_tab(app, response::Tab::Headers); }
        "scripts" => { section(app, ReqSection::Scripts); resp_tab(app, response::Tab::Tests); }
        "settings-tab" => section(app, ReqSection::Settings),
        "timing" => resp_tab(app, response::Tab::Timing),
        "twopane" => { app.settings.two_pane = true; }
        "container" => app.open_container("c-orders", None, true),
        "notes" => {
            views::comments::add(app, "r-list", "Pagination: confirm the cursor format with the backend team.");
            views::comments::add(app, "r-list", "Staging returns at most 14 orders.");
            section(app, ReqSection::Notes);
        }
        "validate" => if let Some(r) = app.request_tab_mut(list_tab) {
            let finding = |m: &str, path: &str| packet_convert::lint::Finding { rule: "response-schema".into(), severity: packet_convert::lint::Severity::Error, message: m.into(), path: path.into(), line: None };
            r.view.validation = Some(views::validation::Report { spec: "orders.yaml".into(), result: Ok(vec![finding("null is not of type \"string\"", "body/next_cursor"), finding("\"created_at\" is a required property", "body/data/0")]) });
            r.view.tab = response::Tab::Validation;
        },
        "diff" => {
            let old = app.collection("c-orders").cloned().unwrap_or_default();
            let mut new = old.clone();
            if let Some(Item::Request(r)) = new.find_mut("r-list") { r.method = "POST".into(); r.url = "{{base_url}}/v2/orders".into(); }
            new.remove("r-health");
            new.items.push(req("r-new", "Export orders", "GET", "{{base_url}}/v2/orders/export"));
            app.dialog = Some(Dialog::diff("Before v2".into(), &old, &new));
        }
        "environment" => { app.section = Section::Environments; app.open_env(Some("e-stage"), true); }
        "history" => app.section = Section::History,
        "console" => { app.ui.console_open = true; }
        "find" => {
            app.ui.console_open = true;
            app.ui.bottom_tab = BottomTab::Find;
        }
        "palette" => app.palette = Some(Default::default()),
        "settings" => app.dialog = Some(Dialog::settings(0)),
        "themes" => app.dialog = Some(Dialog::settings(1)),
        "cookies" => app.dialog = Some(Dialog::cookies()),
        "import" => app.dialog = Some(Dialog::import()),
        "code" => app.dialog = Dialog::code_snippet(app),
        "export" => app.dialog = Some(Dialog::export("c-orders".into(), 0)),
        "save" => app.dialog = Some(Dialog::save_request(list_tab, &Request::default(), Some("c-orders".into()), false)),
        "runner" => { app.section = Section::Runner; views::runner::demo(app); }
        "runner prompt" => { app.section = Section::Runner; views::runner::demo(app); app.ask_for(views::prompts::Pending::Run, vec!["One-time code".into(), "Tenant".into()]); }
        "runner tags" => { app.section = Section::Runner; views::runner::demo_tags(app); }
        "mocks routes" => { app.section = Section::Mocks; views::mocks::demo(app); let id = app.mocks.mocks[1].id.clone(); app.mocks.select(id); app.mocks.tab = views::mocks::Tab::Routes; app.mocks.response = 1; }
        "mocks new" => { app.section = Section::Mocks; views::mocks::demo(app); app.mocks.new = Some(views::mocks::NewMock { kind: views::mocks::NewKind::OpenApi, source: "https://example.com/openapi.yaml".into(), ..Default::default() }); }
        "sync" => { app.section = Section::ApiSpecs; views::apispecs::demo_sync(app); }
        "performance" => { app.section = Section::Performance; views::performance::demo(app); }
        "api specs" | "apispecs" => { app.section = Section::ApiSpecs; views::apispecs::demo(app); }
        "api specs outline" => { app.section = Section::ApiSpecs; views::apispecs::demo(app); app.apispecs.tab = views::apispecs::Tab::Outline; }
        "git" => { app.section = Section::Git; views::git::demo(app); }
        "git-history" => { app.section = Section::Git; views::git::demo_tab(app, views::git::Tab::History); }
        "git-branches" => { app.section = Section::Git; views::git::demo_tab(app, views::git::Tab::Branches); }
        "git-stash" => { app.section = Section::Git; views::git::demo_tab(app, views::git::Tab::Stash); }
        "git-trust" => { app.section = Section::Git; views::git::demo_trust(app); }
        "git-conflicts" => { app.section = Section::Git; views::git::demo_tab(app, views::git::Tab::Conflicts); }
        "import-preview" | "import-git" | "import-choose" => { app.dialog = Some(Dialog::import()); views::dialogs::demo_import(app, view); }
        "export-bruno" => app.dialog = Some(Dialog::export("c-orders".into(), 4)),
        "export-folder" => app.dialog = Some(Dialog::export("c-orders".into(), 5)),
        "vault" => { app.section = Section::Vault; views::vault::demo(app, false); }
        "vault locked" => { app.section = Section::Vault; views::vault::demo(app, true); }
        "ai" => { app.section = Section::Ai; views::vault::demo(app, false); views::ai::demo(app); }
        "data" => { app.section = Section::Data; views::data::demo(app, false); }
        "data chart" => { app.section = Section::Data; views::data::demo(app, false); app.data.view = views::data::ResultView::Chart; }
        "packages" => { app.section = Section::Data; views::data::demo(app, true); }
        other if views::reqdemo::setup(app, other, list_tab) => {}
        other if views::outside::demo(app, other) => {}
        other if views::stream::demo(app, other) => {}
        "monitors" => { app.section = Section::Monitors; views::monitors::demo(app); }
        "monitors paused" => { app.section = Section::Monitors; views::monitors::demo_paused(app, false); }
        "monitors notice" => views::monitors::demo_paused(app, true),
        "mocks" => { app.section = Section::Mocks; views::mocks::demo(app); }
        "capture" => { app.section = Section::Capture; views::capture::demo(app, views::capture::Source::Proxy); }
        "webhooks" => { app.section = Section::Capture; views::capture::demo(app, views::capture::Source::Webhooks); }
        other => if let Some(d) = views::SECTIONS.iter().find(|d| d.label.eq_ignore_ascii_case(other)) { app.section = d.section; }
    }
}

/// Renders a few frames, saves the window as PNG and closes.
pub struct Shot { path: PathBuf, frame: u32, done: Arc<std::sync::atomic::AtomicBool>, waited: std::time::Instant }
impl Shot {
    pub fn new(path: PathBuf) -> Self { Self { path, frame: 0, done: Default::default(), waited: std::time::Instant::now() } }
    pub fn tick(&mut self, ctx: &egui::Context) {
        use std::sync::atomic::Ordering;
        self.frame += 1;
        ctx.request_repaint();
        if self.done.load(Ordering::SeqCst) || self.waited.elapsed().as_secs() > 30 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if self.frame == 24 {
            let (path, done, ctx2) = (self.path.clone(), self.done.clone(), ctx.clone());
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                let [w, h] = img.resolution();
                let bytes: Vec<u8> = img.pixels().iter().flat_map(|p| p.to_array()).collect();
                if let Err(e) = image::save_buffer(&path, &bytes, w as u32, h as u32, image::ExtendedColorType::Rgba8) { eprintln!("screenshot not saved: {e}"); }
                done.store(true, Ordering::SeqCst);
                ctx2.request_repaint();
            })));
        }
    }
}
