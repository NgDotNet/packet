//! Headless tests of the request-editing screens, against 127.0.0.1 servers and temp directories.
use crate::{demo, state::*, theme, views::{self, envtools, examples, prompts::Pending, reqvars}};
use packet_core::{store::Store, *};
use eframe::egui;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

struct Harness { app: AppState, ctx: egui::Context, _rt: tokio::runtime::Runtime, dir: std::path::PathBuf }
impl Drop for Harness { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.dir); } }

impl Harness {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("packet-req-test-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let app = AppState::new(Store { root: dir.clone() }, demo::workspace(), AppSettings::default(), rt.handle().clone(), ctx.clone(), false);
        Self { app, ctx, _rt: rt, dir }
    }
    fn frame(&mut self, events: Vec<egui::Event>) {
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(Default::default(), egui::vec2(1440.0, 900.0))), events, focused: true, ..Default::default() };
        self.app.drain();
        self.app.apply_theme(&self.ctx);
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(input, |ui| views::root(ui, app));
        out.textures_delta.clear();
    }
    fn frames(&mut self) { for _ in 0..3 { self.frame(vec![]); } }
    fn key(&mut self, key: egui::Key, modifiers: egui::Modifiers) {
        self.frame(vec![egui::Event::ModifiersChanged(modifiers), egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]);
        self.frame(vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
    }
    fn wait(&mut self, done: impl Fn(&AppState) -> bool) {
        let start = Instant::now();
        while !done(&self.app) {
            assert!(start.elapsed() < Duration::from_secs(10), "timed out");
            std::thread::sleep(Duration::from_millis(10));
            self.frame(vec![]);
        }
    }
    fn request(&mut self) -> &mut RequestTab {
        match &mut self.app.tabs[self.app.active].kind { TabKind::Request(r) => r, _ => panic!("not a request tab") }
    }
    fn open(&mut self, draft: Request) -> u64 {
        let id = self.app.new_request(draft);
        self.frames();
        id
    }
    fn result(&mut self) -> std::sync::Arc<packet_engine::SendResult> {
        self.wait(|a| matches!(&a.tabs[a.active].kind, TabKind::Request(r) if r.result.is_some() && r.cancel.is_none()));
        self.frames();
        self.request().result.clone().unwrap()
    }
}

/// Whether `request` holds the whole head and the `Content-Length` bytes after it.
fn complete(request: &[u8]) -> bool {
    let text = String::from_utf8_lossy(request).to_ascii_lowercase();
    let Some((head, body)) = text.split_once("\r\n\r\n") else { return false };
    let length = head.lines().find_map(|l| l.strip_prefix("content-length:")).map_or(0, |v| v.trim().parse().unwrap());
    body.len() >= length
}

/// Answers each connection with `body` and returns the requests seen.
fn server(count: usize, body: &'static str) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let t = std::thread::spawn(move || (0..count).map(|_| {
        let (mut s, _) = l.accept().unwrap();
        let mut buf = vec![0; 16384];
        let mut n = s.read(&mut buf).unwrap();
        // Closing with an unread body resets the connection, and the client may lose the answer.
        while !complete(&buf[..n]) { n += s.read(&mut buf[n..]).unwrap(); }
        write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }).collect());
    (url, t)
}

const ORDERS: &str = r#"{"data":[{"id":"ord_1"},{"id":"ord_2"}],"token":"t-42"}"#;

#[test]
fn captures_and_checks_write_the_owning_environment() {
    let (url, served) = server(1, ORDERS);
    let mut h = Harness::new();
    let c = h.app.collection_mut("c-orders").unwrap();
    c.environments = vec![Environment { id: "ce".into(), name: "Own".into(), variables: vec![Variable { key: "token".into(), value: "old".into(), ..Default::default() }], ..Default::default() }];
    envtools::set_collection_env(&mut h.app, "c-orders", Some("ce".into()));
    h.app.open_container("c-orders", None, true);
    h.app.open_request("c-orders", "r-health", true);
    let tab = h.app.tabs[h.app.active].id;
    let r = h.request();
    r.draft.method = "GET".into();
    r.draft.url = url;
    r.draft.captures = vec![
        Capture { name: "token".into(), expr: "res.body.token".into(), scope: CaptureScope::Environment, ..Default::default() },
        Capture { name: "first".into(), expr: "$.data[0].id".into(), scope: CaptureScope::Environment, ..Default::default() },
        Capture { name: "gone".into(), expr: "res.body.nope".into(), ..Default::default() },
    ];
    r.draft.asserts = vec![Assertion { value: "200".into(), ..Default::default() }, Assertion { expr: "res.body.data".into(), op: "isEmpty".into(), ..Default::default() }];
    h.app.send(tab, false);
    let result = h.result();
    assert_eq!(result.tests.iter().map(|t| t.passed).collect::<Vec<_>>(), [true, false]);
    let captured = &h.request().view.captured;
    assert_eq!(captured.iter().map(|c| c.value.clone().unwrap()).collect::<Vec<_>>(), [Some("t-42".into()), Some("ord_1".into()), None]);
    // The collection environment owns `token`; it is the only place that changes.
    let own = &h.app.collection("c-orders").unwrap().environments[0];
    assert_eq!(own.variables[0].value, "t-42");
    assert!(h.app.ws.environments[0].variables.iter().any(|v| v.key == "first" && v.value == "ord_1"));
    assert!(!h.app.ws.environments[0].variables.iter().any(|v| v.key == "token" && v.value == "t-42"));
    // The open collection editor follows, so saving it cannot undo the capture.
    let TabKind::Container(c) = &h.app.tabs[0].kind else { panic!() };
    assert_eq!(c.draft.environments[0].variables[0].value, "t-42");
    h.request().view.tab = views::response::Tab::Tests;
    h.frames();
    served.join().unwrap();
}

#[test]
fn prompts_are_asked_before_sending_and_not_kept_in_use() {
    let (url, served) = server(1, "{}");
    let mut h = Harness::new();
    let tab = h.open(Request { url: format!("{url}/{{{{?Code}}}}"), ..Default::default() });
    h.app.send(tab, false);
    assert!(h.request().cancel.is_none(), "nothing is sent before the answer");
    let d = h.app.asks.open.as_mut().expect("a dialog");
    assert_eq!(d.fields, [("Code".to_string(), String::new())]);
    d.fields[0].1 = "abc123".into();
    h.frames();
    h.app.answer_prompts();
    let result = h.result();
    assert_eq!(result.error, None);
    assert!(served.join().unwrap()[0].starts_with("GET /abc123 "));
    assert!(h.app.asks.active.is_empty() && h.app.asks.open.is_none());
    // Asked again next time, filled in with the last answer; cancelling sends nothing.
    h.app.send(tab, false);
    assert_eq!(h.app.asks.open.as_ref().unwrap().fields[0].1, "abc123");
    h.frames();
    h.key(egui::Key::Escape, egui::Modifiers::NONE);
    assert!(h.app.asks.open.is_none() && h.request().cancel.is_none());
}

#[test]
fn code_and_sessions_wait_for_prompts_too() {
    let mut h = Harness::new();
    let tab = h.open(Request { url: "http://127.0.0.1:1/{{?Id}}".into(), ..Default::default() });
    h.app.code_snippet();
    assert!(h.app.dialog.is_none());
    assert_eq!(h.app.asks.open.as_ref().unwrap().pending, Pending::Code { tab });
    h.app.asks.open.as_mut().unwrap().fields[0].1 = "77".into();
    h.app.answer_prompts();
    let Some(views::dialogs::Dialog::Code { request, .. }) = &h.app.dialog else { panic!("no code dialog") };
    assert!(request.url.ends_with("/77"), "{}", request.url);

    h.app.dialog = None;
    let ws = Protocol::WebSocket { message: String::new(), subprotocols: String::new() };
    let tab = h.open(Request { url: "ws://127.0.0.1:1/{{?Room}}".into(), protocol: ws, ..Default::default() });
    h.app.actions.push(Action::Send);
    h.frames();
    assert_eq!(h.app.asks.open.as_ref().unwrap().pending, Pending::Connect { tab });
    h.app.asks.open.as_mut().unwrap().fields[0].1 = "lobby".into();
    h.app.answer_prompts();
    h.frames();
    assert!(h.app.asks.open.is_none() && h.app.asks.active.is_empty());
}

#[test]
fn script_errors_point_at_the_line_and_completion_can_be_undone() {
    let (url, served) = server(1, "{}");
    let mut h = Harness::new();
    let tab = h.open(Request { url, scripts: Scripts { pre_request: String::new(), post_response: "const a = 1;\nnope();\n".into() }, ..Default::default() });
    h.app.send(tab, false);
    let result = h.result();
    assert_eq!(result.script_errors.iter().map(|e| e.line).collect::<Vec<_>>(), [2]);
    h.request().section = ReqSection::Scripts;
    h.request().view.goto = Some((true, 2));
    h.frames();
    assert!(h.request().view.goto.is_none());
    served.join().unwrap();

    // The caret sits at the start of line 2 after the jump.
    h.frame(vec![egui::Event::Text("pm.response.js".into())]);
    h.frames();
    h.key(egui::Key::Enter, egui::Modifiers::NONE);
    assert_eq!(h.request().draft.scripts.post_response, "const a = 1;\npm.response.json()nope();\n");
    h.key(egui::Key::Z, egui::Modifiers::COMMAND);
    assert!(!h.request().draft.scripts.post_response.contains("json()"), "{}", h.request().draft.scripts.post_response);
    // Escape dismisses the list, so Enter is a newline again.
    let before = h.request().draft.scripts.post_response.matches('\n').count();
    h.frame(vec![egui::Event::Text(" pm.te".into())]);
    h.frames();
    h.key(egui::Key::Escape, egui::Modifiers::NONE);
    h.key(egui::Key::Enter, egui::Modifiers::NONE);
    let text = h.request().draft.scripts.post_response.clone();
    assert!(!text.contains("pm.test") && text.matches('\n').count() == before + 1, "{text}");
}

#[test]
fn filter_narrows_the_response_and_explains_bad_expressions() {
    let (url, served) = server(1, ORDERS);
    let mut h = Harness::new();
    let tab = h.open(Request { url, ..Default::default() });
    h.app.send(tab, false);
    h.result();
    h.request().view.show_filter = true;
    for (expr, want) in [("$.data[*].id", Some("ord_2")), ("data.0.id", Some("ord_1")), ("$.[", None)] {
        h.request().view.filter = expr.into();
        h.wait(|a| matches!(&a.tabs[a.active].kind, TabKind::Request(r) if r.view.filtered.as_ref().is_some_and(|f| f.0 == expr)));
        match (&h.request().view.filtered.as_ref().unwrap().1, want) {
            (Ok(text), Some(w)) => assert!(text.contains(w), "{text}"),
            (Err(e), None) => assert!(e.contains("JSONPath"), "{e}"),
            (other, _) => panic!("{expr}: {other:?}"),
        }
    }
    served.join().unwrap();
}

#[test]
fn folder_and_collection_editors_save_everything() {
    let mut h = Harness::new();
    h.app.open_container("c-orders", Some("f-orders"), true);
    let TabKind::Container(c) = &mut h.app.tabs[0].kind else { panic!() };
    c.draft.headers = vec![KeyValue::new("X-Team", "orders")];
    c.draft.variables = vec![Variable { key: "v".into(), value: "1".into(), ..Default::default() }];
    c.draft.captures = vec![Capture { name: "n".into(), ..Default::default() }];
    c.draft.tags = vec!["smoke".into()];
    for s in [ContainerSection::Overview, ContainerSection::Headers, ContainerSection::Variables] {
        let TabKind::Container(c) = &mut h.app.tabs[0].kind else { panic!() };
        c.section = s;
        h.frames();
    }
    assert!(h.app.save_tab(0, None));
    let mut located = h.app.collection("c-orders").unwrap().locate("r-list").unwrap();
    assert_eq!((located.headers.len(), located.folder_vars.len(), located.captures.len()), (1, 1, 1));
    assert_eq!(located.tags, ["smoke"]);
    assert_eq!(reqvars::all_tags(&h.app), ["smoke"]);

    // Inherited headers name their source and show when the request replaces them.
    h.app.collection_mut("c-orders").unwrap().headers = vec![KeyValue::new("X-Client", "p"), KeyValue::new("Accept", "*/*")];
    located = h.app.collection("c-orders").unwrap().locate("r-list").unwrap();
    let rows = reqvars::inherited_headers(h.app.collection("c-orders").unwrap(), &located.request);
    assert_eq!(rows.iter().map(|r| (r.key.as_str(), r.from.as_str(), r.replaced)).collect::<Vec<_>>(),
        [("X-Client", "Orders API", false), ("Accept", "Orders API", true), ("X-Team", "Orders", false)]);

    h.app.open_container("c-orders", None, true);
    let TabKind::Container(c) = &mut h.app.tabs[h.app.active].kind else { panic!() };
    c.draft.environments = vec![Environment { id: "a".into(), name: "A".into(), color: "#d9534f".into(), ..Default::default() }];
    c.draft.client_certs = vec![ClientCert { host: "h".into(), ..Default::default() }];
    c.draft.proxy = Some(ProxySettings { custom: true, host: "p".into(), ..Default::default() });
    for s in [ContainerSection::Environments, ContainerSection::Network] {
        let TabKind::Container(c) = &mut h.app.tabs[h.app.active].kind else { panic!() };
        c.section = s;
        h.frames();
    }
    assert!(h.app.save_tab(h.app.active, None));
    let c = h.app.collection("c-orders").unwrap();
    assert_eq!((c.environments[0].color.as_str(), c.client_certs.len(), c.proxy.as_ref().unwrap().host.as_str()), ("#d9534f", 1, "p"));
}

#[test]
fn environments_cannot_inherit_in_a_loop() {
    let env = |id: &str, parent: Option<&str>| Environment { id: id.into(), extends: parent.map(Into::into), ..Default::default() };
    let all = [env("a", None), env("b", Some("a")), env("c", Some("b")), env("d", None)];
    assert!(!envtools::can_extend(&all, "a", "c") && !envtools::can_extend(&all, "a", "a"));
    assert!(envtools::can_extend(&all, "c", "a") && envtools::can_extend(&all, "a", "d"));
}

#[test]
fn examples_can_be_written_edited_and_duplicated() {
    let mut h = Harness::new();
    h.app.open_request("c-orders", "r-list", true);
    h.frames();
    let TabKind::Request(mut r) = std::mem::replace(&mut h.app.tabs[0].kind, TabKind::Taken) else { panic!() };
    let e = examples::blank(&r.draft);
    examples::store(&mut h.app, &mut r, e.clone());
    examples::store(&mut h.app, &mut r, Example { name: "Renamed".into(), status: 404, rules_any: true, ..e });
    examples::duplicate(&mut h.app, &mut r, 0);
    let first = r.draft.examples[0].clone();
    examples::edit(&mut r, first, false);
    h.app.tabs[0].kind = TabKind::Request(r);
    h.frames();
    assert!(h.request().view.editor.is_some());
    h.key(egui::Key::Escape, egui::Modifiers::NONE);
    assert!(h.request().view.editor.is_none() && !h.request().dirty());
    let saved = h.app.collection("c-orders").unwrap().locate("r-list").unwrap().request.examples;
    assert_eq!(saved.iter().map(|e| (e.name.as_str(), e.status, e.rules_any)).collect::<Vec<_>>(), [("Renamed", 404, true), ("Renamed copy", 404, true)]);
}

#[test]
fn hover_names_the_source_and_hides_secret_values() {
    let mut h = Harness::new();
    h.app.ws.dotenv.insert("API_KEY".into(), "hunter2".into());
    h.app.ws.environments[1].variables.push(Variable { key: "pw".into(), value: "s3cret".into(), secret: true, ..Default::default() });
    h.app.ws.environments[0].extends = Some("e-prod".into());
    let v = h.app.var_ctx(Some("c-orders"));
    for (name, says, hidden) in [("process.env.API_KEY", ".env", "hunter2"), ("pw", "environment", "s3cret"), ("?Code", "when you send", "\u{0}"), ("secret:prod/db", "secret manager", "\u{0}")] {
        let (ok, text) = v.describe(name);
        assert!(ok && text.contains(says) && !text.contains(hidden), "{name}: {text}");
    }
    assert!(!v.describe("process.env.NOPE").0);
    assert!(v.names().iter().any(|n| n.0 == "process.env.API_KEY"));
}

#[test]
fn a_fetched_token_is_shared_by_name() {
    let (url, served) = server(1, r#"{"access_token":"tok-shared","token_type":"Bearer"}"#);
    let mut h = Harness::new();
    let cfg = OAuth2 { grant: Grant::ClientCredentials, token_url: url, client_id: "id".into(), client_secret: "s".into(), credentials_id: "api".into(),
        token_params: vec![KeyValue::new("audience", "x")], param_places: [("token:audience".to_string(), Placement::Header)].into_iter().collect(), ..Default::default() };
    let tab = h.open(Request { auth: Auth::OAuth2 { config: Box::new(cfg.clone()) }, ..Default::default() });
    h.request().section = ReqSection::Auth;
    h.app.fetch_token(tab, cfg.clone(), None, false, Default::default());
    h.wait(|a| a.engine.shared_token(&cfg).is_some());
    h.frames();
    assert!(served.join().unwrap()[0].to_ascii_lowercase().contains("audience: x"));
    h.app.engine.forget_shared_tokens("api");
    assert!(h.app.engine.shared_token(&cfg).is_none());
}

#[test]
fn every_request_demo_draws() {
    for view in ["req-variables", "req-checks", "req-headers", "req-filter", "req-script-error", "req-examples", "req-prompts", "req-folder", "req-overview", "req-environments", "req-network", "req-environment", "req-oauth"] {
        let mut h = Harness::new();
        theme::install_fonts(&h.ctx);
        demo::setup(&mut h.app, view);
        h.frames();
        h.frames();
    }
}
