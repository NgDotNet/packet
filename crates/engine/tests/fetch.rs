mod common;
use common::engine;
use packet_core::SpecLink;
use packet_engine::{fetch, updates};
use parking_lot::Mutex;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Answers by path; records request heads. `common::server` only speaks JSON.
async fn server(route: fn(&str) -> (u16, &'static str, String)) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen: Arc<Mutex<Vec<String>>> = Default::default();
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = listener.accept().await.unwrap();
            let log = log.clone();
            tokio::spawn(async move {
                let mut head = vec![];
                let mut buf = [0; 4096];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut buf).await { Ok(0) | Err(_) => return, Ok(n) => head.extend_from_slice(&buf[..n]) }
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let (status, headers, body) = route(head.split_whitespace().nth(1).unwrap_or("/"));
                log.lock().push(head);
                let reply = format!("HTTP/1.1 {status} X\r\n{headers}Set-Cookie: a=b\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = s.write_all(reply.as_bytes()).await;
            });
        }
    });
    (base, seen)
}

fn route(path: &str) -> (u16, &'static str, String) {
    match path {
        "/go" => (302, "Location: /specs/pet%20store\r\n", String::new()),
        "/specs/pet%20store" => (200, "Content-Type: application/json\r\n", "{\"openapi\":\"3.0.0\"}".into()),
        "/named" => (200, "Content-Disposition: attachment; filename=\"../../x.yaml\"\r\n", "a: 1".into()),
        "/page" => (200, "Content-Type: text/html\r\n", "<html></html>".into()),
        "/big" => (200, "Content-Type: text/plain\r\n", "x".repeat((fetch::LIMIT + 1) as usize)),
        "/repos/NgDotNet/packet/releases/latest" => (200, "Content-Type: application/json\r\n", r#"{"tag_name":"v0.10.0","html_url":"https://github.com/NgDotNet/packet/releases/tag/v0.10.0","body":"notes"}"#.into()),
        "/pre/repos/NgDotNet/packet/releases/latest" => (200, "", r#"{"tag_name":"v9.0.0-beta.1","prerelease":true}"#.into()),
        "/bad/repos/NgDotNet/packet/releases/latest" => (500, "", "no".into()),
        _ => (404, "", "missing".into()),
    }
}

#[tokio::test]
async fn documents_are_downloaded_safely() {
    let (base, seen) = server(route).await;
    let e = engine();
    let get = async |p: &str| fetch::document(&e, &format!("{base}{p}"), Default::default()).await;
    let (name, body) = get("/go").await.unwrap();
    assert_eq!((name.as_str(), &body[..]), ("pet store.json", &b"{\"openapi\":\"3.0.0\"}"[..]));
    assert_eq!(get("/named").await.unwrap().0, "x.yaml");
    assert!(get("/page").await.unwrap_err().to_string().contains("web page"));
    assert!(get("/nope").await.unwrap_err().to_string().contains("404"));
    assert!(get("/big").await.unwrap_err().to_string().contains("larger"));
    assert!(fetch::document(&e, "file:///etc/passwd", Default::default()).await.is_err());
    // Cookies set by one answer are not sent with the next request.
    assert!(seen.lock().iter().all(|h| !h.to_ascii_lowercase().contains("\r\ncookie:") && !h.to_ascii_lowercase().contains("authorization:")));
}

#[tokio::test]
async fn linked_spec_changes_are_detected() {
    let (base, _) = server(route).await;
    let dir = std::env::temp_dir().join(format!("packet-spec-{}", packet_core::new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("api.yaml"), "a: 1").unwrap();
    let e = engine();
    let mut link = SpecLink { source: "api.yaml".into(), ..Default::default() };
    assert_eq!(fetch::changed_spec(&e, &link, &dir, Default::default()).await.unwrap().as_deref(), Some("a: 1"));
    link.applied_hash = packet_convert::sync::hash("a: 1");
    assert_eq!(fetch::changed_spec(&e, &link, &dir, Default::default()).await.unwrap(), None);
    link.source = format!("{base}/named");
    assert_eq!(fetch::changed_spec(&e, &link, &dir, Default::default()).await.unwrap(), None);
    link.source = "missing.yaml".into();
    assert!(fetch::changed_spec(&e, &link, &dir, Default::default()).await.is_err());
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn update_check() {
    let (base, seen) = server(route).await;
    let e = engine();
    let found = updates::check_at(&e, &base, "0.9.1").await.unwrap().unwrap();
    assert_eq!((found.version.as_str(), found.notes.as_str()), ("0.10.0", "notes"));
    assert!(found.url.ends_with("/v0.10.0"));
    for current in ["0.10.0", "1.0.0"] { assert_eq!(updates::check_at(&e, &base, current).await.unwrap(), None); }
    assert_eq!(updates::check_at(&e, &format!("{base}/pre"), "0.1.0").await.unwrap(), None);
    assert_eq!(updates::check_at(&e, &format!("{base}/none"), "0.1.0").await.unwrap(), None);
    assert!(updates::check_at(&e, &format!("{base}/bad"), "0.1.0").await.is_err());
    let head = seen.lock()[0].to_ascii_lowercase();
    assert!(head.contains("user-agent: packet\r\n") && !head.contains("packet-token") && !head.contains("cookie"), "{head}");
}
