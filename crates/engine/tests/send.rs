mod common;
use packet_core::{vault::{Secret, Vault}, *};
use packet_engine::{runner, scopes_for};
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
