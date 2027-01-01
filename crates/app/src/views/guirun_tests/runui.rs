//! Tags, prompts, report details, named mocks and specification sync.
use super::*;
use crate::views::{apispecs::{self, sync}, mocks};
use packet_engine::mock::{ManualRoute, Source};

fn request<'a>(h: &'a mut Harness, id: &str) -> &'a mut Request {
    let Some(Item::Request(r)) = h.app.collection_mut("c-orders").and_then(|c| c.find_mut(id)) else { panic!("no request {id}") };
    r
}

fn run_runner(h: &mut Harness, edit: impl FnOnce(&mut runner::Config)) {
    let mut s = std::mem::take(&mut h.app.runner);
    edit(&mut s.cfg);
    s.start(&mut h.app);
    h.app.runner = s;
}
fn finished(h: &mut Harness) {
    h.wait("run", |a| a.runner.run.as_ref().is_some_and(|r| !r.running));
}

#[test]
fn runner_filters_by_tag_asks_once_keeps_details_and_writes_variables_back() {
    let mut h = Harness::new(&server());
    request(&mut h, "r-get").tags = vec!["smoke".into()];
    let create = request(&mut h, "r-create");
    create.tags = vec!["smoke".into(), "slow".into()];
    let list = request(&mut h, "r-list");
    list.tags = vec!["smoke".into()];
    list.headers = vec![KeyValue::new("X-Code", "{{?Code}}")];
    list.scripts.post_response = "pm.environment.set('seen', 'yes');".into();
    h.app.ws.collections[0].environments = vec![Environment { id: "ce".into(), name: "Local".into(), variables: vec![Variable { key: "seen".into(), value: "no".into(), ..Default::default() }], ..Default::default() }];
    h.app.target = Some(Target { collection: "c-orders".into(), folder: None });
    h.open(Section::Runner);

    run_runner(&mut h, |c| { c.tags_include = vec!["smoke".into()]; c.tags_exclude = vec!["slow".into()]; c.report_details = true; c.collection_env = "ce".into(); });
    assert!(h.app.runner.run.is_none(), "nothing is sent before the prompt is answered");
    assert_eq!(h.app.asks.open.as_ref().unwrap().fields, [("Code".to_owned(), String::new())]);
    h.frame();
    assert_eq!(h.app.runner.planned(&h.app), ["r-list", "r-get"]);

    h.app.asks.open.as_mut().unwrap().fields[0].1 = "4711".into();
    h.app.answer_prompts();
    finished(&mut h);
    let run = h.app.runner.run.as_ref().unwrap();
    assert_eq!(run.error, None);
    let report = run.report.as_ref().unwrap();
    assert_eq!(report.requests, 2);
    let detail = report.steps[0].detail.as_ref().expect("details kept");
    assert!(detail.request_headers.iter().any(|x| x.key == "X-Code"));
    assert!(detail.response_body.contains("ok"));
    // The collection environment owned the key, so the change went there and not into Staging.
    assert_eq!(h.app.ws.collections[0].environments[0].variables[0].value, "yes");
    assert!(h.app.active_env().unwrap().variables.iter().all(|v| v.key != "seen"));
    assert!(h.app.ws.collection_envs.is_empty(), "the run's environment choice is not kept");
    let saved = std::fs::read_to_string(h.dir.join("runner_history.json")).unwrap();
    assert!(saved.contains("response_headers") && !saved.contains("eyJhbGciOiJIUzI1NiJ9"));
    for format in ["json", "html"] { assert!(packet_engine::runner::export(&h.app.runner.history[0].report, format).unwrap().contains("X-Code")); }
    h.app.runner.selected = Some(0);
    for view in [runner::View::Request, runner::View::Response, runner::View::Body] { h.app.runner.view = view; h.frame(); }
    h.app.runner.tab = runner::Tab::History;
    h.frame();
}

#[test]
fn runner_says_when_a_script_stopped_the_run() {
    let mut h = Harness::new(&server());
    request(&mut h, "r-list").scripts.post_response = "pm.execution.stopRun();".into();
    h.app.target = Some(Target { collection: "c-orders".into(), folder: None });
    h.open(Section::Runner);
    run_runner(&mut h, |_| {});
    finished(&mut h);
    let report = h.app.runner.run.as_ref().unwrap().report.clone().unwrap();
    assert_eq!(report.stopped_by.as_deref(), Some("List orders"));
    assert_eq!(report.requests, 1);
}

#[test]
fn monitors_and_load_tests_refuse_prompts_instead_of_hanging() {
    let mut h = Harness::new(&server());
    request(&mut h, "r-list").url = "{{base_url}}/{{?Code}}".into();
    h.app.target = Some(Target { collection: "c-orders".into(), folder: None });
    h.open(Section::Performance);
    let mut s = std::mem::take(&mut h.app.performance);
    s.start(&mut h.app);
    h.app.performance = s;
    let live = h.app.performance.live.as_ref().unwrap();
    assert!(!live.running && live.error.as_ref().unwrap().contains("{{?Code}}"));
    h.open(Section::Monitors);
    let mut s = std::mem::take(&mut h.app.monitors);
    s.new_draft(&h.app, Some("c-orders".into()));
    assert!(s.commit(&mut h.app).unwrap_err().contains("{{?Code}}"));
    assert!(s.monitors.is_empty());
    h.app.monitors = s;
}

#[test]
fn a_mock_example_opens_in_the_example_editor() {
    let mut h = Harness::new("http://unused");
    let e = Example { id: "x".into(), name: "up".into(), status: 200, ..Default::default() };
    request(&mut h, "r-health").examples = vec![e.clone()];
    crate::views::mocks::open_example(&mut h.app, "c-orders", "r-health", e);
    assert_eq!(h.app.section, Section::Collections);
    let id = h.app.tabs[h.app.active].id;
    assert_eq!(h.app.request_tab_mut(id).unwrap().view.editor.as_ref().unwrap().draft.name, "up");
    h.frame();
}

fn with_mocks(h: &mut Harness, f: impl FnOnce(&mut mocks::State, &mut AppState)) {
    let mut s = std::mem::take(&mut h.app.mocks);
    f(&mut s, &mut h.app);
    h.app.mocks = s;
    h.frame();
}

#[test]
fn old_mock_settings_become_named_mocks_and_hand_routes_answer_by_rule() {
    let mut h = Harness::new("http://unused");
    let old = serde_json::json!({ "servers": { "c-orders": { "port": 4555, "delay_ms": 3 } }, "variable": "mock_url" });
    std::fs::write(h.dir.join("mocks.json"), old.to_string()).unwrap();
    h.open(Section::Mocks);
    let d = &h.app.mocks.mocks[0];
    assert_eq!((d.name.as_str(), d.port, d.options.delay_ms), ("Orders API", 4555, 3));
    assert_eq!(h.app.mocks.cfg.variable, "mock_url");

    let mut plain = mocks::new_response("plain");
    plain.body = "plain".into();
    let mut gated = mocks::new_response("gated");
    gated.body = "gated".into();
    gated.rules = vec![MockRule { target: "header".into(), key: "x-tenant".into(), op: "equals".into(), value: "acme".into() }];
    let mut id = String::new();
    with_mocks(&mut h, |s, app| {
        id = s.add("Stub".into(), Source::Routes { routes: vec![ManualRoute { method: "GET".into(), path: "/items/:id".into(), responses: vec![plain, gated] }] }, None);
        s.select(id.clone());
        s.definition(&id).unwrap().port = 0;
        s.start(app, &id);
    });
    h.wait("mock", |a| a.mocks.servers[&id].running());
    let addr = h.app.mocks.servers[&id].addr.unwrap();
    assert!(call(addr, "GET /items/7 HTTP/1.1\r\nHost: x\r\nX-Tenant: acme\r\nConnection: close\r\n\r\n").ends_with("gated"));
    assert!(call(addr, "GET /items/7 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").ends_with("plain"));
    h.wait("hits", |a| a.mocks.servers[&id].hits.len() == 2);
    let trace = &h.app.mocks.servers[&id].hits[0].trace;
    assert!(trace[0].starts_with("chose") && trace.iter().any(|t| t.contains("x-tenant") && t.contains("not met")), "{trace:?}");
    h.app.mocks.hit = Some(0);
    for tab in [mocks::Tab::Log, mocks::Tab::Routes, mocks::Tab::Settings, mocks::Tab::Scenarios, mocks::Tab::Handler] { h.app.mocks.tab = tab; h.frame(); }

    with_mocks(&mut h, |s, _| s.duplicate(&id));
    let saved = packet_engine::mock::load(&h.dir).unwrap();
    assert_eq!(saved.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["Orders API", "Stub", "Stub copy"]);
    assert_ne!(saved[1].port, saved[2].port);
    with_mocks(&mut h, |s, app| s.ask_delete(app, &id));
    (h.app.confirm.take().unwrap().on_ok)(&mut h.app);
    assert_eq!(packet_engine::mock::load(&h.dir).unwrap().len(), 2);
    assert!(!h.app.mocks.servers.contains_key(&id));
}

#[test]
fn a_damaged_mock_file_is_reported_and_left_alone() {
    let mut h = Harness::new("http://unused");
    std::fs::write(h.dir.join("mock-servers.json"), "{ nope").unwrap();
    h.open(Section::Mocks);
    assert!(h.app.mocks.damaged.is_some());
    with_mocks(&mut h, |s, _| { s.add("New".into(), Source::Routes { routes: vec![] }, None); });
    assert_eq!(std::fs::read_to_string(h.dir.join("mock-servers.json")).unwrap(), "{ nope");
}

fn spec(summary: &str, extra: &str) -> String {
    format!("openapi: 3.0.3\ninfo: {{ title: Pets, version: '1' }}\nservers: [ {{ url: 'https://pets.example.com' }} ]\npaths:\n  /pets:\n    get:\n      summary: {summary}\n      parameters:\n        - {{ name: limit, in: query, schema: {{ type: integer, example: 10 }} }}\n      responses: {{ '200': {{ description: OK }} }}\n{extra}")
}

#[test]
fn sync_reviews_applies_keeps_edits_and_can_be_undone() {
    let mut h = Harness::new("http://unused");
    let old = spec("List pets", "  /old:\n    get:\n      summary: Old one\n      responses: { '200': { description: OK } }\n");
    let file = h.dir.join("pets.yaml");
    std::fs::write(&file, &old).unwrap();
    let mut c = packet_convert::import::openapi_with("pets.yaml", &old, &Default::default()).unwrap().collections.remove(0);
    c.id = "c-pets".into();
    c.variables.push(Variable { key: "key".into(), value: "s3cret-value".into(), secret: true, ..Default::default() });
    h.app.upsert_collection(c);
    h.open(Section::ApiSpecs);
    assert!(sync::link(&mut h.app, "c-pets", "pets.yaml", Some(&old)));
    // The user's own value for a parameter.
    let mine = |c: &Collection| { let mut v = None; c.walk(&mut |_, i| if let Item::Request(r) = i && let Some(p) = r.params.iter().find(|p| p.key == "limit") { v = Some(p.value.clone()); }); v.unwrap() };
    let c = h.app.collection_mut("c-pets").unwrap();
    fn set(items: &mut [Item]) { for i in items { match i { Item::Request(r) => for p in r.params.iter_mut().filter(|p| p.key == "limit") { p.value = "99".into(); }, Item::Folder(f) => set(&mut f.items) } } }
    set(&mut c.items);
    h.app.save_collection("c-pets");

    std::fs::write(&file, spec("List all pets", "  /new:\n    get:\n      summary: New one\n      responses: { '200': { description: OK } }\n")).unwrap();
    h.app.apispecs.page = apispecs::Page::Sync;
    sync::set_poll(&mut h.app, "c-pets", 5);
    sync::poll(&mut h.app);
    h.wait("poll", |a| a.apispecs.sync.found.contains("c-pets"));
    let before = h.app.collection("c-pets").unwrap().clone();
    assert_eq!(before.items.len(), h.app.collection("c-pets").unwrap().items.len(), "a check applies nothing");

    sync::check(&mut h.app, "c-pets");
    h.wait("review", |a| a.apispecs.sync.review.is_some());
    let review = h.app.apispecs.sync.review.as_ref().unwrap();
    use packet_convert::sync::Kind;
    let kinds: Vec<Kind> = review.plan.changes.iter().map(|c| c.kind).collect();
    assert!(kinds.contains(&Kind::Added) && kinds.contains(&Kind::Removed) && kinds.contains(&Kind::Changed), "{kinds:?}");
    assert!(review.preserve);
    assert!(review.plan.changes.iter().filter(|c| c.kind == Kind::Removed).all(|c| !review.accepted(c)));
    h.frame();
    sync::apply(&mut h.app);
    let (id, summary) = h.app.apispecs.sync.done.clone().expect("summary");
    assert_eq!(id, "c-pets");
    assert_eq!((summary.added, summary.removed), (1, 0));
    let names = |a: &AppState| { let mut n = vec![]; a.collection("c-pets").unwrap().walk(&mut |_, i| if let Item::Request(r) = i { n.push(r.name.clone()); }); n };
    let now = names(&h.app);
    assert!(now.contains(&"New one".to_owned()) && now.contains(&"Old one".to_owned()) && now.contains(&"List all pets".to_owned()), "{now:?}");
    assert_eq!(mine(h.app.collection("c-pets").unwrap()), "99");
    assert!(!h.app.apispecs.sync.found.contains("c-pets"));
    let snapshot = std::fs::read_to_string(h.dir.join("sync/previous/c-pets.json")).unwrap();
    assert!(!snapshot.contains("s3cret-value"), "secrets stay out of the snapshot");
    h.frame();

    sync::undo(&mut h.app, "c-pets");
    let c = h.app.collection("c-pets").unwrap();
    assert_eq!(names(&h.app).len(), 2);
    assert_eq!(c.variables.iter().find(|v| v.key == "key").unwrap().value, "s3cret-value");
    assert_eq!(std::fs::read_to_string(h.dir.join("sync/c-pets.spec")).unwrap(), old);

    sync::unlink_now(&mut h.app, "c-pets");
    assert!(h.app.collection("c-pets").unwrap().spec.is_none());
    assert_eq!(names(&h.app).len(), 2, "unlinking keeps the requests");
}

#[test]
fn a_missing_document_is_an_error_and_a_url_creates_a_specification() {
    let mut h = Harness::new("http://unused");
    h.open(Section::ApiSpecs);
    assert!(sync::link(&mut h.app, "c-orders", "nowhere.yaml", None));
    sync::check(&mut h.app, "c-orders");
    h.wait("failure", |a| a.apispecs.sync.errors.contains_key("c-orders"));
    assert!(h.app.apispecs.sync.review.is_none());
    let url = server();
    apispecs::from_url(&mut h.app, format!("{url}/api.json"));
    h.wait("download", |a| !a.apispecs.fetching);
    assert_eq!(h.app.apispecs.current.as_deref(), Some("api.json"));
    apispecs::from_url(&mut h.app, "ftp://example.com/x".into());
    h.wait("refused", |a| !a.apispecs.fetching);
    assert_eq!(h.app.apispecs.files.len(), 1);
}

#[test]
fn an_imported_specification_can_be_linked_with_its_baseline() {
    let mut h = Harness::new("http://unused");
    let text = spec("List pets", "");
    let file = h.dir.join("pets.yaml");
    std::fs::write(&file, &text).unwrap();
    let mut c = packet_convert::import::openapi_with("pets.yaml", &text, &Default::default()).unwrap().collections.remove(0);
    c.id = "c-pets".into();
    h.app.upsert_collection(c);
    sync::offer_link_source(&mut h.app, "c-pets".into(), file.display().to_string());
    (h.app.confirm.take().expect("offer").on_ok)(&mut h.app);
    h.wait("baseline", |a| a.collection("c-pets").and_then(|c| c.spec.as_ref()).is_some_and(|l| !l.applied_hash.is_empty()));
    assert_eq!(std::fs::read_to_string(h.dir.join("sync/c-pets.spec")).unwrap(), text);
    sync::check(&mut h.app, "c-pets");
    h.wait("review", |a| a.apispecs.sync.review.is_some());
    assert!(h.app.apispecs.sync.review.as_ref().unwrap().plan.changes.is_empty(), "a fresh import differs from nothing");
}

/// Serves one OpenAPI document at every address.
fn spec_server(body: String) -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/pets.yaml", l.local_addr().unwrap());
    std::thread::spawn(move || for s in l.incoming() {
        let Ok(mut s) = s else { break };
        let _ = s.read(&mut [0; 8192]);
        let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/yaml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    });
    url
}

#[test]
fn a_mock_is_made_from_a_specification_on_the_web() {
    let mut h = Harness::new("http://unused");
    let create = |h: &mut Harness, source: &str| {
        let mut s = std::mem::take(&mut h.app.mocks);
        s.create(&mut h.app, mocks::NewMock { kind: mocks::NewKind::OpenApi, source: source.into(), ..Default::default() });
        h.app.mocks = s;
        h.wait("download", |a| a.mocks.new.as_ref().is_none_or(|n| !n.busy));
    };
    create(&mut h, &spec_server("just text".into()));
    assert!(h.app.mocks.new.as_ref().unwrap().error.is_some() && h.app.mocks.mocks.iter().all(|m| !matches!(m.source, Source::OpenApi { .. })));

    create(&mut h, &spec_server(spec("List pets", "")));
    assert!(h.app.mocks.new.is_none());
    let id = h.app.mocks.mocks.iter().find(|m| matches!(m.source, Source::OpenApi { .. })).expect("a mock").id.clone();
    let mut s = std::mem::take(&mut h.app.mocks);
    s.start(&mut h.app, &id);
    h.app.mocks = s;
    h.wait("mock", |a| a.mocks.servers.get(&id).is_some_and(|s| s.running()));
    let addr = h.app.mocks.servers[&id].addr.unwrap();
    assert!(call(addr, "GET /pets HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").starts_with("HTTP/1.1 200"));
    assert!(call(addr, "GET /none HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").starts_with("HTTP/1.1 404"));
}
