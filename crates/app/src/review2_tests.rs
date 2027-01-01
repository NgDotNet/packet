//! Defects found by the second review, and the guards against them.
use crate::{demo, state::*, views};
use packet_core::{store::Store, *};
use eframe::egui;
use std::time::{Duration, Instant};

struct H { app: AppState, dir: std::path::PathBuf, _rt: tokio::runtime::Runtime }

fn tmp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("packet-r2-{name}-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
impl H {
    fn open(dir: std::path::PathBuf, persist: bool) -> Self {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (store, ws) = crate::state::workspace::load(&dir).unwrap();
        let app = AppState::new(store, ws, AppSettings::default(), rt.handle().clone(), egui::Context::default(), persist);
        Self { app, dir, _rt: rt }
    }
    fn pump(&mut self, ms: u64) { let s = Instant::now(); while s.elapsed() < Duration::from_millis(ms) { self.app.drain(); std::thread::sleep(Duration::from_millis(20)); } }
}
fn demo_dir(name: &str) -> std::path::PathBuf {
    let dir = tmp(name);
    let (store, _) = Store::open(&dir).unwrap();
    let ws = demo::workspace();
    for c in &ws.collections { store.save_collection(c).unwrap(); }
    for e in &ws.environments { store.save_environment(e).unwrap(); }
    dir
}
fn yaml_files(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = vec![];
    let mut stack = vec![root.to_owned()];
    while let Some(d) = stack.pop() { for e in std::fs::read_dir(d).into_iter().flatten().flatten() { if e.path().is_dir() { stack.push(e.path()) } else if e.path().extension().is_some_and(|x| x == "yaml") { out.push(e.path()) } } }
    out
}
fn old_dir(name: &str) -> std::path::PathBuf {
    let dir = tmp(name);
    std::fs::create_dir_all(dir.join("collections")).unwrap();
    let mut c = Collection { name: "Old".into(), ..Default::default() };
    c.id = "c-old".into();
    c.items.push(Item::Request(Box::new(Request { id: "r1".into(), name: "One".into(), method: "GET".into(), url: "http://a.invalid/x".into(), ..Default::default() })));
    std::fs::write(dir.join("collections/c-old.json"), serde_json::to_vec(&c).unwrap()).unwrap();
    dir
}

#[test]
fn readonly_spec_link_writes_nothing() {
    let mut h = H::open(old_dir("ro-link"), false);
    assert!(h.app.files.read_only);
    let linked = views::apispecs::sync::link(&mut h.app, "c-old", "spec.yaml", None);
    let y = yaml_files(&h.dir);
    assert!(!linked && y.is_empty(), "read-only workspace was written: linked={linked} {y:?}");
}

#[test]
fn readonly_drafts_survive_convert() {
    let mut h = H::open(old_dir("ro-draft"), false);
    h.app.files.ask_convert = false;
    h.app.open_request("c-old", "r1", true);
    let id = h.app.tabs[h.app.active].id;
    h.app.request_tab_mut(id).unwrap().draft.url = "http://a.invalid/typed-while-read-only".into();
    views::outside::convert_now(&mut h.app);
    let urls: Vec<String> = h.app.tabs.iter().filter_map(|t| match &t.kind { TabKind::Request(r) => Some(r.draft.url.clone()), _ => None }).collect();
    assert!(urls.iter().any(|u| u.ends_with("typed-while-read-only")), "draft lost on Convert: {urls:?}");
}

#[test]
fn foreign_json_does_not_lock_the_workspace() {
    let dir = demo_dir("foreign");
    std::fs::write(dir.join("collections/package.json"), r#"{"name":"x","version":"1.0.0"}"#).unwrap();
    let mut h = H::open(dir, false);
    if h.app.files.read_only { views::outside::convert_now(&mut h.app); }
    assert!(!h.app.files.read_only, "stays read-only even after Convert");
}

#[test]
fn saving_an_example_does_not_overwrite_an_undecided_outside_change() {
    let mut h = H::open(demo_dir("clash"), false);
    h.app.open_request("c-orders", "r-list", true);
    let id = h.app.tabs[h.app.active].id;
    h.app.request_tab_mut(id).unwrap().draft.url.push_str("/mine");
    let file = yaml_files(&h.dir).into_iter().find(|p| std::fs::read_to_string(p).unwrap().contains("r-list") && !p.ends_with("collection.yaml") && !p.ends_with("folder.yaml")).unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    let url_line = text.lines().find(|l| l.starts_with("url:")).unwrap().to_owned();
    std::fs::write(&file, text.replace(&url_line, "url: http://theirs.invalid/edit")).unwrap();
    h.app.sync_outside();
    assert_eq!(h.app.files.clashes.len(), 1, "expected a pending decision");
    // The user decides later and adds an example from the response menu.
    let tab = h.app.tabs.remove(h.app.active);
    let TabKind::Request(mut r) = tab.kind else { panic!() };
    let e = views::examples::blank(&r.draft);
    views::examples::store(&mut h.app, &mut r, e);
    let now = std::fs::read_to_string(&file).unwrap();
    assert!(now.contains("theirs.invalid"), "outside edit silently overwritten:\n{now}");
}

#[test]
fn switching_workspace_keeps_or_asks_about_unsaved_editors() {
    let mut h = H::open(demo_dir("switch"), false);
    let env = h.app.ws.environments[0].id.clone();
    h.app.open_env(Some(&env), true);
    if let TabKind::Env(e) = &mut h.app.tabs[h.app.active].kind { e.draft.name = "typed but not saved".into(); }
    let first = h.dir.clone();
    views::header::open_workspace(&mut h.app, demo_dir("other"), None);
    assert!(h.app.confirm.is_some() || h.app.files.read_only, "switched without asking");
    views::header::open_workspace(&mut h.app, first, None);
}

#[test]
fn applying_a_spec_change_is_not_reverted_by_an_open_edited_tab() {
    let spec = |d: &str| format!(r#"{{"openapi":"3.0.0","info":{{"title":"S","version":"1"}},"paths":{{"/a":{{"get":{{"summary":"A","parameters":[{{"name":"{d}","in":"query","required":true,"schema":{{"type":"string"}}}}],"responses":{{"200":{{"description":"ok"}}}}}}}}}}}}"#);
    let dir = demo_dir("sync");
    let mut c = packet_convert::import::import_bytes("s.json", spec("old").as_bytes()).unwrap().collections.remove(0);
    c.id = "c-spec".into();
    Store::open(&dir).unwrap().0.save_collection(&c).unwrap();
    std::fs::write(dir.join("s.json"), spec("old")).unwrap();
    let mut h = H::open(dir, false);
    assert!(views::apispecs::sync::link(&mut h.app, "c-spec", "s.json", Some(&spec("old"))));
    let mut req = None;
    h.app.collection("c-spec").unwrap().walk(&mut |_, i| if matches!(i, Item::Request(_)) { req = Some(i.id().to_owned()) });
    h.app.open_request("c-spec", &req.unwrap(), true);
    let id = h.app.tabs[h.app.active].id;
    h.app.request_tab_mut(id).unwrap().draft.docs = "half typed note".into();
    views::apispecs::sync::open_review(&mut h.app, "c-spec", spec("newparam"));
    views::apispecs::sync::apply(&mut h.app);
    // The edited tab asks which to keep; until then saving it changes nothing.
    assert!(h.app.tab_clash(id), "no choice offered");
    let i = h.app.tab_index(id).unwrap();
    assert!(!h.app.save_tab(i, None));
    let now = serde_json::to_string(h.app.collection("c-spec").unwrap()).unwrap();
    assert!(now.contains("newparam"), "the applied change was silently reverted by saving the open tab");
    let (_, disk) = Store::open_read_only(&h.dir).unwrap();
    assert!(serde_json::to_string(&disk.collections).unwrap().contains("newparam"));
}

#[test]
fn mock_server_of_a_left_workspace_is_stopped() {
    let dir = demo_dir("mock2");
    let mut c = Collection { name: "M".into(), ..Default::default() };
    c.id = "c-m".into();
    c.items.push(Item::Request(Box::new(Request { name: "p".into(), url: "http://x/a".into(), examples: vec![Example { id: "e".into(), name: "ok".into(), status: 200, method: "GET".into(), url: "http://x/a".into(), ..Default::default() }], ..Default::default() })));
    Store::open(&dir).unwrap().0.save_collection(&c).unwrap();
    let mut h = H::open(dir, false);
    let mut s = std::mem::take(&mut h.app.mocks);
    s.sync(&mut h.app);
    s.open_collection(&h.app, "c-m");
    let sel = s.selected.clone();
    s.mocks[0].port = 0;
    s.start(&mut h.app, &sel);
    h.app.mocks = s;
    h.pump(1000);
    let (addr, err) = h.app.mocks.servers.values().next().map(|s| (s.addr, s.error.clone())).unwrap_or_default();
    let addr = addr.unwrap_or_else(|| panic!("mock not running: {err:?}"));
    let (store, ws) = crate::state::workspace::load(&demo_dir("other")).unwrap();
    views::header::install(&mut h.app, store, ws);
    views::mocks::check_workspace(&mut h.app);
    h.pump(800);
    assert!(std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_err(), "mock of the closed workspace still listens on {addr}");
}

#[test]
fn a_left_workspace_has_no_schedule_and_its_late_results_are_dropped() {
    let mut h = H::open(demo_dir("sched"), false);
    let mut m = std::mem::take(&mut h.app.monitors);
    m.monitors = vec![packet_engine::monitor::Monitor { id: "m".into(), name: "m".into(), collection: "c-orders".into(), every_minutes: 60, enabled: true, ..Default::default() }];
    m.enable(&mut h.app, "m");
    assert!(m.scheduled());
    h.app.monitors = m;
    let leaving = h.app.files.leaving.clone();
    h.app.bg.spawn(async { tokio::time::sleep(Duration::from_millis(200)).await }, |app, _| app.ws.name = "late result".into());
    let (store, ws) = crate::state::workspace::load(&demo_dir("next")).unwrap();
    views::header::install(&mut h.app, store, ws);
    assert!(!h.app.monitors.scheduled() && leaving.is_cancelled() && !h.app.files.leaving.is_cancelled());
    h.pump(600);
    assert_ne!(h.app.ws.name, "late result");
}

#[test]
fn a_read_only_store_refuses_every_write() {
    let dir = old_dir("frozen");
    let (store, ws) = Store::open_read_only(&dir).unwrap();
    let c = ws.collections[0].clone();
    let refused = [store.save_collection(&c), store.save_collection_force(&c), store.save_environment(&Environment::default()), store.save_misc(&ws), store.save_misc_force(&ws),
        store.save_version(&c, "v"), store.restore("x"), store.delete_collection(&c.id), store.delete_environment("x"), store.delete_history(&[]),
        store.append_history(&HistoryEntry { id: new_id(), at_ms: 0, request: Request::default(), status: None, total_ms: 0.0, response: None })];
    for r in refused { assert!(r.unwrap_err().to_string().contains("read-only")); }
    assert_eq!(std::fs::read_dir(dir.join("collections")).unwrap().count(), 1);
    assert!(yaml_files(&dir).is_empty() && !dir.join("history.jsonl").exists() && !dir.join("versions").exists());
    // Converting lifts it; looking at an open workspace does not lock it.
    let (store, ws) = Store::open(&dir).unwrap();
    Store::open_read_only(&dir).unwrap();
    store.save_collection(&ws.collections[0]).unwrap();
}

#[test]
fn drafts_survive_undoing_the_conversion() {
    let mut h = H::open(old_dir("undo"), false);
    views::outside::convert_now(&mut h.app);
    h.app.open_request("c-old", "r1", true);
    let id = h.app.tabs[h.app.active].id;
    h.app.request_tab_mut(id).unwrap().draft.url = "http://a.invalid/kept".into();
    views::outside::undo_conversion(&mut h.app);
    let confirm = h.app.confirm.take().unwrap();
    (confirm.on_ok)(&mut h.app);
    assert!(h.app.files.read_only);
    views::outside::convert_now(&mut h.app);
    assert!(h.app.tabs.iter().any(|t| matches!(&t.kind, TabKind::Request(r) if r.draft.url.ends_with("/kept") && r.dirty())));
}

#[test]
fn typed_credentials_are_named_and_never_shown() {
    let basic = Auth::Basic { username: "u".into(), password: "hunter2".into() };
    let referenced = Auth::Bearer { token: "{{token}}".into() };
    let item = |name: &str, auth: Auth, headers: Vec<KeyValue>| Item::Request(Box::new(Request { name: name.into(), auth, headers, ..Default::default() }));
    let c = Collection { name: "Shop".into(), items: vec![item("Typed", basic, vec![]), item("Referenced", referenced, vec![]),
        item("Header", Auth::None, vec![KeyValue::new("Authorization", "Bearer abc")]), item("Plain", Auth::None, vec![KeyValue::new("Accept", "json")])], ..Default::default() };
    assert_eq!(packet_core::store::typed_credentials(&[c]), ["Shop / Typed", "Shop / Header"]);
}
