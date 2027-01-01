mod common;
use packet_core::{vault::{Secret, Vault}, *};
use packet_engine::{runner, scopes_for, write_environment};
use common::*;
use serde_json::json;
use std::sync::Arc;

async fn send(e: &packet_engine::Engine, c: &Collection, i: usize) -> packet_engine::SendResult {
    let ws = workspace(c);
    let located = c.locate(c.items[i].id()).unwrap();
    e.send(located, scopes_for(&ws, Some(c)), Default::default(), ws, Default::default()).await
}

#[tokio::test]
async fn scripts_variables_and_scope_write_back() {
    let (base, seen) = server(|_| None).await;
    let mut r = request("a", "{{base}}/users/:id");
    r.path_vars = vec![KeyValue::new("id", "{{uid}}")];
    r.headers = vec![KeyValue::new("X-Order", "{{order}}")];
    r.scripts.pre_request = "pm.variables.set('order', pm.variables.get('order') + '-request'); pm.environment.set('uid', '7');".into();
    r.scripts.post_response = "pm.test('status', () => pm.response.to.have.status(200)); pm.collectionVariables.set('path', pm.response.json().path);".into();
    let mut c = collection(vec![r]);
    c.variables = vec![Variable { key: "base".into(), value: base, ..Default::default() }];
    c.scripts.pre_request = "pm.variables.set('order', 'collection');".into();
    let out = send(&engine(), &c, 0).await;
    assert_eq!(out.error, None, "{:?}", out.console);
    assert!(out.tests.len() == 1 && out.tests[0].passed, "{:?}", out.tests);
    assert_eq!(seen.lock()[0].headers["x-order"], "collection-request");
    assert_eq!(seen.lock()[0].path, "/users/7");
    assert_eq!(out.scopes.environment["uid"], "7");
    assert_eq!(out.scopes.collection["path"], "/users/7");
}

#[tokio::test]
async fn failures_are_reported_not_thrown() {
    let out = send(&engine(), &collection(vec![request("a", "http://127.0.0.1:1/")]), 0).await;
    assert!(out.response.is_none() && out.error.is_some());
}

#[tokio::test]
async fn vault_values_only_reach_allowed_hosts_and_stay_out_of_results() {
    let (base, seen) = server(|_| None).await;
    let dir = std::env::temp_dir().join(format!("packet-engine-vault-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut v = Vault::unlock(&dir.join("v.json"), "pw").unwrap();
    v.secrets = vec![
        Secret { name: "local".into(), value: "s3cret-local".into(), domains: vec!["127.0.0.1".into()], enabled: true },
        Secret { name: "other".into(), value: "s3cret-other".into(), domains: vec!["example.com".into()], enabled: true },
    ];
    let e = engine_with(settings(), Arc::new(parking_lot::Mutex::new(Some(v))));
    let mut r = request("a", &base);
    r.headers = vec![KeyValue::new("X-A", "{{vault:local}}"), KeyValue::new("X-B", "{{vault:other}}")];
    let out = send(&e, &collection(vec![r]), 0).await;
    assert_eq!(seen.lock()[0].headers["x-a"], "s3cret-local");
    assert_eq!(seen.lock()[0].headers["x-b"], "{{vault:other}}");
    let kept = serde_json::to_string(&(&out.request, &out.response.unwrap().sent)).unwrap();
    assert!(!kept.contains("s3cret-local"), "{kept}");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn expired_oauth2_token_is_refreshed() {
    let (base, seen) = server(|s| (s.path == "/token").then(|| (200, json!({"access_token": "fresh", "token_type": "Bearer", "expires_in": 3600})))).await;
    let config = OAuth2 {
        token_url: format!("{base}/token"), client_id: "id".into(), client_secret: "sec".into(),
        token: OAuth2Token { access_token: "stale".into(), refresh_token: "r1".into(), expires_in: Some(1), obtained_at: 0, ..Default::default() },
        ..Default::default()
    };
    let mut r = request("a", &format!("{base}/api"));
    r.auth = Auth::OAuth2 { config: Box::new(config) };
    let out = send(&engine(), &collection(vec![r]), 0).await;
    let token = out.token.expect("refreshed token");
    assert_eq!((token.access_token.as_str(), token.refresh_token.as_str()), ("fresh", "r1"));
    assert_eq!(seen.lock().last().unwrap().headers["authorization"], "Bearer fresh");
}

#[tokio::test]
async fn prepare_applies_auth_for_codegen() {
    let mut r = request("a", "https://api.test/x");
    r.params = vec![KeyValue::new("q", "{{q}}")];
    r.auth = Auth::ApiKey { key: "key".into(), value: "{{k}}".into(), placement: Placement::Query };
    let c = collection(vec![r]);
    let mut scopes = packet_core::vars::Scopes::default();
    scopes.globals.insert("q".into(), "1".into());
    scopes.globals.insert("k".into(), "abc".into());
    let out = engine().prepare(&c.locate(c.items[0].id()).unwrap(), &scopes).unwrap();
    assert_eq!(out.url, "https://api.test/x");
    assert_eq!(out.params.iter().map(|p| (p.key.as_str(), p.value.as_str())).collect::<Vec<_>>(), [("q", "1"), ("key", "abc")]);
    assert_eq!(out.auth, Auth::None);
}

fn temp(name: &str, text: &str) -> String {
    let p = std::env::temp_dir().join(format!("{}-{name}", new_id()));
    std::fs::write(&p, text).unwrap();
    p.to_string_lossy().into_owned()
}

async fn run(c: Collection, o: runner::Options) -> (runner::Report, Vec<runner::Event>) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let report = runner::run(engine(), workspace(&c), c, o, tx, Default::default()).await.unwrap();
    let mut events = vec![];
    while let Ok(e) = rx.try_recv() { events.push(e); }
    (report, events)
}

#[tokio::test]
async fn runner_data_flow_control_and_reports() {
    let (base, seen) = server(|_| None).await;
    let mut a = request("a", &format!("{base}/a/{{{{n}}}}"));
    a.scripts.post_response = "pm.execution.setNextRequest('c');".into();
    let b = request("b", &format!("{base}/b"));
    let mut c = request("c", &format!("{base}/c"));
    c.scripts.post_response = "pm.test('row <1>', () => pm.expect(pm.iterationData.get('n')).to.eql('1'));".into();
    let mut d = request("d", &format!("{base}/d"));
    d.scripts.pre_request = "pm.execution.skipRequest();".into();
    let data = temp("data.csv", "n,x\n1, y\n2,z\n");
    assert_eq!(runner::load_data(&data).unwrap()[0]["x"], "y");
    let (report, events) = run(collection(vec![a, b, c, d]), runner::Options { data_file: Some(data), ..Default::default() }).await;
    let paths: Vec<String> = seen.lock().iter().map(|s| s.path.clone()).collect();
    assert_eq!(paths, ["/a/1", "/c", "/a/2", "/c"]);
    assert_eq!((report.requests, report.passed, report.failed, report.skipped), (4, 1, 1, 2));
    assert!(matches!(events.first(), Some(runner::Event::Started { total: 8 })));
    assert!(matches!(events.last(), Some(runner::Event::Finished(_))));
    let junit = runner::export(&report, "junit").unwrap();
    assert!(junit.contains("failures=\"1\"") && junit.contains("row &lt;1&gt;") && junit.contains("<failure"), "{junit}");
    assert!(runner::export(&report, "html").unwrap().contains("FAIL row &lt;1&gt;"));
    assert!(runner::export(&report, "csv").unwrap().lines().count() > 4);
    assert_eq!(serde_json::from_str::<runner::Report>(&runner::export(&report, "json").unwrap()).unwrap().steps.len(), report.steps.len());
    assert!(runner::export(&report, "pdf").is_err());
}

#[tokio::test]
async fn runner_stops_on_failure_and_has_no_run_limit() {
    let (base, _) = server(|_| None).await;
    let mut a = request("a", &base);
    a.scripts.post_response = "pm.test('no', () => pm.expect(1).to.eql(2));".into();
    let (report, _) = run(collection(vec![a, request("b", &base)]), runner::Options { stop_on_failure: true, iterations: 3, ..Default::default() }).await;
    assert_eq!(report.requests, 1);
    let (report, _) = run(collection(vec![request("b", &base)]), runner::Options { iterations: 120, ..Default::default() }).await;
    assert_eq!(report.requests, 120);
}

fn var(k: &str, v: &str) -> Variable { Variable { key: k.into(), value: v.into(), ..Default::default() } }
fn header<'a>(s: &'a Seen, k: &str) -> &'a str { s.headers.get(k).map(String::as_str).unwrap_or_default() }

#[tokio::test]
async fn inherited_headers_and_request_folder_variables() {
    let (base, seen) = server(|_| None).await;
    let mut r = request("a", &format!("{base}/x"));
    r.variables = vec![var("who", "request")];
    r.headers = vec![KeyValue::new("X-Who", "{{who}} {{where}}")];
    r.scripts.pre_request = "pm.test('merged', () => { pm.expect(pm.request.headers.get('X-Team')).to.equal('folder'); pm.expect(pm.variables.get('who')).to.equal('request'); }); pm.request.headers.upsert({key: 'X-Team', value: 'script'});".into();
    let id = r.id.clone();
    let folder = Folder { headers: vec![KeyValue::new("X-Team", "folder")], variables: vec![var("who", "folder"), var("where", "here")], items: vec![Item::Request(Box::new(r))], ..Default::default() };
    let c = Collection { headers: vec![KeyValue::new("X-Team", "collection"), KeyValue::new("X-Col", "1")], items: vec![Item::Folder(folder)], ..Default::default() };
    let ws = workspace(&c);
    let e = engine();
    let located = c.locate(&id).unwrap();
    let prepared = e.prepare(&located, &scopes_for(&ws, Some(&c))).unwrap();
    assert_eq!(prepared.headers.iter().map(|h| h.value.as_str()).collect::<Vec<_>>(), ["1", "folder", "request here"]);
    let out = e.send(located, scopes_for(&ws, Some(&c)), Default::default(), ws, Default::default()).await;
    assert_eq!(out.error, None, "{:?}", out.console);
    assert!(out.tests[0].passed, "{:?}", out.tests);
    let seen = &seen.lock()[0];
    assert_eq!((header(seen, "x-team"), header(seen, "x-col"), header(seen, "x-who")), ("script", "1", "request here"));
    assert_eq!(out.request.headers.iter().filter(|h| h.key.eq_ignore_ascii_case("x-team")).count(), 1);
}

#[tokio::test]
async fn captures_and_assertions() {
    let (base, _) = server(|_| Some((201, json!({"id": 7, "token": "tok-abcdef", "tags": ["a"]})))).await;
    let mut r = request("a", &base);
    let capture = |name: &str, expr: &str, scope| Capture { name: name.into(), expr: expr.into(), scope, ..Default::default() };
    r.captures = vec![capture("id", "res.body.id", CaptureScope::Environment), capture("kept", "res.body.nope", CaptureScope::Local), capture("tag", "$.tags[0]", CaptureScope::Globals)];
    r.scripts.post_response = "pm.variables.set('seen', pm.environment.get('id'));".into();
    let assert = |expr: &str, op: &str, value: &str| Assertion { expr: expr.into(), op: op.into(), value: value.into(), ..Default::default() };
    r.asserts = vec![assert("res.status", "eq", "201"), assert("res.body.id", "eq", "{{seen}}"), assert("res.status", "eq", "200"), assert("res.body.token", "eq", "{{pw}}"), assert("//x", "isDefined", "")];
    let mut c = collection(vec![r]);
    c.captures = vec![capture("fromCollection", "res.status", CaptureScope::Collection)];
    c.variables = vec![Variable { secret: true, ..var("pw", "hunter2-secret") }, var("kept", "old")];
    let ws = workspace(&c);
    let mut scopes = scopes_for(&ws, Some(&c));
    scopes.local.insert("kept".into(), "old".into());
    let out = engine().send(c.locate(c.items[0].id()).unwrap(), scopes, Default::default(), ws, Default::default()).await;
    assert_eq!(out.error, None, "{:?}", out.console);
    assert_eq!((out.scopes.environment["id"].as_str(), out.scopes.local["kept"].as_str(), out.scopes.local["seen"].as_str()), ("7", "old", "7"));
    assert_eq!((out.scopes.globals["tag"].as_str(), out.scopes.collection["fromCollection"].as_str()), ("a", "201"));
    assert!(out.console.iter().any(|c| c.level == Level::Warn && c.text.contains("capture 'kept'")));
    assert_eq!(out.tests.iter().map(|t| t.passed).collect::<Vec<_>>(), [true, true, false, false, false]);
    assert_eq!((out.tests[2].name.as_str(), out.tests[2].error.as_deref().unwrap()), ("res.status eq 200", "expected res.status eq 200, got 201"));
    assert!(!format!("{:?}", out.tests).contains("hunter2"), "{:?}", out.tests);
}

#[tokio::test]
async fn prompts_must_be_answered_before_anything_is_sent() {
    let (base, seen) = server(|_| None).await;
    let mut r = request("a", &base);
    r.headers = vec![KeyValue::new("X-Code", "{{nested}}"), KeyValue { enabled: false, ..KeyValue::new("X-Off", "{{?Unused}}") }];
    r.scripts.pre_request = "throw new Error('must not run')".into();
    r.scripts.post_response = String::new();
    let mut c = collection(vec![r]);
    c.variables = vec![var("nested", "{{?One-time code}}")];
    let (e, ws) = (engine(), workspace(&c));
    let located = c.locate(c.items[0].id()).unwrap();
    let mut scopes = scopes_for(&ws, Some(&c));
    assert_eq!(e.missing_prompts(&located, &scopes), ["One-time code"]);
    let out = e.send(located.clone(), scopes.clone(), Default::default(), ws.clone(), Default::default()).await;
    assert!(out.response.is_none() && out.error.as_deref().unwrap().contains("One-time code"), "{:?}", out.error);
    assert!(seen.lock().is_empty() && out.console.len() == 1);
    assert!(e.connect(&located, &scopes).err().unwrap().to_string().contains("One-time code"));

    scopes.prompts.insert("One-time code".into(), "998877".into());
    let mut located = located;
    located.scripts.clear();
    let out = e.send(located, scopes, Default::default(), ws, Default::default()).await;
    assert_eq!(out.error, None);
    assert_eq!(header(&seen.lock()[0], "x-code"), "998877");
    assert!(out.scopes.prompts.is_empty());
    let kept = serde_json::to_string(&(&out.request, &out.response.unwrap().sent, out.console.iter().map(|c| (&c.text, &c.detail)).collect::<Vec<_>>())).unwrap();
    assert!(!kept.contains("998877"), "{kept}");
}

#[tokio::test]
async fn dotenv_values_are_sent_but_never_kept() {
    let (base, seen) = server(|_| None).await;
    let mut r = request("a", &format!("{base}/p"));
    r.headers = vec![KeyValue::new("X-Key", "{{process.env.API_KEY}}")];
    r.scripts.pre_request = "const k = pm.processEnv.get('API_KEY'); console.log('key', k); pm.request.headers.upsert({key: 'X-Copy', value: k}); await pm.sendRequest(pm.variables.replaceIn('http://127.0.0.1:1/') + k).catch(() => {});".into();
    r.scripts.post_response = "pm.test('leak ' + pm.processEnv.get('API_KEY'), () => pm.expect(pm.processEnv.get('API_KEY')).to.equal('x'));".into();
    let c = collection(vec![r]);
    let mut ws = workspace(&c);
    Arc::get_mut(&mut ws).unwrap().dotenv.insert("API_KEY".into(), "dotenv-secret-value".into());
    let e = engine();
    // Nothing carried over by the caller: the engine fills it from the workspace.
    let out = e.send(c.locate(c.items[0].id()).unwrap(), Default::default(), Default::default(), ws.clone(), Default::default()).await;
    assert_eq!(header(&seen.lock()[0], "x-key"), "dotenv-secret-value");
    assert_eq!(header(&seen.lock()[0], "x-copy"), "dotenv-secret-value");
    assert!(out.scopes.process.is_empty());
    let shown = format!("{:?}{:?}{:?}{:?}{:?}", out.request, out.response.as_ref().unwrap().sent, out.console, out.tests, out.error);
    assert!(!shown.contains("dotenv-secret-value"), "{shown}");
    assert!(out.console.iter().any(|c| c.text == "key ***"));
    assert!(out.console.iter().any(|c| c.text.starts_with("pm.sendRequest GET") && c.level == Level::Error), "{:?}", out.console);
    assert_eq!(packet_engine::scrub::Scrubber::new(&e, &ws).known("say dotenv-secret-value"), "say ***");
}

#[tokio::test]
async fn collection_proxy_and_unreachable_secret_manager() {
    let (proxy, seen) = server(|_| None).await;
    let r = request("a", "http://api.invalid/through");
    let mut c = collection(vec![r]);
    let port: u16 = proxy.rsplit(':').next().unwrap().parse().unwrap();
    c.proxy = Some(ProxySettings { custom: true, host: "{{proxy_host}}".into(), port, ..Default::default() });
    c.variables = vec![var("proxy_host", "127.0.0.1")];
    let e = engine();
    let out = send(&e, &c, 0).await;
    assert_eq!(out.error, None);
    assert_eq!(header(&seen.lock()[0], "host"), "api.invalid");
    // The app settings are untouched.
    c.proxy = None;
    assert!(send(&e, &c, 0).await.error.is_some());

    let Item::Request(r) = &mut c.items[0] else { unreachable!() };
    r.headers = vec![KeyValue::new("X-S", "{{secret:nowhere/path}}")];
    let out = send(&e, &c, 0).await;
    assert!(out.response.is_none() && out.error.as_deref().unwrap().contains("nowhere"), "{:?}", out.error);
    assert_eq!(seen.lock().len(), 1);
}

fn oauth(base: &str, id: &str) -> OAuth2 {
    OAuth2 { grant: Grant::ClientCredentials, token_url: format!("{base}/token"), client_id: "id".into(), client_secret: "sec".into(), credentials_id: id.into(), ..Default::default() }
}

#[tokio::test]
async fn shared_oauth2_tokens_and_parameter_placement() {
    let (base, seen) = server(|s| s.path.starts_with("/token").then(|| (200, json!({"access_token": "shared-token", "expires_in": 3600})))).await;
    let mut config = oauth(&base, "team");
    config.token_params = vec![KeyValue::new("X-Tenant", "t1"), KeyValue::new("region", "eu"), KeyValue::new("extra", "b")];
    config.param_places = [("token:X-Tenant".to_owned(), Placement::Header), ("token:region".to_owned(), Placement::Query)].into_iter().collect();
    let mut r = request("a", &format!("{base}/api"));
    r.auth = Auth::OAuth2 { config: Box::new(config.clone()) };
    let c = collection(vec![r.clone(), r]);
    let e = engine();
    let (a, b) = tokio::join!(send(&e, &c, 0), send(&e, &c, 1));
    assert_eq!((a.error, b.error), (None, None));
    assert_eq!(a.token.iter().chain(&b.token).count(), 1);
    let seen = seen.lock();
    let tokens: Vec<&Seen> = seen.iter().filter(|s| s.path.starts_with("/token")).collect();
    assert_eq!(tokens.len(), 1);
    assert_eq!((header(tokens[0], "x-tenant"), tokens[0].path.as_str()), ("t1", "/token?region=eu"));
    assert!(tokens[0].body.contains("extra=b") && !tokens[0].body.contains("region") && !tokens[0].body.contains("X-Tenant"), "{}", tokens[0].body);
    assert!(seen.iter().filter(|s| s.path == "/api").all(|s| header(s, "authorization") == "Bearer shared-token"));
    assert_eq!(e.shared_token(&config).unwrap().access_token, "shared-token");
    e.forget_shared_tokens("team");
    assert!(e.shared_token(&config).is_none());
}

#[tokio::test]
async fn browser_sign_in_only_for_callers_that_opt_in() {
    let (base, seen) = server(|_| None).await;
    let mut r = request("a", &format!("{base}/api"));
    let config = OAuth2 { grant: Grant::AuthorizationCodePkce, auth_url: format!("{base}/authorize"), token_url: format!("{base}/token"), client_id: "id".into(), redirect_uri: "http://127.0.0.1:0/cb".into(), ..Default::default() };
    r.auth = Auth::OAuth2 { config: Box::new(config) };
    let c = collection(vec![r]);
    let e = engine();
    let out = send(&e, &c, 0).await;
    assert!(out.console.iter().any(|c| c.level == Level::Warn && c.text.contains("browser sign-in is not started")), "{:?}", out.console);
    let opened: Arc<parking_lot::Mutex<Vec<String>>> = Default::default();
    let log = opened.clone();
    let interactive = e.with_browser(Arc::new(move |u| log.lock().push(u.to_owned())));
    let cancel = tokio_util::sync::CancellationToken::new();
    let ws = workspace(&c);
    let (stop, done) = (cancel.clone(), opened.clone());
    tokio::spawn(async move { while done.lock().is_empty() { tokio::time::sleep(std::time::Duration::from_millis(5)).await; } stop.cancel(); });
    interactive.send(c.locate(c.items[0].id()).unwrap(), Default::default(), Default::default(), ws, cancel).await;
    assert!(opened.lock()[0].starts_with(&format!("{base}/authorize?")), "{:?}", opened.lock());
    assert_eq!(seen.lock().len(), 1);
}

#[tokio::test]
async fn stop_run_script_errors_and_run_request_log() {
    let (base, _) = server(|_| None).await;
    let other = request("other", &format!("{base}/other"));
    let mut r = request("a", &format!("{base}/a"));
    r.scripts.pre_request = format!("await pm.execution.runRequest('{}'); pm.execution.stopRun();", other.id);
    r.scripts.post_response = "const a = 1;\nnope();".into();
    let c = collection(vec![r, other]);
    let out = send(&engine(), &c, 0).await;
    assert!(out.stop_run);
    assert!(out.console.iter().any(|c| c.text.starts_with("runRequest 'other' GET") && c.text.contains("200")), "{:?}", out.console);
    let e = &out.script_errors[0];
    assert_eq!((e.phase, e.script, e.line), (packet_script::Phase::PostResponse, 1, 2));
}

#[test]
fn environment_changes_go_back_to_their_owner() {
    let env = |id: &str, vars: Vec<Variable>, extends: Option<&str>| Environment { id: id.into(), variables: vars, extends: extends.map(str::to_owned), ..Default::default() };
    let mut c = collection(vec![]);
    c.environments = vec![env("parent", vec![Variable { secret: true, ..var("token", "p") }, var("stay", "s")], None), env("child", vec![var("url", "u"), var("gone", "g")], Some("parent"))];
    let mut ws = packet_core::store::Workspace { collections: vec![c.clone()], environments: vec![env("w", vec![var("user", "a")], None)], active_env: Some("w".into()), ..Default::default() };
    ws.collection_envs.insert(c.id.clone(), "child".into());
    let before = scopes_for(&ws, Some(&ws.collections[0])).environment;
    let mut after = before.clone();
    for (k, v) in [("url", "u2"), ("token", "t2"), ("user", "b"), ("fresh", "f")] { after.insert(k.into(), v.into()); }
    after.shift_remove("gone");
    let out = write_environment(&mut ws, Some(&c.id), &before, &after);
    assert_eq!((out.workspace.as_deref(), out.collection.as_deref()), (Some("w"), Some("child")));
    let rows = |e: &Environment| e.variables.iter().map(|v| format!("{}={}{}", v.key, v.value, if v.secret { "!" } else { "" })).collect::<Vec<_>>();
    assert_eq!(rows(&ws.collections[0].environments[1]), ["url=u2", "token=t2!"]);
    assert_eq!(rows(&ws.collections[0].environments[0]), ["token=p!", "stay=s"]);
    assert_eq!(rows(&ws.environments[0]), ["user=b", "fresh=f"]);
    // Only a collection environment active: new keys belong to it.
    ws.active_env = None;
    let out = write_environment(&mut ws, Some(&c.id), &Default::default(), &[("n".to_owned(), "1".to_owned())].into_iter().collect());
    assert_eq!((out.workspace, out.collection.as_deref()), (None, Some("child")));
}

async fn redirector(to: String) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut s, _) = listener.accept().await.unwrap();
            let _ = s.read(&mut [0; 8192]).await;
            let _ = s.write_all(format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await;
        }
    });
    base
}

fn everything(out: &packet_engine::SendResult) -> String {
    let console: Vec<_> = out.console.iter().map(|c| (&c.text, &c.detail)).collect();
    let response = out.response.as_ref().map(|r| (&r.sent, &r.redirects));
    serde_json::to_string(&(&out.request, response, console, &out.tests, &out.error)).unwrap()
}

#[tokio::test]
async fn encoded_secrets_and_secret_variables_stay_out_of_history() {
    let (base, seen) = server(|_| None).await;
    let mut r = request("a", &format!("{base}/x"));
    r.params = vec![KeyValue::new("q", "{{process.env.PW}}")];
    r.headers = vec![KeyValue::new("X-Key", "{{url_with_key}}"), KeyValue::new("X-Own", "{{own}}")];
    r.variables = vec![Variable { secret: true, ..var("own", "request-secret-1") }];
    r.auth = Auth::Basic { username: "u".into(), password: "{{process.env.PW}}".into() };
    r.scripts.pre_request = "pm.environment.set('apiKey', 'rotated-' + 'secret-2'); console.log(pm.environment.get('apiKey'), encodeURIComponent(pm.processEnv.get('PW')));".into();
    let c = collection(vec![r]);
    let secret = Environment { variables: vec![Variable { secret: true, ..var("apiKey", "env-secret-0") }, var("url_with_key", "k={{apiKey}}")], ..Default::default() };
    let mut ws = workspace(&c);
    let w = Arc::get_mut(&mut ws).unwrap();
    (w.active_env, w.environments) = (Some(secret.id.clone()), vec![secret]);
    w.dotenv.insert("PW".into(), "p@ss word&1".into());
    let out = engine().send(c.locate(c.items[0].id()).unwrap(), scopes_for(&ws, Some(&c)), Default::default(), ws, Default::default()).await;
    assert_eq!(out.error, None, "{:?}", out.console);
    let first = seen.lock()[0].clone();
    assert_eq!((header(&first, "x-key"), header(&first, "x-own")), ("k=rotated-secret-2", "request-secret-1"));
    assert_eq!(out.scopes.environment["apiKey"], "rotated-secret-2");
    assert_eq!(out.request.headers[0].value, "k={{apiKey}}");
    let mut out = out;
    // Variable definitions stay on the request; history strips their secret values when it writes.
    out.request.variables.clear();
    let shown = everything(&out);
    for leak in ["rotated-secret-2", "request-secret-1", "env-secret-0", "word&1", "word%261", "%40ss", "dTpwQHNzIHdvcmQmMQ=="] { assert!(!shown.contains(leak), "{leak}: {shown}"); }
}

#[tokio::test]
async fn shared_tokens_stay_with_their_collection() {
    let (base, seen) = server(|s| (s.path == "/token").then(|| (200, json!({"access_token": format!("tok-{}", s.headers.len()), "expires_in": 3600})))).await;
    let auth = Auth::OAuth2 { config: Box::new(oauth(&base, "team")) };
    let make = || { let mut r = request("a", &format!("{base}/api")); r.auth = auth.clone(); collection(vec![r]) };
    let (mine, imported) = (make(), make());
    let ws = Arc::new(packet_core::store::Workspace { collections: vec![mine.clone(), imported.clone()], ..Default::default() });
    let e = engine();
    let config = oauth(&base, "team");
    e.set_shared_token_for(Some(&mine.id), &config, OAuth2Token { access_token: "private-token".into(), obtained_at: i64::MAX / 2, ..Default::default() });
    for c in [&mine, &imported] { e.send(c.locate(c.items[0].id()).unwrap(), Default::default(), Default::default(), ws.clone(), Default::default()).await; }
    let seen = seen.lock();
    let sent: Vec<&str> = seen.iter().filter(|s| s.path == "/api").map(|s| header(s, "authorization")).collect();
    assert_eq!(sent[0], "Bearer private-token");
    assert!(sent[1].starts_with("Bearer tok-"), "{sent:?}");
}

#[tokio::test]
async fn secret_manager_allowed_hosts_and_redirects() {
    use packet_core::vault::{Secret, Vault};
    let (vault_base, _) = server(|_| Some((200, json!({"data": {"data": {"key": "managed-secret-9"}}})))).await;
    let (other, seen) = server(|_| None).await;
    let other = other.replace("127.0.0.1", "localhost");
    let origin = redirector(format!("{other}/landing")).await;
    let dir = std::env::temp_dir().join(format!("packet-hosts-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut v = Vault::unlock(&dir.join("v.json"), "pw").unwrap();
    v.secrets = vec![Secret { name: "sm:hc".into(), value: json!({"token": "t-123456"}).to_string(), domains: vec![], enabled: true },
        Secret { name: "local".into(), value: "domain-bound-secret".into(), domains: vec!["127.0.0.1".into()], enabled: true }];
    let _ = std::fs::remove_dir_all(dir);
    let mut s = settings();
    s.secret_managers = vec![SecretManager { name: "hc".into(), provider: "hashicorp".into(), config: [("url".to_owned(), vault_base), ("allowed_hosts".to_owned(), "api.example.com, 127.0.0.1".to_owned())].into_iter().collect() }];
    let e = engine_with(s, Arc::new(parking_lot::Mutex::new(Some(v))));
    let mut r = request("a", &origin);
    r.headers = vec![KeyValue::new("X-Managed", "{{secret:hc/app#key}}"), KeyValue::new("X-Vault", "{{vault:local}}"), KeyValue::new("X-Plain", "1")];
    let c = collection(vec![r.clone()]);
    let out = send(&e, &c, 0).await;
    assert_eq!(out.error, None, "{:?}", out.console);
    {
        let seen = seen.lock();
        assert_eq!((header(&seen[0], "x-plain"), header(&seen[0], "x-managed"), header(&seen[0], "x-vault")), ("1", "", ""));
        assert_eq!(header(&seen[0], "referer"), format!("{origin}/"));
    }
    // The first host itself is not allowed, cached value or not, and scripts cannot send it elsewhere.
    r.url = format!("{other}/direct");
    let out = send(&e, &collection(vec![r.clone()]), 0).await;
    assert!(out.response.is_none() && out.error.as_deref().unwrap().contains("may not be sent to 'localhost'"), "{:?}", out.error);
    r.url = vec![origin, "/".into()].concat();
    r.headers = vec![KeyValue::new("X-Managed", "{{secret:hc/app#key}}")];
    r.scripts.pre_request = format!("await pm.sendRequest({{url: '{other}/script', header: {{'X-S': '{{{{secret:hc/app#key}}}}'}}}}).catch(e => console.log(e.message));");
    let before = seen.lock().len();
    send(&e, &collection(vec![r]), 0).await;
    assert!(seen.lock().iter().skip(before).all(|s| !format!("{:?}", s.headers).contains("managed-secret-9")));
}

#[tokio::test]
async fn os_environment_and_refresh_parameter_placement() {
    let (base, seen) = server(|s| s.path.starts_with("/refresh").then(|| (200, json!({"access_token": "fresh", "expires_in": 3600})))).await;
    let mut config = oauth(&base, "");
    config.refresh_url = format!("{base}/refresh");
    config.token = OAuth2Token { access_token: "stale".into(), refresh_token: "r1".into(), expires_in: Some(1), ..Default::default() };
    config.refresh_params = vec![KeyValue::new("X-H", "h"), KeyValue::new("q", "v"), KeyValue::new("b", "w")];
    config.token_params = vec![KeyValue::new("only-token", "no")];
    config.param_places = [("refresh:X-H".to_owned(), Placement::Header), ("refresh:q".to_owned(), Placement::Query)].into_iter().collect();
    let mut r = request("a", &format!("{base}/api"));
    r.auth = Auth::OAuth2 { config: Box::new(config) };
    r.scripts.pre_request = "console.log(pm.processEnv.has('PATH'), pm.processEnv.get('PATH'));".into();
    let c = collection(vec![r]);
    let mut s = settings();
    s.use_os_env = true;
    let out = send(&engine_with(s, Default::default()), &c, 0).await;
    assert_eq!(out.error, None, "{:?}", out.console);
    assert_eq!(out.console[0].text, "true ***");
    let first = seen.lock()[0].clone();
    assert_eq!((first.path.as_str(), header(&first, "x-h")), ("/refresh?q=v", "h"));
    assert!(first.body.contains("b=w") && !first.body.contains("only-token") && !first.body.contains("q=v"), "{}", first.body);
    let off = send(&engine(), &c, 0).await;
    assert_eq!(off.console[0].text, "false undefined");
}
