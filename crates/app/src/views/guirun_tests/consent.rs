//! Nothing in a workspace folder may send by itself; spec sync writes only where saving is allowed.
//! From the second review's probes.
use crate::{demo, state::*, views::{apispecs::sync, header}};
use packet_core::{store::Store, *};
use packet_engine::monitor::Monitor;
use eframe::egui;
use std::{io::{Read, Write}, path::{Path, PathBuf}, sync::{Arc, atomic::{AtomicUsize, Ordering}}, time::{Duration, Instant}};

struct H { app: AppState, rt: Arc<tokio::runtime::Runtime>, dir: PathBuf }
impl Drop for H { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.dir); } }

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("packet-consent-{name}-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
fn state(rt: &tokio::runtime::Runtime, dir: &Path, persist: bool) -> AppState {
    let (store, ws) = crate::state::workspace::load(dir).unwrap();
    AppState::new(store, ws, AppSettings::default(), rt.handle().clone(), egui::Context::default(), persist)
}
impl H {
    fn open(dir: PathBuf, persist: bool) -> Self {
        let rt = Arc::new(tokio::runtime::Runtime::new().unwrap());
        let app = state(&rt, &dir, persist);
        Self { app, rt, dir }
    }
    fn pump(&mut self, ms: u64) {
        let s = Instant::now();
        while s.elapsed() < Duration::from_millis(ms) { self.app.drain(); std::thread::sleep(Duration::from_millis(20)); }
    }
    /// A second start of the app on the same folder.
    fn reopen(&mut self) { self.app = state(&self.rt, &self.dir, true); }
}
fn server() -> (String, Arc<AtomicUsize>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    std::thread::spawn(move || for s in l.incoming() {
        let Ok(mut s) = s else { break };
        h.fetch_add(1, Ordering::SeqCst);
        let mut buf = vec![0; 8192];
        let _ = s.read(&mut buf);
        let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}");
    });
    (url, hits)
}
/// What auto save or the Save button does with an edit.
fn edit_here(h: &mut H, script: &str) {
    let Item::Request(r) = h.app.collection("c-ping").unwrap().items[0].clone() else { panic!() };
    let mut r = *r;
    r.scripts.pre_request = script.into();
    assert!(h.app.upsert_request("c-ping", None, r));
}

/// What a `git pull` does: the file on disk changes and Packet takes it in.
fn edit_outside(h: &mut H, from: &str, to: &str) {
    let file = yaml_files(&h.dir).into_iter().find(|p| std::fs::read_to_string(p).unwrap().contains(from)).expect("file with the text");
    let text = std::fs::read_to_string(&file).unwrap().replace(from, to);
    std::fs::write(file, text).unwrap();
}

#[test]
fn own_edits_keep_a_monitor_running_and_outside_ones_pause_it() {
    let (url, hits) = server();
    let mut h = H::open(received(&url), true);
    h.app.confirm = None;
    enable(&mut h, "m");
    h.pump(1500);
    let paused = |h: &H| h.app.monitors.paused_here(&h.app, &h.app.monitors.monitors[0]);

    edit_here(&mut h, "console.log('mine')");
    h.pump(3500);
    assert!(!paused(&h) && h.app.monitors.scheduled(), "the user's own edit must not ask");
    h.reopen();
    h.pump(500);
    assert!(!paused(&h) && h.app.confirm.is_none(), "the same after a restart");

    let before = hits.load(Ordering::SeqCst);
    edit_outside(&mut h, "console.log('mine')", "console.log('theirs')");
    h.app.sync_outside();
    assert!(paused(&h));
    // A save here afterwards must not adopt what came from outside.
    let c = h.app.collection("c-ping").unwrap().clone();
    h.app.upsert_collection(c);
    assert!(paused(&h), "an unrelated save approved the outside script");
    h.pump(3500);
    assert!(!h.app.monitors.scheduled());
    assert_eq!(hits.load(Ordering::SeqCst), before, "a paused monitor sent");
    let notice = h.app.confirm.take().expect("a notice");
    assert!(notice.body.contains("changed outside Packet") && notice.body.contains("request \u{201c}p\u{201d}"), "{}", notice.body);

    enable(&mut h, "m");
    h.pump(500);
    assert!(!paused(&h) && h.app.monitors.scheduled(), "approving again resumes");

    // A change made while Packet was closed.
    edit_outside(&mut h, "console.log('theirs')", "console.log('later')");
    h.reopen();
    h.pump(500);
    assert!(paused(&h) && !h.app.monitors.scheduled());
    let m = h.app.monitors.monitors[0].clone();
    assert_eq!(h.app.monitors.changes(&h.app, &m), Some(vec!["request \u{201c}p\u{201d}".to_owned()]));
}

/// A folder as it arrives by git: a monitor and a timed specification link.
fn received(url: &str) -> PathBuf {
    let dir = tmp("received");
    let (store, _) = Store::open(&dir).unwrap();
    for e in &demo::workspace().environments { store.save_environment(e).unwrap(); }
    let mut c = Collection { name: "Ping".into(), spec: Some(SpecLink { source: format!("{url}/spec"), poll_minutes: 1, ..Default::default() }), ..Default::default() };
    c.id = "c-ping".into();
    c.items.push(Item::Request(Box::new(Request { name: "p".into(), method: "GET".into(), url: format!("{url}/ping"), ..Default::default() })));
    store.save_collection(&c).unwrap();
    std::fs::write(dir.join("monitors.json"), r#"[{"id":"m","name":"m","collection":"c-ping","every_minutes":1,"enabled":true}]"#).unwrap();
    dir
}
fn enable(h: &mut H, id: &str) {
    let mut s = std::mem::take(&mut h.app.monitors);
    s.enable(&mut h.app, id);
    h.app.monitors = s;
}

#[test]
fn opening_a_workspace_sends_nothing_until_allowed_here() {
    let (url, hits) = server();
    let mut h = H::open(received(&url), true);
    h.pump(1500);
    assert_eq!(hits.load(Ordering::SeqCst), 0, "sent without being asked");
    let m: Monitor = h.app.monitors.monitors[0].clone();
    assert!(h.app.monitors.paused_here(&h.app, &m));
    assert!(sync::polling_paused(&mut h.app, "c-ping"));
    let notice = h.app.confirm.take().expect("a visible notice");
    assert!(notice.body.contains("monitor") && notice.body.contains("specification"), "{}", notice.body);
    (notice.on_ok)(&mut h.app);
    assert_eq!(h.app.section, Section::Monitors);
    h.pump(300);
    assert_eq!(hits.load(Ordering::SeqCst), 0, "the notice enables nothing");

    // One click still runs it by hand.
    let mut s = std::mem::take(&mut h.app.monitors);
    s.run_now(&mut h.app, "m");
    h.app.monitors = s;
    h.pump(1000);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    enable(&mut h, "m");
    sync::enable_polling(&mut h.app, "c-ping");
    h.reopen();
    h.pump(1500);
    assert!(h.app.confirm.is_none(), "asked only once");
    let m = h.app.monitors.monitors[0].clone();
    assert!(!h.app.monitors.paused_here(&h.app, &m) && !sync::polling_paused(&mut h.app, "c-ping"));
    assert!(std::fs::read_to_string(Store::app_dir().join("consent.json")).unwrap().contains("target hosts"));
    assert!(!h.dir.join("consent.json").exists(), "the agreement stays on this computer");

    // A changed target, source or schedule needs a new yes.
    h.app.collection_mut("c-ping").unwrap().spec.as_mut().unwrap().source = "http://elsewhere.invalid/spec".into();
    assert!(sync::polling_paused(&mut h.app, "c-ping"));
    let Item::Request(r) = &mut h.app.collection_mut("c-ping").unwrap().items[0] else { panic!() };
    r.url = "http://elsewhere.invalid/ping".into();
    assert!(h.app.monitors.paused_here(&h.app, &m));
    assert!(h.app.monitors.paused_here(&h.app, &Monitor { every_minutes: 5, ..m.clone() }));
}

#[test]
fn a_replaced_state_stops_its_schedule() {
    let (url, hits) = server();
    let mut h = H::open(received(&url), true);
    enable(&mut h, "m");
    h.pump(1000);
    assert!(hits.load(Ordering::SeqCst) >= 1, "an allowed monitor runs");
    let other = tmp("other");
    let (store, ws) = crate::state::workspace::load(&other).unwrap();
    header::install(&mut h.app, store, ws);
    assert!(h.app.monitors.monitors.is_empty());
    let _ = std::fs::remove_dir_all(other);
}

fn yaml_files(root: &Path) -> Vec<PathBuf> {
    let (mut out, mut stack) = (vec![], vec![root.to_owned()]);
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            if e.path().is_dir() { stack.push(e.path()) } else if e.path().extension().is_some_and(|x| x == "yaml") { out.push(e.path()) }
        }
    }
    out
}

#[test]
fn a_read_only_workspace_is_not_written_by_spec_sync() {
    let dir = tmp("old");
    std::fs::create_dir_all(dir.join("collections")).unwrap();
    let c = Collection { id: "c-old".into(), name: "Old".into(), spec: Some(SpecLink { source: "s.yaml".into(), ..Default::default() }), ..Default::default() };
    std::fs::write(dir.join("collections/c-old.json"), serde_json::to_vec(&c).unwrap()).unwrap();
    let mut h = H::open(dir, false);
    assert!(h.app.files.read_only);
    assert!(!sync::link(&mut h.app, "c-old", "spec.yaml", Some("x")));
    sync::set_poll(&mut h.app, "c-old", 5);
    sync::unlink_now(&mut h.app, "c-old");
    sync::undo(&mut h.app, "c-old");
    sync::open_review(&mut h.app, "c-old", "openapi: 3.0.0\ninfo: {title: S, version: '1'}\npaths: {}\n".into());
    sync::apply(&mut h.app);
    assert!(yaml_files(&h.dir).is_empty() && !h.dir.join("sync").exists());
    let spec = h.app.collection("c-old").unwrap().spec.clone().unwrap();
    assert_eq!((spec.source.as_str(), spec.poll_minutes), ("s.yaml", 0));
}

fn doc(param: &str) -> String {
    serde_json::json!({ "openapi": "3.0.0", "info": { "title": "S", "version": "1" }, "paths": { "/a": { "get": { "summary": "A",
        "parameters": [{ "name": param, "in": "query", "required": true, "schema": { "type": "string" } }],
        "responses": { "200": { "description": "ok" } } } } } }).to_string()
}

#[test]
fn applying_a_spec_change_is_not_reverted_by_an_open_edited_tab() {
    let dir = tmp("tabs");
    let mut c = packet_convert::import::import_bytes("s.json", doc("old").as_bytes()).unwrap().collections.remove(0);
    c.id = "c-spec".into();
    Store::open(&dir).unwrap().0.save_collection(&c).unwrap();
    std::fs::write(dir.join("s.json"), doc("old")).unwrap();
    let mut h = H::open(dir, false);
    assert!(sync::link(&mut h.app, "c-spec", "s.json", Some(&doc("old"))));
    let mut request = None;
    h.app.collection("c-spec").unwrap().walk(&mut |_, i| if matches!(i, Item::Request(_)) { request = Some(i.id().to_owned()) });
    h.app.open_request("c-spec", &request.unwrap(), true);
    let id = h.app.tabs[h.app.active].id;
    h.app.request_tab_mut(id).unwrap().draft.docs = "half typed note".into();
    sync::open_review(&mut h.app, "c-spec", doc("newparam"));
    sync::apply(&mut h.app);
    let has_new = |a: &AppState| serde_json::to_string(a.collection("c-spec").unwrap()).unwrap().contains("newparam");
    assert!(has_new(&h.app), "not applied");
    assert_eq!(h.app.request_tab_mut(id).unwrap().draft.docs, "half typed note", "the edit is kept");
    assert!(h.app.tab_clash(id), "the user is asked which to keep");
    let i = h.app.tab_index(id).unwrap();
    h.app.save_tab(i, None);
    assert!(has_new(&h.app), "the applied change was reverted by saving the open tab");
}
