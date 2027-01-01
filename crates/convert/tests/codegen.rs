mod common;
use packet_convert::codegen::{TARGETS, generate};
use packet_core::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn requests() -> Vec<Request> {
    let mut out: Vec<Request> = common::bodies().into_iter().map(|body| Request {
        method: if body == Body::None { "GET".into() } else { "POST".into() },
        url: "https://api.test/p/:id".into(),
        path_vars: vec![KeyValue::new("id", "a/b c")],
        params: vec![KeyValue::new("q", "x y&'\"$")],
        headers: vec![KeyValue::new("X-Nasty", "v\"a'l$u\\e #{z}"), KeyValue::new("X-Nasty", "two"), KeyValue::new("X-Empty", "")],
        body,
        ..Default::default()
    }).collect();
    let mut all = out[1].clone();
    all.settings = RequestSettings { verify_tls: Some(false), follow_redirects: Some(false), timeout_ms: Some(1500), ..Default::default() };
    all.method = "PURGE".into();
    out.push(all);
    out
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("packet-codegen-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Whether a tool really works: on Windows, `bash` may be a WSL launcher without a Linux system behind it.
fn usable(tool: &str) -> bool {
    // gofmt has no --version flag and always exits with an error for it.
    Command::new(tool).arg("--version").output().is_ok_and(|o| o.status.success() || tool == "gofmt")
}

/// Runs a checker over every request for one target; skipped when the tool is absent.
fn check(target: &str, file: &str, tool: &str, args: &[&str]) {
    if !usable(tool) {
        eprintln!("skipping {target}: {tool} not available");
        return;
    }
    let d = dir(target);
    let path = d.join(file);
    for (n, r) in requests().iter().enumerate() {
        let code = generate(target, r).unwrap();
        std::fs::write(&path, if target.starts_with("php") { code.clone() } else { format!("{code}\n") }).unwrap();
        let o = Command::new(tool).args(args).arg(&path).current_dir(&d).output().unwrap();
        assert!(o.status.success(), "{target} #{n}: {}\n{code}", String::from_utf8_lossy(&o.stderr));
    }
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn has_all_targets() {
    assert_eq!(TARGETS.len(), 34);
    for t in TARGETS {
        for r in requests() {
            let code = generate(t.id, &r).unwrap();
            assert!(code.contains("api.test"), "{}: {code}", t.id);
        }
    }
    assert!(generate("nope", &Request::default()).is_err());
}

#[test]
fn url_is_encoded_once() {
    let r = Request { url: "http://h.test/a b/%20/:x".into(), path_vars: vec![KeyValue::new("x", "1?2")], params: vec![KeyValue::new("k&", "%41 =#")], ..Default::default() };
    assert_eq!(generate("curl", &r).unwrap(), "curl --location 'http://h.test/a%20b/%20/1%3F2?k%26=%41%20=%23'");
}

#[test]
fn javascript_syntax() {
    for t in ["javascript-fetch", "javascript-jquery", "javascript-xhr", "nodejs-axios", "nodejs-native", "nodejs-request", "nodejs-unirest"] {
        check(t, "s.js", "node", &["--check"]);
    }
}
#[test]
fn python_syntax() {
    for t in ["python-requests", "python-http-client"] {
        check(t, "s.py", "python3", &["-I", "-c", "import sys; compile(open(sys.argv[1], encoding='utf-8').read(), 's', 'exec')"]);
    }
}
#[test]
fn shell_syntax() {
    for t in ["curl", "shell-httpie", "shell-wget"] {
        check(t, "s.sh", "bash", &["-n"]);
    }
}
#[test]
fn ruby_php_go_syntax() {
    check("ruby-nethttp", "s.rb", "ruby", &["-c"]);
    for t in ["php-curl", "php-guzzle", "php-httprequest2", "php-pecl-http"] {
        check(t, "s.php", "php", &["-l"]);
    }
    check("go-native", "s.go", "gofmt", &["-l"]);
}
#[test]
fn c_family_syntax() {
    if cfg!(target_os = "macos") {
        check("c-libcurl", "s.c", "clang", &["-fsyntax-only", "-Werror=trigraphs"]);
        check("objc-nsurlsession", "s.m", "clang", &["-fsyntax-only", "-fobjc-arc"]);
        check("swift-urlsession", "s.swift", "swiftc", &["-parse"]);
    }
    check("rust-reqwest", "s.rs", "rustfmt", &["--edition", "2024", "--emit", "stdout"]);
}

/// One-shot HTTP server returning what it received.
fn serve() -> (u16, std::thread::JoinHandle<(String, Vec<u8>)>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let h = std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let mut r = BufReader::new(s);
        let (mut head, mut len) = (String::new(), 0);
        loop {
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            if line == "\r\n" || line.is_empty() {
                break;
            }
            if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                len = v.trim().parse().unwrap();
            }
            if line.to_ascii_lowercase().starts_with("expect:") {
                r.get_mut().write_all(b"HTTP/1.1 100 Continue\r\n\r\n").unwrap();
            }
            head.push_str(&line);
        }
        let mut body = vec![0; len];
        r.read_exact(&mut body).unwrap();
        r.get_mut().write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").unwrap();
        (head, body)
    });
    (port, h)
}

/// Executes generated snippets and checks the bytes that arrive.
#[test]
fn snippets_send_exactly_what_was_asked() {
    let d = dir("run");
    let file = d.join("up.txt");
    std::fs::write(&file, "file-bytes").unwrap();
    let bodies = [
        Body::Raw { lang: RawLang::Text, text: common::NASTY.into() },
        Body::UrlEncoded { fields: vec![KeyValue::new("a b", common::NASTY)] },
        Body::Binary { path: file.to_str().unwrap().into() },
        Body::FormData { parts: vec![
            FormPart { key: "t".into(), value: common::NASTY.into(), ..Default::default() },
            FormPart { key: "f".into(), is_file: true, files: vec![file.to_str().unwrap().into()], ..Default::default() },
        ] },
    ];
    let runners = [("curl", "bash"), ("python-http-client", "python3"), ("nodejs-native", "node"), ("ruby-nethttp", "ruby")];
    for (target, tool) in runners {
        if !usable(tool) {
            eprintln!("skipping {target}: {tool} not available");
            continue;
        }
        for body in &bodies {
            let (port, server) = serve();
            let r = Request { method: "POST".into(), url: format!("http://127.0.0.1:{port}/p"), headers: vec![KeyValue::new("X-Nasty", "v\"a'l$u\\e #{z} `x`")], body: body.clone(), ..Default::default() };
            let code = generate(target, &r).unwrap();
            let script = d.join("run");
            std::fs::write(&script, &code).unwrap();
            let out = Command::new(tool).arg(&script).env("no_proxy", "*").env_remove("http_proxy").stdin(Stdio::null()).output().unwrap();
            if !out.status.success() {
                // unblock the listener before reporting
                let _ = std::net::TcpStream::connect(("127.0.0.1", port));
                panic!("{target}: {}\n{code}", String::from_utf8_lossy(&out.stderr));
            }
            let (head, got) = server.join().unwrap();
            let got = String::from_utf8_lossy(&got).into_owned();
            assert!(head.to_ascii_lowercase().contains("x-nasty: v\"a'l$u\\e #{z} `x`"), "{target}: {head}");
            match body {
                Body::Raw { text, .. } => assert_eq!(&got, text, "{target}\n{code}"),
                Body::UrlEncoded { .. } => assert!(got.starts_with("a+b=q%22uote+%27single%27"), "{target}: {got}"),
                Body::Binary { .. } => assert_eq!(got, "file-bytes", "{target}"),
                _ => assert!(got.contains(common::NASTY) && got.contains("file-bytes") && got.contains("filename=\"up.txt\""), "{target}: {got}\n{code}"),
            }
        }
    }
    let _ = std::fs::remove_dir_all(d);
}
