//! Headless tests of the Data, Vault, Git, API Specs and AI pages against the real engine.
use crate::{demo, state::*, theme, views::{self, ai, apispecs, data, git, vault}};
use packet_core::{store::Store, *};
use packet_data::{Kind, Source};
use eframe::egui;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

struct H { app: AppState, ctx: egui::Context, rt: tokio::runtime::Runtime, dir: std::path::PathBuf, time: f64 }
impl Drop for H { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.dir); } }
impl H {
    fn new(section: Section) -> Self {
        let dir = std::env::temp_dir().join(format!("packet-guiapi-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let mut app = AppState::new(Store { root: dir.clone() }, demo::workspace(), AppSettings::default(), rt.handle().clone(), ctx.clone(), false);
        theme::install_fonts(&ctx);
        app.section = section;
        Self { app, ctx, rt, dir, time: 0.0 }
    }
    fn frame(&mut self) {
        self.time += 0.05;
        let input = egui::RawInput { time: Some(self.time), screen_rect: Some(egui::Rect::from_min_size(Default::default(), egui::vec2(1100.0, 700.0))), focused: true, ..Default::default() };
        self.app.drain();
        self.app.apply_theme(&self.ctx);
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(input, |ui| views::root(ui, app));
        out.textures_delta.clear();
    }
    fn wait(&mut self, what: &str, done: impl Fn(&AppState) -> bool) {
        let start = Instant::now();
        loop {
            self.frame();
            if done(&self.app) { break; }
            assert!(start.elapsed() < Duration::from_secs(40), "timed out waiting for {what}; git error: {:?}, busy {:?}, untrusted {:?}, changes {:?}", self.app.git.error, self.app.git.busy, self.app.git.snap.as_ref().map(|s| &s.untrusted), self.app.git.snap.as_ref().map(|s| &s.status.changes));
            std::thread::sleep(Duration::from_millis(5));
        }
        self.frame();
    }
}

#[test]
fn demo_views_draw() {
    for view in ["api specs", "api specs outline", "git", "vault", "vault locked", "ai", "data", "data chart", "packages"] {
        let mut h = H::new(Section::Collections);
        demo::setup(&mut h.app, view);
        for _ in 0..5 { h.frame(); }
    }
    for tab in [apispecs::Tab::Drift, apispecs::Tab::Docs, apispecs::Tab::Secrets, apispecs::Tab::Ruleset] {
        let mut h = H::new(Section::Collections);
        demo::setup(&mut h.app, "api specs");
        h.app.apispecs.tab = tab;
        for _ in 0..3 { h.frame(); }
    }
}

#[test]
fn data_sources_packages_and_queries_persist_and_reach_the_engine() {
    let mut h = H::new(Section::Data);
    let csv = h.dir.join("t.csv");
    std::fs::write(&csv, "a,b\n1,x\n2,y\n").unwrap();
    let s = Source { id: "s".into(), name: "t".into(), kind: Kind::Csv, url: csv.display().to_string(), ..Default::default() };
    h.app.data.sources = vec![s.clone()];
    data::save_sources(&mut h.app);
    h.app.data.selected = Some("s".into());
    data::run(&mut h.app, &s, data::default_sql(&s));
    h.wait("query", |a| a.data.running.is_none());
    assert_eq!(h.app.data.error, None);
    assert_eq!(h.app.data.result.as_ref().unwrap().rows.len(), 2);
    assert_eq!(h.app.engine.datasets.len(), 1);
    data::run(&mut h.app, &s, "SELECT nope FROM t".into());
    h.wait("error", |a| a.data.running.is_none());
    assert!(h.app.data.error.is_some());

    std::fs::create_dir_all(h.dir.join("packages")).unwrap();
    std::fs::write(h.dir.join("packages/util.js"), "module.exports = 1;").unwrap();
    let again = AppState::new(h.app.store.clone(), h.app.ws.clone(), AppSettings::default(), h.rt.handle().clone(), egui::Context::default(), false);
    assert_eq!(again.engine.datasets[0].name, "t");
    assert_eq!(again.engine.packages.get("util").map(String::as_str), Some("module.exports = 1;"));
    assert!(data::form::inline_password("postgres://u:hunter2@h/db"));
    assert!(!data::form::inline_password("postgres://u:{{vault:pg}}@h/db"));
    assert!(!data::form::display_url("postgres://u:hunter2@h/db").contains("hunter2"));
}

#[test]
fn vault_creates_saves_and_auto_locks() {
    let mut h = H::new(Section::Vault);
    h.app.vault.passphrase = "one".into();
    h.app.vault.confirm = "two".into();
    vault::unlock(&mut h.app);
    assert!(h.app.vault.error.is_some());
    h.app.vault.passphrase = "one".into();
    h.app.vault.confirm = "one".into();
    vault::unlock(&mut h.app);
    h.wait("unlock", |a| a.engine.vault.lock().is_some());
    h.app.vault.rows.push(vault::Row { name: "tok".into(), value: "s3cret-value".into(), domains: "example.com".into(), enabled: true, reveal: false });
    h.app.vault.dirty = true;
    vault::save(&mut h.app);
    assert!(!h.app.vault.dirty);
    assert!(!std::fs::read_to_string(vault::path(&h.app)).unwrap().contains("s3cret"));
    h.frame();
    h.app.vault.idle_minutes = 1;
    h.time += 120.0;
    h.frame();
    assert!(h.app.engine.vault.lock().is_none() && h.app.vault.rows.is_empty());
}

#[test]
fn git_init_ignores_private_files_stages_commits_and_flags_secrets() {
    let mut h = H::new(Section::Git);
    // A repository-local identity keeps the test independent of the machine's git configuration.
    for args in [&["init"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.com"], &["config", "commit.gpgsign", "false"]] {
        assert!(std::process::Command::new("git").arg("-C").arg(&h.dir).args(args).output().unwrap().status.success());
    }
    for f in ["cookies.json", "history.jsonl", "vault.json"] { std::fs::write(h.dir.join(f), "[]").unwrap(); }
    std::fs::write(h.dir.join("notes.txt"), "hello\n").unwrap();
    git::init(&mut h.app);
    h.wait("init", |a| a.git.busy.is_none() && a.git.snap.as_ref().is_some_and(|s| s.repo && s.log.len() == 1 && s.status.changes.len() == 1));
    assert_eq!(h.app.git.error, None);
    let paths = |a: &AppState| a.git.snap.as_ref().unwrap().status.changes.clone();
    assert_eq!(paths(&h.app), [("??".to_string(), "notes.txt".to_string())]);
    git::stage(&mut h.app, "notes.txt");
    h.wait("stage", |a| a.git.busy.is_none() && a.git.snap.as_ref().is_some_and(|s| s.status.changes.first().is_some_and(|c| c.0 == "A ")));
    git::unstage(&mut h.app, "notes.txt");
    h.wait("unstage", |a| a.git.busy.is_none() && a.git.snap.as_ref().is_some_and(|s| s.status.changes.first().is_some_and(|c| c.0 == "??")));
    git::stage_all(&mut h.app);
    h.wait("stage all", |a| a.git.busy.is_none() && a.git.snap.as_ref().is_some_and(|s| s.status.changes.first().is_some_and(|c| c.0 == "A ")));
    let status = h.app.git.snap.as_ref().unwrap().status.clone();
    git::load_diff(&mut h.app, "notes.txt".into(), true, &status);
    h.wait("diff", |a| a.git.diff.contains("+hello"));
    h.app.git.message = "Add notes".into();
    git::commit(&mut h.app);
    h.wait("commit", |a| a.git.busy.is_none() && a.git.message.is_empty() && a.git.snap.as_ref().is_some_and(|s| s.log.len() == 2));

    // The demo workspace has a secret variable; a copy of its value must be questioned.
    std::fs::write(h.dir.join("leak.txt"), "token eyJhbGciOiJIUzI1NiJ9.demo\n").unwrap();
    git::stage_all(&mut h.app);
    h.wait("stage leak", |a| a.git.busy.is_none() && a.git.snap.as_ref().is_some_and(|s| !s.status.changes.is_empty()));
    h.app.git.message = "Leak".into();
    git::commit(&mut h.app);
    h.wait("confirm", |a| a.confirm.is_some());
    assert_eq!(h.app.git.snap.as_ref().unwrap().log.len(), 2);
}

const SPEC: &str = "openapi: 3.0.3\ninfo:\n  title: T\n  version: '1'\npaths:\n  /a:\n    get:\n      responses:\n        '200':\n          description: ok\n";

#[test]
fn spec_edit_lint_generate_drift_and_scan() {
    let mut h = H::new(Section::ApiSpecs);
    apispecs::add(&mut h.app, "t", SPEC);
    h.wait("lint", |a| !a.apispecs.linting && !a.apispecs.findings.is_empty());
    assert_eq!(h.app.apispecs.outline.len(), 1);
    assert_eq!(h.app.apispecs.outline[0].line, 7);
    h.app.apispecs.ruleset = "rules:\n  needs-summary:\n    given: $.paths.*.*\n    severity: error\n    then:\n      field: summary\n      function: truthy\n".into();
    apispecs::save_ruleset(&mut h.app);
    h.wait("rules", |a| a.apispecs.findings.iter().any(|f| f.rule == "needs-summary"));
    // Edits are saved after a pause even without an explicit save.
    h.app.apispecs.text.push_str("# edited\n");
    h.app.apispecs.changed_at = Some(h.time);
    h.wait("autosave", |a| a.apispecs.changed_at.is_none());
    assert!(std::fs::read_to_string(h.dir.join("specs/t.yaml")).unwrap().ends_with("# edited\n"));

    let before = h.app.ws.collections.len();
    apispecs::panels::generate(&mut h.app);
    assert_eq!(h.app.ws.collections.len(), before + 1);
    apispecs::panels::drift(&mut h.app);
    assert!(h.app.apispecs.drift.as_ref().unwrap().is_ok());
    std::fs::write(h.dir.join("specs/bad.yaml"), "x-key: AKIAABCDEFGHIJKLMNOP\n").unwrap();
    apispecs::panels::scan(&mut h.app);
    h.wait("scan", |a| a.apispecs.secrets.is_some());
    assert!(h.app.apispecs.secrets.as_ref().unwrap().iter().any(|s| s.file.ends_with("bad.yaml") && s.line == 1));
}

/// Answers each connection with the next body and returns what was posted.
fn provider(replies: Vec<(&'static str, String)>) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let t = std::thread::spawn(move || replies.into_iter().map(|(kind, body)| {
        let (mut s, _) = l.accept().unwrap();
        let mut got = Vec::new();
        let mut buf = [0; 16384];
        loop {
            let n = s.read(&mut buf).unwrap();
            got.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&got);
            if let Some((head, rest)) = text.split_once("\r\n\r\n") {
                let len: usize = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse().ok())).unwrap_or(0);
                if rest.len() >= len { break; }
            }
            if n == 0 { break; }
        }
        write!(s, "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        String::from_utf8_lossy(&got).into_owned()
    }).collect());
    (url, t)
}

fn compat(h: &mut H, url: &str) {
    h.app.settings.ai_provider = "openai-compatible".into();
    h.app.settings.ai_model = "m".into();
    h.app.settings.ai_endpoints.insert("openai-compatible".into(), url.into());
}

#[test]
fn agent_waits_for_approval_then_applies_the_edit_without_leaking_secrets() {
    let call = serde_json::json!({"choices":[{"message":{"role":"assistant","content":"Adding tests.","tool_calls":[{"id":"1","type":"function","function":{"name":"edit_request","arguments":"{\"id\":\"r-list\",\"test_script\":\"pm.test('x', () => {});\"}"}}]}}]});
    let done = serde_json::json!({"choices":[{"message":{"role":"assistant","content":"Done."}}]});
    let (url, served) = provider(vec![("application/json", call.to_string()), ("application/json", done.to_string())]);
    let mut h = H::new(Section::Ai);
    compat(&mut h, &url);
    h.app.ai.target = Some(("c-orders".into(), "r-list".into()));
    ai::send(&mut h.app, "hi".into(), "my token is eyJhbGciOiJIUzI1NiJ9.demo".into());
    h.wait("approval", |a| a.ai.entries.iter().any(|e| matches!(e, ai::Entry::Approval { preview: Some(ai::Preview::Diff(d)), .. } if d.contains("+pm.test('x'"))));
    let script = |a: &AppState| match a.collection("c-orders").unwrap().find("r-list") { Some(Item::Request(r)) => r.scripts.post_response.clone(), _ => panic!() };
    assert!(!script(&h.app).contains("pm.test('x'"), "nothing changes before approval");
    let i = h.app.ai.entries.iter().position(|e| matches!(e, ai::Entry::Approval { .. })).unwrap();
    ai::decide(&mut h.app, i, true);
    h.wait("done", |a| !a.ai.busy());
    assert!(script(&h.app).contains("pm.test('x'"));
    let posted = served.join().unwrap();
    assert!(posted.iter().all(|p| !p.contains("eyJhbGciOiJIUzI1NiJ9")), "secret variable value was sent");
}

#[test]
fn streaming_chat_appends_deltas_and_stop_declines() {
    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"lo\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
    let (url, served) = provider(vec![("text/event-stream", sse.into())]);
    let mut h = H::new(Section::Ai);
    compat(&mut h, &url);
    h.app.ai.chat_only = true;
    ai::send(&mut h.app, "hi".into(), "hi".into());
    h.wait("reply", |a| !a.ai.busy());
    assert!(matches!(h.app.ai.entries.last(), Some(ai::Entry::Assistant(t)) if t == "Hello"), "stream result");
    served.join().unwrap();

    let call = serde_json::json!({"choices":[{"message":{"role":"assistant","content":"","tool_calls":[{"id":"1","type":"function","function":{"name":"send_request","arguments":"{\"id\":\"r-list\"}"}}]}}]});
    let (url, served) = provider(vec![("application/json", call.to_string())]);
    ai::clear(&mut h.app);
    h.app.ai.chat_only = false;
    compat(&mut h, &url);
    ai::send(&mut h.app, "send it".into(), "send it".into());
    h.wait("approval", |a| a.ai.entries.iter().any(|e| matches!(e, ai::Entry::Approval { preview: Some(_), .. })));
    ai::stop(&mut h.app);
    assert!(!h.app.ai.busy());
    assert!(h.app.ai.entries.iter().any(|e| matches!(e, ai::Entry::Approval { approved: Some(false), reply: None, .. })));
    served.join().unwrap();
}
