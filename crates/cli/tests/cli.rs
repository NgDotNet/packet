use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};

/// Answers every request with `{"ok":true}`.
fn server() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut stream = stream;
                loop {
                    let mut line = String::new();
                    let mut length = 0;
                    loop {
                        line.clear();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 { return; }
                        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") { length = v.trim().parse().unwrap(); }
                        if line == "\r\n" { break; }
                    }
                    reader.read_exact(&mut vec![0; length]).unwrap();
                    // Keeps the load test from churning through ephemeral ports.
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    if stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}").is_err() { return; }
                }
            });
        }
    });
    base
}

fn dir() -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("packet-cli-{}", uuid_like()));
    std::fs::create_dir_all(&d).unwrap();
    d
}
/// A counter, not the clock: macOS timestamps repeat between parallel tests.
fn uuid_like() -> String {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    format!("{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

fn cli(cwd: &std::path::Path, args: &[&str]) -> (i32, String, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_packet-cli")).args(args).current_dir(cwd).env("NO_PROXY", "127.0.0.1").env_remove("PACKET_VAULT_PASSPHRASE").stdin(Stdio::null()).output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

fn write_collection(d: &std::path::Path, expected: u16) {
    let c = serde_json::json!({"id": "c1", "name": "Smoke", "items": [{"kind": "request", "id": "r1", "name": "ping", "url": "{{base}}/ping",
        "examples": [{"name": "ok", "status": 200, "body": "pong"}],
        "scripts": {"post_response": format!("pm.test('status', () => pm.response.to.have.status({expected}));")}}]});
    std::fs::write(d.join("c.json"), c.to_string()).unwrap();
}

#[test]
fn run_exit_codes_and_reports() {
    let (base, d) = (server(), dir());
    let var = format!("base={base}");
    write_collection(&d, 200);
    let (code, out, err) = cli(&d, &["run", "c.json", "--env-var", &var, "-r", "cli,junit,json", "--reporter-junit-export", "j.xml", "--reporter-json-export", "r.json", "-n", "2"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("PASS status") && out.contains("2 requests"), "{out}");
    assert!(std::fs::read_to_string(d.join("j.xml")).unwrap().contains("testsuites"));
    assert!(d.join("r.json").is_file());
    write_collection(&d, 404);
    assert_eq!(cli(&d, &["run", "c.json", "--env-var", &var]).0, 1);
    assert_eq!(cli(&d, &["run", "c.json", "--env-var", &var, "-x"]).0, 0);
    assert_eq!(cli(&d, &["run", "missing.json"]).0, 2);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn send_perf_docs_and_export() {
    let (base, d) = (server(), dir());
    let (code, out, err) = cli(&d, &["send", &format!("{base}/x?a=1"), "-i"]);
    assert!(code == 0 && out.contains("200") && out.contains("{\"ok\":true}"), "{out}{err}");
    write_collection(&d, 200);
    let var = format!("base={base}");
    let (code, out, err) = cli(&d, &["perf", "c.json", "--env-var", &var, "--peak-vu", "2", "-d", "1s", "-p", "fixed", "--pass-if", "less_than(error_rate,1)"]);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(cli(&d, &["perf", "c.json", "--env-var", &var, "--peak-vu", "1", "-d", "1s", "--pass-if", "less_than(avg,0)"]).0, 1);
    let (code, out, err) = cli(&d, &["docs", "c.json"]);
    assert!(code == 0 && out.contains("ping"), "{out}{err}");
    let (code, _, err) = cli(&d, &["export", "c.json", "-f", "v21", "-o", "v21.json"]);
    assert_eq!(code, 0, "{err}");
    let (code, out, err) = cli(&d, &["import", "v21.json", "-o", "out"]);
    assert!(code == 0 && out.contains("Smoke"), "{out}{err}");
    let (code, out, err) = cli(&d, &["codegen", "c.json", "-r", "ping", "-t", "curl", "--env-var", &var]);
    assert!(code == 0 && out.contains("curl") && out.contains("/ping"), "{out}{err}");
    assert_eq!(cli(&d, &["lint", "c.json"]).0, 0);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn mock_and_mcp_processes() {
    let d = dir();
    write_collection(&d, 200);
    let mut child = Command::new(env!("CARGO_BIN_EXE_packet-cli")).args(["mock", "c.json", "-p", "0"]).current_dir(&d).stderr(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stderr.take().unwrap()).read_line(&mut line).unwrap();
    let addr = line.trim().rsplit("//").next().unwrap().to_string();
    let mut s = std::net::TcpStream::connect(&addr).unwrap();
    write!(s, "GET /ping HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(out.ends_with("pong"), "{out}");

    let workspace = d.join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_packet-cli")).args(["mcp", "-w", workspace.to_str().unwrap()]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(), "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}}").unwrap();
    let o = child.wait_with_output().unwrap();
    assert!(String::from_utf8_lossy(&o.stdout).contains("run_collection"));
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn query_and_persist() {
    let (base, d) = (server(), dir());
    std::fs::write(d.join("p.csv"), "name,n\nann,2\nbob,3\n").unwrap();
    let (code, out, err) = cli(&d, &["query", "p.csv", "select name from data where n > ?", "--param", "2", "-f", "csv"]);
    assert!(code == 0 && out.contains("bob") && !out.contains("ann"), "{out}{err}");

    let ws = d.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let ws = ws.to_str().unwrap();
    let c = serde_json::json!({"id": "c9", "name": "P", "items": [{"kind": "request", "id": "r", "name": "a", "url": base,
        "scripts": {"post_response": "pm.globals.set('seen', 'yes');"}}]});
    std::fs::write(d.join("c.json"), c.to_string()).unwrap();
    let globals = d.join("ws/globals.json");
    let saved = || std::fs::read_to_string(&globals).unwrap_or_default();
    assert_eq!(cli(&d, &["run", "c.json", "-w", ws]).0, 0);
    assert!(!saved().contains("seen"));
    let (code, out, err) = cli(&d, &["run", "c.json", "-w", ws, "--persist", "--global-var", "tmp=1"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(saved().contains("seen") && !saved().contains("tmp"), "{}", saved());
    let _ = std::fs::remove_dir_all(d);
}
