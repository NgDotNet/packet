//! Runner, performance, monitor, mock and capture pages driven against the real engine on 127.0.0.1.
use super::{capture, pagekit, runner};
use crate::{demo, state::*, views};
use packet_core::{store::Store, *};
use eframe::egui;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

struct Harness { app: AppState, ctx: egui::Context, _rt: tokio::runtime::Runtime, dir: std::path::PathBuf }
impl Drop for Harness { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.dir); } }

impl Harness {
    fn new(base_url: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("packet-guirun-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let mut ws = demo::workspace();
        ws.environments[0].variables[0].value = base_url.into();
        let app = AppState::new(Store { root: dir.clone() }, ws, AppSettings::default(), rt.handle().clone(), ctx.clone(), false);
        Self { app, ctx, _rt: rt, dir }
    }
    fn frame(&mut self) {
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(Default::default(), egui::vec2(1100.0, 700.0))), focused: true, ..Default::default() };
        self.app.drain();
        self.app.apply_theme(&self.ctx);
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(input, |ui| views::root(ui, app));
        out.textures_delta.clear();
    }
    fn open(&mut self, section: Section) { self.app.section = section; self.frame(); self.frame(); }
    fn wait(&mut self, what: &str, done: impl Fn(&AppState) -> bool) {
        let start = Instant::now();
        while !done(&self.app) {
            assert!(start.elapsed() < Duration::from_secs(15), "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
            self.frame();
        }
        self.frame();
    }
}

/// Answers every connection with 200 JSON until the process ends.
fn server() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || for s in l.incoming() {
        let Ok(mut s) = s else { break };
        std::thread::spawn(move || {
            let mut buf = vec![0; 8192];
            if s.read(&mut buf).unwrap_or(0) == 0 { return; }
            let body = r#"{"ok":true}"#;
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        });
    });
    url
}

fn call(addr: std::net::SocketAddr, request: &str) -> String {
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(request.as_bytes()).unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    out
}

#[test]
fn runner_runs_ordered_ticked_requests_with_data_and_saves_redacted_history() {
    let url = server();
    let mut h = Harness::new(&url);
    h.app.target = Some(Target { collection: "c-orders".into(), folder: Some("f-orders".into()) });
    h.open(Section::Runner);
    let data = h.dir.join("rows.csv");
    std::fs::write(&data, "status\nopen\nshipped\n").unwrap();
    let mut s = std::mem::take(&mut h.app.runner);
    let mut picks = s.picks(&h.app);
    assert_eq!(picks.len(), 5);
    picks.swap(0, 2);
    picks.iter_mut().skip(3).for_each(|p| p.1 = false);
    s.set_picks(picks.clone());
    assert_eq!(s.picks(&h.app), picks);
    s.cfg.data_file = data.display().to_string();
    s.start(&mut h.app);
    h.app.runner = s;
    h.wait("run", |a| a.runner.run.as_ref().is_some_and(|r| !r.running));
    let run = h.app.runner.run.as_ref().unwrap();
    let names: Vec<&str> = run.steps.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Get order", "Create order", "List orders", "Get order", "Create order", "List orders"]);
    assert_eq!(run.report.as_ref().unwrap().requests, 6);
    assert_eq!(h.app.runner.preview.as_ref().unwrap().1.as_ref().unwrap().len(), 2);
    // The bearer token is a secret variable and must not reach the saved file.
    let saved = std::fs::read_to_string(h.dir.join("runner_history.json")).unwrap();
    assert!(saved.contains("List orders") && !saved.contains("eyJhbGciOiJIUzI1NiJ9"));
    let report = &h.app.runner.history[0].report;
    for f in ["json", "junit", "html", "csv"] { assert!(!packet_engine::runner::export(report, f).unwrap().is_empty()); }
    for tab in [runner::Tab::Results, runner::Tab::History] { h.app.runner.tab = tab; h.frame(); }
}

#[test]
fn runner_stops_while_paused() {
    let mut h = Harness::new(&server());
    h.app.target = Some(Target { collection: "c-orders".into(), folder: None });
    h.open(Section::Runner);
    let mut s = std::mem::take(&mut h.app.runner);
    s.cfg.iterations = 50;
    s.cfg.delay_ms = 20;
    s.start(&mut h.app);
    s.toggle_pause();
    assert!(s.run.as_ref().unwrap().paused());
    s.stop();
    h.app.runner = s;
    h.wait("stop", |a| a.runner.run.as_ref().is_some_and(|r| !r.running));
    assert!(h.app.runner.run.as_ref().unwrap().steps.len() < 400);
}

#[test]
fn load_test_streams_samples_and_keeps_the_run() {
    let mut h = Harness::new(&server());
    h.app.target = Some(Target { collection: "c-id".into(), folder: None });
    h.open(Section::Performance);
    let mut s = std::mem::take(&mut h.app.performance);
    s.cfg.users = 2;
    s.cfg.duration_s = 1;
    s.cfg.profile = packet_engine::perf::Profile::Fixed;
    s.start(&mut h.app);
    h.app.performance = s;
    h.wait("load test", |a| a.performance.live.as_ref().is_some_and(|l| !l.running));
    let live = h.app.performance.live.as_ref().unwrap();
    assert_eq!(live.error, None);
    assert!(!live.samples.is_empty());
    assert!(live.report.as_ref().unwrap().total > 0);
    assert_eq!(h.app.performance.history.len(), 1);
    assert!(h.dir.join("performance_history.json").exists());
}

#[test]
fn monitor_is_scheduled_alerts_on_failure_and_persists() {
    // Nothing listens on port 1, so every run fails.
    let mut h = Harness::new("http://127.0.0.1:1");
    h.open(Section::Monitors);
    let mut s = std::mem::take(&mut h.app.monitors);
    s.new_draft(&h.app, Some("c-id".into()));
    s.draft.as_mut().unwrap().cron = "not cron".into();
    assert!(s.commit(&mut h.app).is_err());
    let d = s.draft.as_mut().unwrap();
    d.cron.clear();
    d.environment = Some("e-stage".into());
    s.commit(&mut h.app).unwrap();
    h.app.monitors = s;
    h.wait("scheduled run", |a| a.monitors.monitors[0].history.len() == 1);
    assert!(h.app.console.iter().any(|e| e.text.contains("failed")));
    let saved: Vec<packet_engine::monitor::Monitor> = pagekit::load(&h.app, "monitors.json");
    assert_eq!(saved[0].history.len(), 1);
    let id = saved[0].id.clone();
    let mut s = std::mem::take(&mut h.app.monitors);
    s.run_now(&mut h.app, &id);
    h.app.monitors = s;
    h.wait("manual run", |a| a.monitors.monitors[0].history.len() == 2);
}

#[test]
fn mock_serves_examples_logs_hits_and_sets_the_variable() {
    let mut h = Harness::new("http://unused");
    if let Some(Item::Request(r)) = h.app.collection_mut("c-orders").and_then(|c| c.find_mut("r-health")) {
        r.method = "GET".into();
        r.examples = vec![Example { id: "x".into(), name: "up".into(), method: "GET".into(), url: "{{base_url}}/health".into(), status: 200, body: "alive".into(), ..Default::default() }];
    }
    h.app.target = Some(Target { collection: "c-orders".into(), folder: None });
    h.open(Section::Mocks);
    let mut s = std::mem::take(&mut h.app.mocks);
    s.definition("c-orders").unwrap().port = 0;
    s.start(&mut h.app, "c-orders");
    h.app.mocks = s;
    h.wait("mock", |a| a.mocks.servers["c-orders"].running());
    let addr = h.app.mocks.servers["c-orders"].addr.unwrap();
    assert!(addr.ip().is_loopback());
    let reply = call(addr, "GET /health HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
    assert!(reply.contains("200") && reply.ends_with("alive"), "{reply}");
    h.wait("hit", |a| !a.mocks.servers["c-orders"].hits.is_empty());
    let mut s = std::mem::take(&mut h.app.mocks);
    s.set_variable(&mut h.app, "c-orders");
    assert_eq!(h.app.active_env().unwrap().variables[0].value, format!("http://{addr}"));
    s.definition("c-orders").unwrap().options.delay_ms = 5;
    assert!(s.needs_restart("c-orders"));
    s.stop("c-orders");
    assert!(!s.servers["c-orders"].running());
    h.app.mocks = s;
    h.frame();
}

#[test]
fn proxy_captures_into_a_collection_and_webhooks_record_calls() {
    let url = server();
    let mut h = Harness::new(&url);
    h.open(Section::Capture);
    let mut s = std::mem::take(&mut h.app.capture);
    s.cfg.port = 0;
    s.cfg.webhook.port = 0;
    s.start(&mut h.app, capture::Source::Proxy);
    s.start(&mut h.app, capture::Source::Webhooks);
    h.app.capture = s;
    h.wait("listeners", |a| a.capture.proxy.url().is_some() && a.capture.hooks.url().is_some());
    let proxy = h.app.capture.proxy.listener.as_ref().unwrap().addr.unwrap();
    let hooks = h.app.capture.hooks.listener.as_ref().unwrap().addr.unwrap();
    assert!(call(proxy, &format!("GET {url}/things?a=1 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")).contains("\"ok\""));
    call(hooks, "POST /hook HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi");
    h.wait("entries", |a| a.capture.proxy.items.len() == 1 && a.capture.hooks.items.len() == 1);
    let mut s = std::mem::take(&mut h.app.capture);
    s.selected.insert(s.proxy.items[0].id.clone());
    s.save_selected(&mut h.app);
    let c = h.app.collection(&s.destination).unwrap();
    let Item::Folder(f) = &c.items[0] else { panic!("expected a host folder") };
    let Item::Request(r) = &f.items[0] else { panic!() };
    assert_eq!((r.name.as_str(), r.examples[0].status), ("GET /things", 200));
    s.proxy.stop();
    s.hooks.stop();
    h.app.capture = s;
    h.frame();
}

#[test]
fn automation_pages_show_empty_states_for_a_blank_workspace() {
    let mut h = Harness::new("http://unused");
    h.app.ws.collections.clear();
    for s in [Section::Runner, Section::Performance, Section::Mocks, Section::Monitors, Section::Capture] { h.open(s); }
}

mod consent;
mod runui;
