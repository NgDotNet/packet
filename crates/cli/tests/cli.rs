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

/// Every run gets its own app directory: the tests must never open the user's workspaces.
fn command(cwd: &std::path::Path, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_packet-cli"));
    c.args(args).current_dir(cwd).env("PACKET_HOME", cwd.join("home")).env("NO_PROXY", "127.0.0.1").env_remove("PACKET_VAULT_PASSPHRASE");
    c
}

fn cli(cwd: &std::path::Path, args: &[&str]) -> (i32, String, String) {
    let o = command(cwd, args).stdin(Stdio::null()).output().unwrap();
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
    let mut child = command(&d, &["mock", "c.json", "-p", "0"]).stderr(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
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
    let mut child = command(&d, &["mcp", "-w", workspace.to_str().unwrap()]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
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

#[test]
fn run_with_tags_prompts_env_files_and_detailed_reports() {
    let (base, d) = (server(), dir());
    let c = serde_json::json!({"id": "c2", "name": "Tagged",
        "environments": [{"id": "e1", "name": "staging", "variables": [{"key": "who", "value": "stage-user"}]}],
        "items": [
            {"kind": "request", "id": "r1", "name": "smoke", "tags": ["smoke"], "url": "{{base}}/{{who}}", "headers": [{"key": "X-Key", "value": "{{process.env.API_KEY}}"}, {"key": "X-Code", "value": "{{?Code}}"}, {"key": "X-Home", "value": "{{process.env.PACKET_TEST_OS}}"}]},
            {"kind": "request", "id": "r2", "name": "slow", "tags": ["smoke", "slow"], "url": "{{base}}/slow"}]});
    std::fs::write(d.join("c.json"), c.to_string()).unwrap();
    std::fs::write(d.join(".env"), "# comment\nexport API_KEY=\"dotenv-secret-77\"\n").unwrap();
    let var = format!("base={base}");
    let args = ["run", "c.json", "--env-var", &var, "--collection-env", "staging", "--tags", "smoke", "--exclude-tags", "slow", "-r", "cli,json", "--reporter-json-export", "r.json", "--report-details", "--os-env"];
    let (code, _, err) = cli(&d, &args);
    assert!(code == 2 && err.contains("no value for prompt 'Code'") && err.contains("--prompt"), "{code} {err}");
    let o = command(&d, &args).args(["--prompt", "Code=prompted-55"]).env("PACKET_TEST_OS", "from-the-os").output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let report = std::fs::read_to_string(d.join("r.json")).unwrap();
    // An unresolved reference would stay in the report as written.
    assert!(report.contains("/stage-user") && !report.contains("{{process.env") && !report.contains("/slow"), "{report}");
    assert!(!report.contains("dotenv-secret-77") && !report.contains("prompted-55") && !report.contains("from-the-os"), "{report}");
    assert!(cli(&d, &["run", "c.json", "--tags", "nope"]).2.contains("matches the tags"));
    assert!(cli(&d, &["run", "c.json", "--collection-env", "prod"]).2.contains("no environment 'prod'"));
    let (code, out, err) = cli(&d, &["send", &format!("{base}/x?c={{{{?Code}}}}"), "--prompt", "Code=1"]);
    assert_eq!(code, 0, "{out}{err}");
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn mocks_from_openapi_and_saved_definitions() {
    let d = dir();
    std::fs::write(d.join("api.yaml"), "openapi: 3.0.0\ninfo: {title: Pets, version: '1'}\npaths:\n  /pets:\n    get:\n      responses:\n        '200':\n          description: ok\n          content:\n            application/json:\n              example: {name: Rex}\n").unwrap();
    let ws = d.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("mock-servers.json"), serde_json::json!([{"name": "hand", "port": 0, "source": {"type": "routes", "routes": [{"method": "GET", "path": "/pets", "responses": [{"name": "one", "status": 200, "body": "by hand"}]}]}}]).to_string()).unwrap();
    for (args, want) in [(vec!["mock", "api.yaml", "-p", "0", "--trace"], "Rex"), (vec!["mock", "--saved", "hand", "-w", ws.to_str().unwrap()], "by hand")] {
        let mut child = command(&d, &args).stderr(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut errors = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        while !line.contains("listening") { line.clear(); assert!(errors.read_line(&mut line).unwrap() > 0, "mock did not start"); }
        let addr = line.trim().rsplit("//").next().unwrap().to_string();
        let mut s = std::net::TcpStream::connect(&addr).unwrap();
        write!(s, "GET /pets HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        let mut log = BufReader::new(child.stdout.take().unwrap());
        let mut first = String::new();
        log.read_line(&mut first).unwrap();
        if args.contains(&"--trace") { first.clear(); log.read_line(&mut first).unwrap(); assert!(first.contains("chose GET /pets"), "{first}"); }
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(out.contains(want), "{out}");
    }
    assert!(cli(&d, &["mock", "--saved", "none", "-w", ws.to_str().unwrap()]).2.contains("no mock 'none'"));
    let _ = std::fs::remove_dir_all(d);
}

fn snapshot(root: &std::path::Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let mut out = vec![];
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(dir).unwrap() {
            let path = e.unwrap().path();
            if path.is_dir() { out.push((path.clone(), vec![])); stack.push(path); } else { out.push((path.clone(), std::fs::read(path).unwrap())); }
        }
    }
    out.sort();
    out
}

#[test]
fn reading_commands_leave_an_old_layout_workspace_untouched() {
    let (base, d) = (server(), dir());
    let ws = d.join("ws");
    std::fs::create_dir_all(ws.join("collections")).unwrap();
    write_collection(&d, 200);
    std::fs::copy(d.join("c.json"), ws.join("collections/c1.json")).unwrap();
    std::fs::write(ws.join("globals.json"), "[]").unwrap();
    let before = snapshot(&ws);
    let (w, var) = (ws.to_str().unwrap(), format!("base={base}"));
    for args in [
        vec!["run", "Smoke", "-w", w, "--env-var", &var], vec!["export", "Smoke", "-w", w], vec!["export", "Smoke", "-w", w, "-f", "bruno"],
        vec!["docs", "Smoke", "-w", w], vec!["lint", "Smoke", "-w", w], vec!["codegen", "Smoke", "-w", w, "-r", "ping", "-t", "curl", "--env-var", &var],
        vec!["send", "ping", "-w", w, "--env-var", &var], vec!["perf", "Smoke", "-w", w, "--env-var", &var, "--peak-vu", "1", "-d", "1s"],
        vec!["backup", "-w", w, "-o", "b.zip"],
    ] {
        let (code, out, err) = cli(&d, &args);
        assert_eq!(code, 0, "{args:?} {out}{err}");
        assert!(before == snapshot(&ws), "{args:?} changed the workspace");
    }
    let mut child = command(&d, &["mock", "Smoke", "-w", w, "-p", "0"]).stderr(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stderr.take().unwrap()).read_line(&mut line).unwrap();
    assert!(line.contains("listening"), "{line}");
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(before == snapshot(&ws), "mock changed the workspace");

    // Commands that save refuse instead of converting unasked; `convert` does it and can be undone.
    assert_eq!(cli(&d, &["export", "c.json", "-o", "n.json"]).0, 0);
    std::fs::write(ws.join("collections/package.json"), "{\"name\":\"not ours\"}").unwrap();
    let before = snapshot(&ws);
    for args in [vec!["import", "n.json", "-w", w], vec!["run", "Smoke", "-w", w, "--env-var", &var, "--persist"]] {
        let (code, _, err) = cli(&d, &args);
        assert!(code != 0 && err.contains("packet-cli convert"), "{args:?} {err}");
        assert!(before == snapshot(&ws), "{args:?} converted the workspace");
    }
    assert!(cli(&d, &["convert", "-w", w]).1.contains("converted 1 collections"));
    assert!(ws.join("collections/smoke/collection.yaml").exists() && ws.join("collections/package.json").exists());
    assert!(cli(&d, &["convert", "-w", w]).1.contains("already in the current format"));
    assert_eq!(cli(&d, &["import", "n.json", "-w", w]).0, 0);
    assert!(cli(&d, &["convert", "--undo", "-w", w]).1.contains("put back"));
    assert!(ws.join("collections/c1.json").exists());

    // The backup restores to a new place and runs there; a used directory is refused.
    let (code, out, err) = cli(&d, &["restore", "b.zip", "--into", "copy"]);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(cli(&d, &["run", "Smoke", "-w", d.join("copy").to_str().unwrap(), "--env-var", &var]).0, 0);
    assert!(cli(&d, &["restore", "b.zip", "--into", "copy"]).2.contains("not empty"));
    assert!(cli(&d, &["backup", "-w", w, "-o", "b.zip"]).2.contains("already exists"));
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn bruno_and_insomnia_convert_both_ways() {
    let (base, d) = (server(), dir());
    write_collection(&d, 200);
    let var = format!("base={base}");
    for (format, file) in [("bruno", "b.json"), ("bruno-zip", "b.zip"), ("opencollection", "o.yml")] {
        let (code, out, err) = cli(&d, &["export", "c.json", "-f", format, "-o", file]);
        assert_eq!(code, 0, "{format} {out}{err}");
        let (code, out, err) = cli(&d, &["run", file, "--env-var", &var]);
        assert!(code == 0 && out.contains("1 requests") && out.contains("PASS status"), "{format} {out}{err}");
    }
    assert!(cli(&d, &["export", "c.json", "-f", "bruno-zip"]).2.contains("needs --out"));
    std::fs::write(d.join("i.json"), serde_json::json!({"_type": "export", "__export_format": 4, "resources": [
        {"_type": "workspace", "_id": "w1", "name": "Ins"},
        {"_type": "request", "_id": "q1", "parentId": "w1", "name": "one", "method": "GET", "url": format!("{base}/i")}]}).to_string()).unwrap();
    let (code, out, err) = cli(&d, &["run", "i.json"]);
    assert!(code == 0 && out.contains("1 requests"), "{out}{err}");
    let ws = d.join("new-ws");
    std::fs::create_dir_all(&ws).unwrap();
    let (code, out, err) = cli(&d, &["import", "b.zip", "-w", ws.to_str().unwrap()]);
    assert!(code == 0 && out.contains("1 collections"), "{out}{err}");
    let (code, out, err) = cli(&d, &["run", "Smoke", "-w", ws.to_str().unwrap(), "--env-var", &var]);
    assert_eq!(code, 0, "{out}{err}");
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn persist_writes_the_collection_environment_back() {
    let (base, d) = (server(), dir());
    let ws = d.join("ws");
    std::fs::create_dir_all(ws.join("collections")).unwrap();
    let c = serde_json::json!({"id": "c7", "name": "E", "environments": [{"id": "e7", "name": "dev", "variables": [{"key": "token", "value": "old"}]}],
        "items": [{"kind": "request", "id": "r", "name": "a", "url": base, "scripts": {"post_response": "pm.environment.set('token', 'fresh');"}}]});
    std::fs::write(ws.join("collections/c7.json"), c.to_string()).unwrap();
    let w = ws.to_str().unwrap();
    assert_eq!(cli(&d, &["convert", "-w", ws.to_str().unwrap()]).0, 0);
    let (code, out, err) = cli(&d, &["run", "E", "-w", w, "--collection-env", "dev", "--persist"]);
    assert_eq!(code, 0, "{out}{err}");
    let (code, out, err) = cli(&d, &["export", "E", "-w", w, "-f", "native"]);
    assert!(code == 0 && out.contains("\"fresh\"") && !out.contains("\"old\""), "{out}{err}");
    let _ = std::fs::remove_dir_all(d);
}
