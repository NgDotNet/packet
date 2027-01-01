mod common;
use common::*;
use packet_core::*;
use packet_engine::runner;
use serde_json::json;
use tokio::sync::mpsc::unbounded_channel;

async fn run(c: Collection, o: runner::Options) -> anyhow::Result<runner::Report> {
    let (tx, _rx) = unbounded_channel();
    runner::run(engine(), workspace(&c), c, o, tx, Default::default()).await
}
fn tagged(name: &str, url: &str, tags: &[&str]) -> Request { Request { tags: tags.iter().map(|t| t.to_string()).collect(), ..request(name, url) } }
fn names(r: &runner::Report) -> Vec<&str> { r.steps.iter().map(|s| s.name.as_str()).collect() }

#[tokio::test]
async fn tags_include_and_exclude_with_folder_tags() {
    let (base, seen) = server(|_| None).await;
    let mut c = collection(vec![tagged("a", &base, &["smoke"]), tagged("b", &base, &["smoke", "slow"]), tagged("c", &base, &[])]);
    c.items.push(Item::Folder(Folder { tags: vec!["db".into()], items: vec![Item::Request(Box::new(tagged("d", &base, &[])))], ..Default::default() }));
    let tags = |i: &[&str], e: &[&str]| runner::Options { tags_include: i.iter().map(|s| s.to_string()).collect(), tags_exclude: e.iter().map(|s| s.to_string()).collect(), ..Default::default() };
    assert_eq!(names(&run(c.clone(), tags(&["smoke", "db"], &[])).await.unwrap()), ["a", "b", "d"]);
    assert_eq!(names(&run(c.clone(), tags(&["smoke", "db"], &["slow"])).await.unwrap()), ["a", "d"]);
    assert_eq!(names(&run(c.clone(), tags(&[], &["smoke"])).await.unwrap()), ["c", "d"]);
    let before = seen.lock().len();
    let error = run(c, tags(&["smoke"], &["smoke"])).await.unwrap_err().to_string();
    assert!(error.contains("matches the tags") && error.contains("smoke"), "{error}");
    assert_eq!(seen.lock().len(), before);
}

#[tokio::test]
async fn detailed_reports_mask_secrets_and_escape_html() {
    let (base, _) = server(|s| Some((200, match s.path.as_str() {
        "/x" => json!({"echo": "dotenv-value-123", "html": "<script>alert(1)</script>", "access_token": "live-token-abcdef", "otp": "prompted-9999"}),
        _ => json!({"blob": "x".repeat(100_000)}),
    }))).await;
    let mut r = request("x", &format!("{base}/x"));
    r.method = "POST".into();
    r.headers = vec![KeyValue::new("Authorization", "Bearer abc.def.ghi"), KeyValue::new("X-Env", "{{process.env.K}}"), KeyValue::new("X-Plain", "visible")];
    r.body = Body::Raw { lang: RawLang::Text, text: "otp={{?Code}} note={{s}}".into() };
    let mut c = collection(vec![r, request("big", &format!("{base}/big"))]);
    c.variables = vec![Variable { key: "s".into(), value: "stored-secret-value".into(), secret: true, ..Default::default() }];
    let mut ws = (*workspace(&c)).clone();
    ws.dotenv.insert("K".into(), "dotenv-value-123".into());
    let o = runner::Options { report_details: true, prompts: [("Code".to_string(), "prompted-9999".to_string())].into_iter().collect(), ..Default::default() };
    let (tx, _rx) = unbounded_channel();
    let report = runner::run(engine(), std::sync::Arc::new(ws), c.clone(), o, tx, Default::default()).await.unwrap();
    let d = report.steps[0].detail.as_ref().unwrap();
    assert!(d.request_headers.iter().any(|h| h.key == "X-Plain" && h.value == "visible") && d.response_body.contains("alert(1)"), "{d:?}");
    assert!(report.steps[1].detail.as_ref().unwrap().response_body.contains("<cut; "));
    for format in ["json", "html"] {
        let text = runner::export(&report, format).unwrap();
        for secret in ["dotenv-value-123", "abc.def.ghi", "stored-secret-value", "live-token-abcdef", "prompted-9999"] {
            assert!(!text.contains(secret), "{format} leaks {secret}");
        }
    }
    let html = runner::export(&report, "html").unwrap();
    assert!(html.contains("<details>") && html.contains("&lt;script&gt;") && !html.contains("<script>"));

    // Without the option nothing extra is kept; a missing prompt sends nothing.
    let plain = run(c.clone(), runner::Options { prompts: [("Code".to_string(), "1".to_string())].into_iter().collect(), ..Default::default() }).await.unwrap();
    assert!(plain.steps.iter().all(|s| s.detail.is_none()) && !runner::export(&plain, "json").unwrap().contains("detail"));
    assert!(run(c, Default::default()).await.unwrap_err().to_string().contains("no value for prompt 'Code'"));
}

#[tokio::test]
async fn stop_run_ends_the_run_and_is_reported() {
    let (base, seen) = server(|_| None).await;
    let mut a = request("a", &base);
    a.scripts.post_response = "pm.execution.stopRun();".into();
    let report = run(collection(vec![a, request("b", &base)]), runner::Options { iterations: 3, ..Default::default() }).await.unwrap();
    assert_eq!((report.requests, report.stopped_by.as_deref(), seen.lock().len()), (1, Some("a"), 1));
    assert!(runner::export(&report, "html").unwrap().contains("stopped by a script in a"));
}

#[tokio::test]
async fn prompt_answers_last_for_every_request_and_iteration() {
    let (base, seen) = server(|_| None).await;
    let c = collection(vec![request("a", &format!("{base}/a")), request("b", &format!("{base}/b?x={{{{?x}}}}"))]);
    let o = runner::Options { iterations: 2, prompts: [("x".to_string(), "answer".to_string())].into_iter().collect(), ..Default::default() };
    let report = run(c, o).await.unwrap();
    assert_eq!((report.requests, report.failed_requests), (4, 0), "{report:?}");
    assert_eq!(seen.lock().iter().filter(|s| s.path == "/b?x=answer").count(), 2);
}
