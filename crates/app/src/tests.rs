//! Headless GUI tests: every view draws, and requests go through the real engine to a local server.
use crate::{demo, state::*, theme, views};
use packet_core::{store::Store, *};
use eframe::egui;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

struct Harness { app: AppState, ctx: egui::Context, rt: tokio::runtime::Runtime, dir: std::path::PathBuf }
impl Drop for Harness { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.dir); } }

impl Harness {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("packet-test-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let app = AppState::new(Store { root: dir.clone() }, demo::workspace(), AppSettings::default(), rt.handle().clone(), ctx.clone(), false);
        Self { app, ctx, rt, dir }
    }
    fn frame(&mut self, events: Vec<egui::Event>) {
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(Default::default(), egui::vec2(1280.0, 800.0))), events, focused: true, ..Default::default() };
        self.app.drain();
        self.app.apply_theme(&self.ctx);
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(input, |ui| views::root(ui, app));
        out.textures_delta.clear();
    }
    fn frames(&mut self) { for _ in 0..3 { self.frame(vec![]); } }
    fn wait(&mut self, done: impl Fn(&AppState) -> bool) {
        let start = Instant::now();
        while !done(&self.app) {
            assert!(start.elapsed() < Duration::from_secs(10), "timed out");
            std::thread::sleep(Duration::from_millis(10));
            self.frame(vec![]);
        }
    }
    fn active_request(&self) -> &RequestTab {
        match &self.app.tabs[self.app.active].kind { TabKind::Request(r) => r, _ => panic!("not a request tab") }
    }
}

/// Answers `count` requests with a fixed JSON body and returns the request heads seen.
fn server(count: usize) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let t = std::thread::spawn(move || (0..count).map(|_| {
        let (mut s, _) = l.accept().unwrap();
        let mut buf = vec![0; 8192];
        let n = s.read(&mut buf).unwrap();
        let body = r#"{"ok":true}"#;
        write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nSet-Cookie: a=b; Path=/\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }).collect());
    (url, t)
}

#[test]
fn every_demo_view_draws_in_every_theme() {
    let views = ["welcome", "response", "body", "auth", "headers", "scripts", "settings-tab", "timing", "twopane", "container", "environment", "history", "console", "find", "palette", "settings", "themes", "cookies", "import", "code", "export", "save", "notes", "validate", "diff"];
    let sections = views::SECTIONS.iter().map(|d| d.label);
    for view in views.into_iter().chain(sections) {
        let mut h = Harness::new();
        theme::install_fonts(&h.ctx);
        demo::setup(&mut h.app, view);
        h.frames();
    }
    let mut h = Harness::new();
    demo::setup(&mut h.app, "response");
    for p in theme::PALETTES { h.app.settings.theme = p.id.into(); h.frames(); }
}

#[test]
fn send_resolves_variables_runs_tests_and_records_history() {
    let (url, served) = server(1);
    let mut h = Harness::new();
    h.app.ws.environments[0].variables[0].value = url.clone();
    h.app.open_request("c-orders", "r-list", true);
    h.frames();
    let id = h.app.tabs[0].id;
    h.app.send(id, false);
    h.wait(|a| matches!(&a.tabs[0].kind, TabKind::Request(r) if r.result.is_some()));
    let result = h.active_request().result.clone().unwrap();
    assert_eq!(result.error, None);
    assert_eq!(result.response.as_ref().unwrap().status, 200);
    assert!(result.tests.iter().all(|t| t.passed) && !result.tests.is_empty());
    let head = served.join().unwrap().remove(0);
    assert!(head.starts_with("GET /v1/orders?limit=20&status=open "), "{head}");
    assert!(head.to_ascii_lowercase().contains("authorization: bearer eyj"));
    assert_eq!(h.app.history.len(), 1);
    assert!(h.app.jar.0.read().iter().any(|c| c.name == "a"));
    assert!(h.app.console.iter().any(|e| e.level == Level::Network));
    h.frames();
}

#[test]
fn keyboard_shortcuts_save_close_and_restore() {
    let mut h = Harness::new();
    h.app.open_request("c-orders", "r-get", true);
    h.frames();
    let TabKind::Request(r) = &mut h.app.tabs[0].kind else { panic!() };
    r.draft.method = "PUT".into();
    assert!(h.app.tabs[0].dirty());
    let key = |k| egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND };
    let press = |h: &mut Harness, k| {
        h.frame(vec![egui::Event::ModifiersChanged(egui::Modifiers::COMMAND), key(k)]);
        h.frame(vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
    };
    // Closing a modified tab asks first.
    press(&mut h, egui::Key::W);
    assert!(h.app.confirm.is_some() && h.app.tabs.len() == 1);
    h.app.confirm = None;
    press(&mut h, egui::Key::S);
    assert!(!h.app.tabs[0].dirty());
    let saved = h.app.collection("c-orders").unwrap().locate("r-get").unwrap();
    assert_eq!(saved.request.method, "PUT");
    press(&mut h, egui::Key::W);
    assert!(h.app.tabs.is_empty());
    h.app.reopen_closed(None);
    h.app.save_ui_state();
    let mut again = AppState::new(h.app.store.clone(), h.app.ws.clone(), AppSettings::default(), h.rt.handle().clone(), egui::Context::default(), false);
    again.drain();
    assert_eq!(again.tabs.len(), 1);
    assert!(!again.tabs[0].dirty());
}

#[test]
fn url_bar_autocompletes_variables_and_imports_curl() {
    let mut h = Harness::new();
    h.app.perform(&h.ctx.clone(), Action::NewTab);
    h.frames();
    h.frame(vec![egui::Event::Text("{{ba".into())]);
    h.frames();
    let key = |k| egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
    h.frame(vec![key(egui::Key::Enter)]);
    h.frames();
    assert_eq!(h.active_request().draft.url, "{{base_url}}");
    // Accepting a completion must not send, and the caret ends after the braces.
    assert!(h.active_request().cancel.is_none());
    h.frame(vec![egui::Event::Text("/x?q=1".into())]);
    assert_eq!(h.active_request().draft.url, "{{base_url}}/x");
    assert_eq!(h.active_request().draft.params, vec![KeyValue::new("q", "1")]);

    h.app.perform(&h.ctx.clone(), Action::NewTab);
    h.frames();
    h.frame(vec![egui::Event::Paste("curl -X POST http://127.0.0.1:1/a -H 'X-A: 1' -d hi".into())]);
    let d = &h.active_request().draft;
    assert_eq!((d.method.as_str(), d.url.as_str()), ("POST", "http://127.0.0.1:1/a"));
}

#[test]
fn cancel_button_cancels_the_token() {
    let mut h = Harness::new();
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    h.app.new_request(Request { url: format!("http://{}/", l.local_addr().unwrap()), ..Default::default() });
    let id = h.app.tabs[0].id;
    h.app.send(id, false);
    let token = h.active_request().cancel.clone().unwrap();
    h.app.cancel_send(id);
    assert!(token.is_cancelled() && h.active_request().cancel.is_none());
    h.frames();
}

#[test]
fn code_editor_indents_closes_and_comments() {
    let mut h = Harness::new();
    h.app.settings.indent = 2;
    h.app.new_request(Request { body: Body::Raw { lang: RawLang::Json, text: String::new() }, ..Default::default() });
    let TabKind::Request(r) = &mut h.app.tabs[0].kind else { panic!() };
    r.section = ReqSection::Body;
    h.frames();
    let id = egui::Id::unique(("raw-body", h.app.tabs[0].id));
    h.ctx.memory_mut(|m| m.request_focus(id));
    h.frames();
    let key = |k, modifiers| egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers };
    let body = |h: &Harness| match &h.active_request().draft.body { Body::Raw { text, .. } => text.clone(), _ => panic!() };
    h.frame(vec![egui::Event::Text("{".into())]);
    assert_eq!(body(&h), "{}");
    h.frame(vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    assert_eq!(body(&h), "{\n  \n}");
    h.frame(vec![key(egui::Key::Tab, egui::Modifiers::NONE)]);
    assert_eq!(body(&h), "{\n    \n}");
    h.frame(vec![egui::Event::ModifiersChanged(egui::Modifiers::COMMAND), key(egui::Key::Slash, egui::Modifiers::COMMAND)]);
    assert!(h.app.dialog.is_none(), "mod+/ belongs to the editor");
    h.frame(vec![egui::Event::ModifiersChanged(egui::Modifiers::ALT), key(egui::Key::Num0, egui::Modifiers::ALT)]);
    h.frame(vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
    // Folding changes only the view, never the text.
    assert_eq!(body(&h), "{\n    \n}");
}

#[test]
fn notes_persist_and_single_click_can_open_new_tabs() {
    let mut h = Harness::new();
    views::comments::add(&mut h.app, "r-get", "check this");
    let saved = std::fs::read_to_string(h.app.store.root.join("comments.json")).unwrap();
    assert!(saved.contains("check this"));
    h.app.ui.always_new_tab = true;
    h.app.open_request("c-orders", "r-get", false);
    h.app.open_request("c-orders", "r-list", false);
    assert_eq!(h.app.tabs.len(), 2);
}
