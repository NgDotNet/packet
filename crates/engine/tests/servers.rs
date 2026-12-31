mod common;
use packet_core::*;
use packet_engine::{capture, git, mock, monitor, perf, runner};
use common::*;
use serde_json::json;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc::unbounded_channel;
use tokio_util::sync::CancellationToken;

fn example(name: &str, url: &str, status: u16, body: &str) -> Example {
    Example { id: new_id(), name: name.into(), url: url.into(), status, body: body.into(), headers: vec![KeyValue::new("Content-Type", "application/json"), KeyValue::new("Content-Length", "999")], ..Default::default() }
}

async fn raw(addr: std::net::SocketAddr, text: String) -> String {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(text.as_bytes()).await.unwrap();
    let mut out = vec![];
    tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut out)).await.unwrap().unwrap();
    String::from_utf8_lossy(&out).into_owned()
}
fn get(addr: std::net::SocketAddr, path: &str, extra: &str) -> impl Future<Output = String> {
    raw(addr, format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{extra}\r\n"))
}

#[tokio::test]
async fn mock_matches_templates_and_control_headers() {
    let mut r = request("user", "{{baseUrl}}/users/:id");
    r.examples = vec![
        example("ok", "", 200, r#"{"id":"{{id}}","g":"{{$guid}}"}"#),
        example("missing", "", 404, r#"{"error":"nope"}"#),
        example("me", "https://api.test/users/me?full=1", 200, "me"),
    ];
    let cancel = CancellationToken::new();
    let (tx, mut rx) = unbounded_channel();
    let addr = mock::start(collection(vec![r]), Default::default(), mock::Options { port: 0, ..Default::default() }, tx, cancel.clone()).await.unwrap();
    assert!(addr.ip().is_loopback());
    let ok = get(addr, "/users/42", "").await;
    assert!(ok.starts_with("HTTP/1.1 200") && ok.contains(r#""id":"42""#) && !ok.contains("$guid") && ok.contains("access-control-allow-origin: *"), "{ok}");
    assert!(get(addr, "/users/42", "x-mock-response-code: 404\r\n").await.contains("nope"));
    assert!(get(addr, "/users/42", "x-mock-response-name: missing\r\n").await.starts_with("HTTP/1.1 404"));
    assert!(get(addr, "/users/me?full=1", "").await.ends_with("me"));
    let started = std::time::Instant::now();
    get(addr, "/users/1", "x-mock-response-delay: 150\r\n").await;
    assert!(started.elapsed() >= Duration::from_millis(150));
    assert!(get(addr, "/none", "").await.contains("no matching example"));
    let preflight = raw(addr, format!("OPTIONS /users/1 HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAccess-Control-Request-Method: PUT\r\n\r\n")).await;
    assert!(preflight.starts_with("HTTP/1.1 204"), "{preflight}");
    assert_eq!(rx.recv().await.unwrap().matched.as_deref(), Some("ok"));
    cancel.cancel();
}

#[tokio::test]
async fn mock_simulates_failures() {
    let mut r = request("a", "/a");
    r.examples = vec![example("ok", "", 200, "ok")];
    let cancel = CancellationToken::new();
    let (tx, _rx) = unbounded_channel();
    let addr = mock::start(collection(vec![r]), Default::default(), mock::Options { port: 0, error_rate_pct: 100.0, error_status: 503, ..Default::default() }, tx, cancel.clone()).await.unwrap();
    assert!(get(addr, "/a", "").await.starts_with("HTTP/1.1 503"));
    cancel.cancel();
}

#[tokio::test]
async fn capture_records_plain_http_and_connect_hosts() {
    let (base, _) = server(|_| None).await;
    let cancel = CancellationToken::new();
    let (tx, mut rx) = unbounded_channel();
    let addr = capture::start(capture::Options { port: 0, ..Default::default() }, tx, cancel.clone()).await.unwrap();
    let out = raw(addr, format!("POST {base}/p?q=1 HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi")).await;
    assert!(out.contains("200") && out.contains("\"body\":\"hi\""), "{out}");
    let entry = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.unwrap().unwrap();
    assert_eq!((entry.request.method.as_str(), entry.status), ("POST", Some(200)));
    assert_eq!(entry.request.url, format!("{base}/p"));
    assert_eq!(entry.request.params[0].value, "1");
    assert!(!entry.response.unwrap().body.is_empty());

    let target = base.trim_start_matches("http://");
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes()).await.unwrap();
    let mut buf = [0u8; 1024];
    let n = s.read(&mut buf).await.unwrap();
    assert!(String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200"));
    s.write_all(b"GET /through HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await.unwrap();
    let n = s.read(&mut buf).await.unwrap();
    assert!(String::from_utf8_lossy(&buf[..n]).contains("/through"));
    assert_eq!(rx.recv().await.unwrap().request.method, "CONNECT");
    cancel.cancel();
}

#[tokio::test]
async fn perf_reports_percentiles_errors_and_thresholds() {
    // A small server delay keeps the number of short-lived sockets modest.
    let (base, _) = server(|s| { std::thread::sleep(Duration::from_millis(5)); (s.path == "/bad").then(|| (500, json!({}))) }).await;
    let c = collection(vec![request("ok", &base), request("bad", &format!("{base}/bad"))]);
    let (tx, mut rx) = unbounded_channel();
    let o = perf::Options { users: 3, duration_s: 2, thresholds: vec![("error_pct".into(), 1.0), ("p95_ms".into(), 60_000.0), ("rps".into(), 1.0)], ..Default::default() };
    let report = perf::run(engine(), workspace(&c), c, o, tx, CancellationToken::new()).await.unwrap();
    assert!(report.total > 4, "{report:?}");
    assert_eq!(report.requests.len(), 2);
    assert!(report.errors > 0 && report.requests.iter().any(|r| r.error_kinds.contains_key("HTTP 500")));
    assert_eq!(report.breaches.len(), 1, "{:?}", report.breaches);
    assert!(rx.try_recv().is_ok() && !report.samples.is_empty());
}

#[test]
fn load_profiles_and_percentiles() {
    let o = |profile| perf::Options { profile, users: 100, base_users: 20, ..Default::default() };
    let at = |p, f| perf::target_users(&o(p), f);
    assert_eq!(at(perf::Profile::Fixed, 0.0), 100);
    assert_eq!((at(perf::Profile::RampUp, 0.1), at(perf::Profile::RampUp, 0.375), at(perf::Profile::RampUp, 0.9)), (20, 60, 100));
    assert_eq!((at(perf::Profile::Spike, 0.2), at(perf::Profile::Spike, 0.5), at(perf::Profile::Spike, 0.8)), (20, 100, 20));
    assert_eq!((at(perf::Profile::Peak, 0.5), at(perf::Profile::Peak, 0.95)), (100, 20));
    let v: Vec<f64> = (1..=100).map(f64::from).collect();
    assert_eq!((perf::percentile(&v, 90.0), perf::percentile(&v, 99.0), perf::percentile(&[], 50.0)), (90.0, 99.0, 0.0));
}

#[tokio::test]
async fn monitor_runs_when_due() {
    let (base, _) = server(|_| None).await;
    let c = collection(vec![request("a", &base)]);
    let m = monitor::Monitor { id: "m".into(), name: "m".into(), collection: c.id.clone(), every_minutes: 1, enabled: true, ..Default::default() };
    let (tx, mut rx) = unbounded_channel::<(Id, runner::Report)>();
    let cancel = CancellationToken::new();
    let task = tokio::spawn(monitor::schedule(engine(), workspace(&c), vec![m], tx, cancel.clone()));
    let (id, report) = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.unwrap().unwrap();
    assert_eq!((id.as_str(), report.requests, report.failed_requests), ("m", 1, 0));
    cancel.cancel();
    task.await.unwrap();
}

#[tokio::test]
async fn git_wrapper() {
    let dir = std::env::temp_dir().join(format!("packet-git-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    git::run(&dir, &["init"]).await.unwrap();
    assert!(git::log(&dir, 5).await.unwrap().is_empty());
    std::fs::write(dir.join("a b.json"), "{}").unwrap();
    let status = git::status(&dir).await.unwrap().unwrap();
    assert_eq!(status.changes, [("??".to_string(), "a b.json".to_string())]);
    git::run(&dir, &["add", "-A"]).await.unwrap();
    // Identity is set in the repository so the test does not depend on the machine's config.
    for (k, v) in [("user.name", "T"), ("user.email", "t@example.invalid"), ("commit.gpgsign", "false")] {
        assert!(std::process::Command::new("git").arg("-C").arg(&dir).args(["config", k, v]).status().unwrap().success());
    }
    git::run(&dir, &["commit", "-m", "first; $(touch pwned)"]).await.unwrap();
    assert_eq!(git::log(&dir, 5).await.unwrap()[0].subject, "first; $(touch pwned)");
    assert!(git::status(&dir).await.unwrap().unwrap().changes.is_empty() && !dir.join("pwned").exists());
    assert!(git::run(&dir, &["config", "x.y", "z"]).await.is_err());
    assert!(git::run(&dir, &["pull", "--upload-pack=touch x"]).await.is_err());
    let _ = std::fs::remove_dir_all(dir);
}

async fn call(addr: std::net::SocketAddr, method: &str, path: &str, body: &str, extra: &str) -> String {
    raw(addr, format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n{extra}\r\n{body}", body.len())).await
}

#[tokio::test]
async fn mock_scenarios_state_and_handler() {
    let cancel = CancellationToken::new();
    let (tx, _rx) = unbounded_channel();
    let handler = r#"
        if (mock.request.path !== '/count') return;
        mock.state.n = (mock.state.n || 0) + 1;
        return { status: 202, body: { n: mock.state.n, q: mock.request.query.q } };
    "#;
    let scenarios = vec![
        mock::Scenario { name: "limited".into(), rate_limit_per_minute: 1, ..Default::default() },
        mock::Scenario { name: "down".into(), error_status: 502, ..Default::default() },
        mock::Scenario { name: "chaos".into(), chaos_rate_pct: 100.0, ..Default::default() },
    ];
    let o = mock::Options { port: 0, stateful: true, handler: handler.into(), scenarios, ..Default::default() };
    let addr = mock::start(collection(vec![]), Default::default(), o, tx, cancel.clone()).await.unwrap();

    let one = call(addr, "GET", "/count?q=%22%29%3B", "", "").await;
    assert!(one.starts_with("HTTP/1.1 202") && one.contains(r#""n":1"#), "{one}");
    assert!(call(addr, "GET", "/count", "", "").await.contains(r#""n":2"#));
    assert!(call(addr, "GET", "/count", "", "x-mock-session: other\r\n").await.contains(r#""n":1"#));

    assert!(call(addr, "POST", "/pets", r#"{"name":"a"}"#, "").await.starts_with("HTTP/1.1 201"));
    assert!(call(addr, "GET", "/pets", "", "").await.ends_with(r#"[{"name":"a","id":1}]"#));
    assert!(call(addr, "PATCH", "/pets/1", r#"{"name":"b"}"#, "").await.ends_with(r#"{"name":"b","id":1}"#));
    assert!(call(addr, "DELETE", "/pets/1", "", "").await.starts_with("HTTP/1.1 204"));
    assert!(call(addr, "GET", "/pets/1", "", "").await.starts_with("HTTP/1.1 404"));

    assert!(!call(addr, "GET", "/pets", "", "x-mock-scenario: limited\r\n").await.starts_with("HTTP/1.1 429"));
    let limited = call(addr, "GET", "/pets", "", "x-mock-scenario: limited\r\n").await;
    assert!(limited.starts_with("HTTP/1.1 429") && limited.contains("retry-after: "), "{limited}");
    assert!(call(addr, "GET", "/pets", "", "x-mock-scenario: down\r\n").await.starts_with("HTTP/1.1 502"));
    assert!(call(addr, "GET", "/pets", "", "x-mock-scenario: chaos\r\n").await.starts_with("HTTP/1.1 500"));
    cancel.cancel();
}

#[tokio::test]
async fn webhook_records_requests() {
    let cancel = CancellationToken::new();
    let (tx, mut rx) = unbounded_channel();
    let o = packet_engine::webhook::Options { port: 0, status: 201, body: "got it".into(), ..Default::default() };
    let addr = packet_engine::webhook::start(o, tx, cancel.clone()).await.unwrap();
    let out = call(addr, "PUT", "/hook?a=1", r#"{"x":1}"#, "").await;
    assert!(out.starts_with("HTTP/1.1 201") && out.ends_with("got it"), "{out}");
    let entry = rx.recv().await.unwrap();
    assert_eq!((entry.request.method.as_str(), entry.request.params[0].key.as_str(), entry.status), ("PUT", "a", Some(201)));
    cancel.cancel();
}

#[test]
fn cron_and_distribution() {
    use packet_engine::cron::Cron;
    use chrono::{TimeZone, Utc};
    let next = |e: &str, y, m, d, h, min| Cron::parse(e).unwrap().next_after(Utc.with_ymd_and_hms(y, m, d, h, min, 30).unwrap()).map(|t| t.format("%Y-%m-%d %H:%M").to_string());
    assert_eq!(next("*/15 * * * *", 2027, 1, 1, 0, 1).unwrap(), "2027-01-01 00:15");
    assert_eq!(next("0 9 * * mon-fri", 2027, 1, 1, 9, 0).unwrap(), "2027-01-04 09:00");
    assert_eq!(next("0 0 29 2 *", 2027, 1, 1, 0, 0).unwrap(), "2028-02-29 00:00");
    // Restricted day-of-month and weekday are alternatives.
    assert_eq!(next("0 0 15 * 0", 2027, 1, 1, 0, 0).unwrap(), "2027-01-03 00:00");
    assert_eq!(next("0 0 30 2 *", 2027, 1, 1, 0, 0), None);
    assert!(Cron::parse("60 * * * *").is_err() && Cron::parse("* * * *").is_err());
    use perf::Distribution as D;
    assert_eq!((D::Sequential.row(5, 0, 2), D::Ordered.row(5, 0, 2), D::RoundRobin.row(1, 2, 2), D::Random.row(0, 0, 1), D::Sequential.row(0, 0, 0)), (Some(1), None, Some(1), Some(0), None));
}

#[tokio::test]
async fn pause_holds_a_run_until_resumed() {
    let (base, seen) = server(|_| None).await;
    let c = collection(vec![request("a", &base)]);
    let (pause, rx) = tokio::sync::watch::channel(true);
    let (tx, _events) = unbounded_channel();
    let o = runner::Options { pause: Some(rx), ..Default::default() };
    let task = tokio::spawn(runner::run(engine(), workspace(&c), c, o, tx, CancellationToken::new()));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(seen.lock().is_empty());
    pause.send(false).unwrap();
    assert_eq!(task.await.unwrap().unwrap().requests, 1);
}

#[tokio::test]
async fn monitor_retries_then_alerts() {
    let (base, seen) = server(|_| Some((500, json!({})))).await;
    let mut r = request("a", &base);
    r.scripts.post_response = "pm.test('ok', () => pm.response.to.have.status(200));".into();
    let c = collection(vec![r]);
    let m = monitor::Monitor { id: "m".into(), name: "m".into(), collection: c.id.clone(), enabled: true, retries: 2, ..Default::default() };
    let bad = monitor::Monitor { id: "bad".into(), cron: "nonsense".into(), enabled: true, ..Default::default() };
    let (tx, mut rx) = unbounded_channel::<(Id, runner::Report)>();
    let (alerts, mut failures) = unbounded_channel();
    let cancel = CancellationToken::new();
    let task = tokio::spawn(monitor::schedule_with_alerts(engine(), workspace(&c), vec![m, bad], tx, Some(alerts), cancel.clone()));
    assert_eq!(failures.recv().await.unwrap().monitor, "bad");
    let failure = tokio::time::timeout(Duration::from_secs(10), failures.recv()).await.unwrap().unwrap();
    assert_eq!((failure.monitor.as_str(), failure.attempts), ("m", 3));
    assert!(rx.recv().await.is_some() && seen.lock().len() == 3);
    cancel.cancel();
    task.await.unwrap();
}

#[tokio::test]
async fn scripts_query_datasets_with_vault_urls() {
    let dir = std::env::temp_dir().join(format!("packet-ds-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("d.csv"), "name,n\nann,2\nbob,3\n").unwrap();
    let mut vault = packet_core::vault::Vault::unlock(&dir.join("v.json"), "pw").unwrap();
    vault.secrets = vec![packet_core::vault::Secret { name: "p".into(), value: dir.join("d.csv").to_string_lossy().into_owned(), domains: vec![], enabled: true }];
    let mut e = engine_with(settings(), std::sync::Arc::new(parking_lot::Mutex::new(Some(vault))));
    e.datasets = std::sync::Arc::new(vec![packet_data::Source { id: "1".into(), name: "people".into(), url: "{{vault:p}}".into(), table: "people".into(), ..Default::default() }]);
    let (base, _) = server(|_| None).await;
    let mut r = request("a", &base);
    r.scripts.pre_request = "const r = await pm.datasets('people').executeQuery('select name from people where n > ?', [2]); const rows = []; for await (const row of r.rows) rows.push(row); pm.variables.set('rows', JSON.stringify(rows));".into();
    let c = collection(vec![r]);
    let out = e.send(c.locate(c.items[0].id()).unwrap(), Default::default(), Default::default(), workspace(&c), Default::default()).await;
    assert_eq!(out.error, None, "{:?}", out.console);
    assert!(out.scopes.local["rows"].contains("bob") && !out.scopes.local["rows"].contains("ann"), "{:?}", out.scopes.local);
    let _ = std::fs::remove_dir_all(dir);
}
