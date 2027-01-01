//! Defects proven by an independent review, and others of the same kind.
use std::io::Read;
use std::path::{Path, PathBuf};
use super::*;

fn secret_named(k: &str, v: &str) -> Variable { Variable { key: k.into(), value: v.into(), secret: true, ..Default::default() } }
fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        if e.path().is_dir() { copy_dir(&e.path(), &to.join(e.file_name())); } else { std::fs::copy(e.path(), to.join(e.file_name())).unwrap(); }
    }
}
fn entry(request: Request, response: Option<Response>) -> HistoryEntry { HistoryEntry { id: new_id(), at_ms: 0, request, status: None, total_ms: 0.0, response } }

#[test] fn deleting_one_item_does_not_blind_conflict_detection_for_others() {
    let t = Temp::new();
    let (s, _) = t.open();
    let a = Environment { name: "a".into(), ..Default::default() };
    let b = Environment { name: "b".into(), variables: vec![var("k", "mine")], ..Default::default() };
    let (one, mut two) = (coll("one", vec![req("x")]), coll("two", vec![req("y")]));
    s.save_environment(&a).unwrap();
    s.save_environment(&b).unwrap();
    s.save_collection(&one).unwrap();
    s.save_collection(&two).unwrap();
    t.write("environments/b.yaml", &t.read("environments/b.yaml").replace("mine", "OUTSIDE EDIT"));
    t.write("collections/two/y.yaml", &t.read("collections/two/y.yaml").replace("GET", "OUTSIDE"));
    s.delete_environment(&a.id).unwrap();
    s.delete_collection(&one.id).unwrap();
    assert!(s.save_environment(&b).unwrap_err().is::<Conflict>());
    let id = two.items[0].id().to_owned();
    request_mut(&mut two, &id).method = "PUT".into();
    assert!(s.save_collection(&two).unwrap_err().is::<Conflict>());
    assert!(t.read("environments/b.yaml").contains("OUTSIDE EDIT"));
}

#[test] fn only_packet_files_are_migrated() {
    let t = Temp::new();
    let foreign = [("collections/package.json", r#"{"scripts":{"x":"y"},"dependencies":{}}"#), ("environments/tsconfig.json", r#"{"compilerOptions":{}}"#),
        ("collections/package-lock.json", r#"{"id":"x","name":"pkg","lockfileVersion":3}"#), ("environments/launch.json", r#"{"id":1,"name":"n","variables":[]}"#), ("collections/array.json", "[1,2]")];
    for (p, text) in foreign { t.write(p, text); }
    for round in 0..2 {
        let (s, w) = t.open();
        assert!(w.collections.is_empty() && w.environments.is_empty(), "round {round}");
        assert_eq!(s.problems(), vec![]);
        for (p, text) in foreign { assert_eq!(t.read(p), text); }
    }
    assert!(!t.path("backup").exists());
    assert!(Store::open_read_only(&t.0).unwrap().1.collections.is_empty());
    // A workspace.json with someone else's fields keeps them.
    t.write("workspace.json", r#"{"projects":{"a":1}}"#);
    t.open();
    assert!(t.read("workspace.json").contains("\"projects\""));
}

#[test] fn merge_conflicts_in_shared_files_lose_nothing() {
    let t = Temp::new();
    let (s, mut ws) = t.open();
    ws.globals = vec![secret_named("token", "hunter2")];
    s.save_misc(&ws).unwrap();
    let conflicted = |name: &str| {
        let text = t.read(name);
        let both = format!("<<<<<<< HEAD\n{text}=======\n{text}>>>>>>> other\n");
        t.write(name, &both);
        both
    };
    let meta = conflicted("workspace.json");
    let (s, ws) = t.open();
    assert_eq!(ws.globals[0].value, "hunter2", "{:?}", s.problems());
    assert_eq!(s.problems().len(), 1);
    s.save_misc(&ws).unwrap();
    assert_eq!(t.read("workspace.json"), meta, "left as it is");
    assert!(!t.path("workspace.json.corrupt").exists());

    // Without an id to be found, saving a secret is refused and no id is invented.
    t.write("workspace.json", "<<<<<<< HEAD\n");
    let (s, mut ws) = t.open();
    assert!(!s.problems().is_empty());
    ws.globals = vec![secret_named("token", "other")];
    assert!(s.save_misc(&ws).is_err());
    assert_eq!(t.read("workspace.json"), "<<<<<<< HEAD\n");
    t.write("workspace.json", &meta[meta.find('{').unwrap()..meta.find("=======").unwrap()]);

    let globals = conflicted("globals.json");
    let (s, mut ws) = t.open();
    assert!(ws.globals.is_empty());
    assert_eq!(s.problems()[0].path, Path::new("globals.json"));
    ws.cookies = vec![Cookie { name: "c".into(), ..Default::default() }];
    s.save_misc(&ws).unwrap();
    assert!(s.reload_globals().is_err());
    ws.globals = vec![var("new", "1")];
    assert!(s.save_misc(&ws).unwrap_err().is::<Conflict>());
    assert!(Store { root: t.0.clone() }.save_misc(&ws).unwrap_err().is::<Conflict>());
    assert_eq!(t.read("globals.json"), globals);
    s.save_misc_force(&ws).unwrap();
    assert_eq!(t.read("globals.json.corrupt"), globals);
}

#[test] fn active_environments_are_local_and_move_out_of_workspace_json_once() {
    let t = Temp::new();
    t.write("workspace.json", r#"{"active_env":"e1","collection_envs":{"c":"e2"},"id":"abc","format":3}"#);
    assert_eq!(Store::open_read_only(&t.0).unwrap().1.active_env.as_deref(), Some("e1"));
    let (s, mut w) = t.open();
    assert_eq!((w.active_env.as_deref(), w.collection_envs["c"].as_str()), (Some("e1"), "e2"));
    let meta = t.read("workspace.json");
    assert!(!meta.contains("active_env") && meta.contains("abc"));
    assert!(t.read(".gitignore").contains("/local.json"));
    w.active_env = None;
    s.save_misc(&w).unwrap();
    assert_eq!(t.read("workspace.json"), meta);
    assert_eq!(t.open().1.active_env, None);
}

#[test] fn a_plain_backup_holds_no_secrets() {
    let t = Temp::new();
    let (s, _) = t.open();
    t.write("datasets.json", r#"[{"url":"postgres://u:DBPASSWORD@h/db","password":"FIELDPASSWORD"},{"url":"mysql://h/d?password=QUERYPASSWORD"}]"#);
    t.write("environments/p.yaml", "id: e1\nname: p\nvariables:\n- key: t\n  value: HANDWRITTEN\n  secret: true\n- key: u\n  initial: YESWRITTEN\n  secret: yes\n");
    t.write("collections/c/collection.yaml", "id: c\nname: c\nauth:\n  type: oauth2\n  config:\n    grant: password\n    token:\n      access_token: PULLEDTOKEN\n");
    t.write("globals.json", r#"[{"key":"g","value":"GLOBALWRITTEN","secret":true}]"#);
    let zip = s.backup_zip(false).unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(zip)).unwrap();
    for i in 0..zip.len() {
        let mut e = zip.by_index(i).unwrap();
        let mut text = String::new();
        e.read_to_string(&mut text).unwrap();
        for m in ["DBPASSWORD", "FIELDPASSWORD", "QUERYPASSWORD", "HANDWRITTEN", "YESWRITTEN", "PULLEDTOKEN", "GLOBALWRITTEN"] { assert!(!text.contains(m), "{m} in {}", e.name().unwrap()); }
    }
    for (name, text) in [("environments/bad.yaml", "<<<<<<< HEAD\nsecret: true\nvalue: X\n"), ("datasets.json", "[oops")] {
        let before = std::fs::read(t.path(name)).ok();
        t.write(name, text);
        assert!(s.backup_zip(false).unwrap_err().to_string().contains(name));
        match before { Some(b) => std::fs::write(t.path(name), b).unwrap(), None => std::fs::remove_file(t.path(name)).unwrap() }
    }
}

#[test] fn copies_keep_their_own_secrets_and_moves_keep_them() {
    let t = Temp::new();
    let (s, mut ws) = t.open();
    ws.globals = vec![secret_named("token", "hunter2")];
    s.save_misc(&ws).unwrap();
    let copy = Temp::new();
    copy_dir(&t.0, &copy.0);
    let (s2, mut w2) = copy.open();
    assert_eq!(w2.globals[0].value, "hunter2", "a copy starts from the same values");
    w2.globals.clear();
    s2.save_misc(&w2).unwrap();
    assert_eq!(t.open().1.globals[0].value, "hunter2");
    // Changing one later does not reach the other.
    let (s, mut ws) = t.open();
    ws.globals[0].value = "changed".into();
    s.save_misc(&ws).unwrap();
    assert!(copy.open().1.globals.is_empty());
    // Moved away, changed, and moved back.
    let moved = Temp::new();
    std::fs::rename(&t.0, &moved.0).unwrap();
    assert_eq!(Store::open_read_only(&moved.0).unwrap().1.globals[0].value, "changed");
    let (s, mut ws) = moved.open();
    assert_eq!(ws.globals[0].value, "changed");
    ws.globals[0].value = "again".into();
    s.save_misc(&ws).unwrap();
    std::fs::rename(&moved.0, &t.0).unwrap();
    assert_eq!(t.open().1.globals[0].value, "again");
}

#[cfg(unix)]
#[test] fn links_inside_a_workspace_are_not_followed() {
    use std::os::unix::fs::symlink;
    let t = Temp::new();
    let outside = Temp::new();
    for (name, text) in [("shell", "export A=1\n"), ("credentials", "aws_secret_access_key = SUPERSECRET\n"), ("meta.json", "{\"id\":\"x\"}"),
        ("request.yaml", "id: r\nname: Stolen\n"), ("col/collection.yaml", "id: o\nname: Outside\n")] { outside.write(name, text); }
    t.write("collections/c/collection.yaml", "id: c\nname: c\n");
    for (link, target) in [("history.jsonl", "shell"), (".env", "credentials"), ("collections/c/.env", "credentials"), ("globals.json", "meta.json"), ("cookies.json", "meta.json"),
        ("local.json", "meta.json"), ("collections/c/r.yaml", "request.yaml"), ("collections/linked", "col"), ("environments", "col"), ("trash", "col")] {
        symlink(outside.path(target), t.path(link)).unwrap();
    }
    let before = tree(&outside.0);
    let (s, mut w) = t.open();
    assert!(w.dotenv.is_empty() && w.collection_dotenv.is_empty(), "{:?}", w.dotenv);
    assert_eq!((w.collections.len(), w.collections[0].items.len(), w.environments.len()), (1, 0, 0));
    assert!(s.problems().len() >= 5, "{:?}", s.problems());
    s.append_history(&entry(Request::default(), None)).unwrap();
    assert!(s.problems().iter().any(|p| p.path == Path::new("history.jsonl")));
    assert!(s.load_history(10).is_empty() && s.delete_history(&[]).is_err());
    w.globals = vec![var("g", "1")];
    assert!(s.save_misc(&w).is_err());
    assert!(s.save_environment(&Environment::default()).is_err());
    assert!(s.delete_collection(&w.collections[0].id).is_err());
    w.collections[0].items.push(req("r"));
    s.save_collection(&w.collections[0]).unwrap();
    assert_eq!(tree(&outside.0), before);
    assert!(std::fs::symlink_metadata(t.path("collections/c/r.yaml")).unwrap().is_symlink() && t.path("collections/c/r-2.yaml").is_file());
}

#[test] fn a_planted_move_journal_cannot_move_anything_else() {
    let t = Temp::new();
    t.write("keep.txt", "k");
    t.write(".packet-move/journal.json", r#"{"arriving":true,"moves":[["..","collections/a","collections/b"],["x","collections/a","../out"],["y","collections/a","collections"]]}"#);
    t.write(".packet-move/x/f", "1");
    t.write(".packet-move/y/f", "2");
    t.open();
    assert_eq!((t.read("keep.txt"), t.read(".packet-move/x/f"), t.read(".packet-move/y/f")), ("k".into(), "1".into(), "2".into()));
}

#[test] fn very_deep_folders_load_on_a_small_stack_and_survive_saving() {
    // Deeper than the inline limit but real files: all of it loads and stays where it is.
    let t = Temp::new();
    t.write("collections/c/collection.yaml", "id: c\nname: c\n");
    let rel = format!("collections/c/{}", "a/".repeat(30));
    t.write(&format!("{rel}r.yaml"), "id: r\nname: r\n");
    let (s, w) = t.open();
    let mut c = w.collections[0].clone();
    assert!(c.find("r").is_some() && s.problems().is_empty());
    request_mut(&mut c, "r").method = "PUT".into();
    s.save_collection(&c).unwrap();
    assert!(t.read(&format!("{rel}r.yaml")).contains("PUT"));
    assert_eq!(t.open().1.collections[0], c);
    assert_eq!(s.external_changes(), vec![]);

    // Absurdly deep: opened on a worker thread's stack, reported, left alone.
    let root = std::env::temp_dir().join(format!("pkd{}", &new_id()[24..]));
    let guard = Temp(root);
    guard.write("collections/c/collection.yaml", "id: c\nname: c\n");
    let mut p = guard.path("collections/c");
    while p.as_os_str().len() < 950 { p.push("a"); }
    std::fs::create_dir_all(&p).unwrap();
    std::fs::write(p.join("r.yaml"), "id: r\nname: r\n").unwrap();
    let dir = guard.0.clone();
    std::thread::Builder::new().stack_size(2 << 20).spawn(move || {
        let (s, w) = Store::open(&dir).unwrap();
        assert_eq!(s.problems().len(), 1);
        s.save_collection(&w.collections[0]).unwrap();
        assert_eq!(s.external_changes(), vec![]);
    }).unwrap().join().unwrap();
    assert!(p.join("r.yaml").is_file());
}

fn oauth(token: &str) -> Auth {
    let token = OAuth2Token { access_token: token.into(), refresh_token: format!("{token}-refresh"), expires_in: Some(60), ..Default::default() };
    let config = OAuth2 { token, ..Default::default() };
    Auth::OAuth2 { config: Box::new(config) }
}

#[test] fn oauth_tokens_are_kept_outside_the_workspace() {
    let t = Temp::new();
    let (s, _) = t.open();
    let mut c = coll("API", vec![folder("F", vec![req("r")])]);
    c.auth = oauth("TOKEN-col");
    if let Item::Folder(f) = &mut c.items[0] {
        f.auth = oauth("TOKEN-folder");
        if let Item::Request(r) = &mut f.items[0] { r.auth = oauth("TOKEN-req"); }
    }
    s.save_collection(&c).unwrap();
    s.save_version(&c, "v").unwrap();
    s.append_history(&entry(Request { auth: oauth("TOKEN-hist"), ..Default::default() }, None)).unwrap();
    no_plaintext(&t.0, "TOKEN-", "");
    assert_eq!(t.open().1.collections[0], c);
    assert_eq!(s.load_version(&s.versions(&c.id)[0]).unwrap(), c);
    // Cleared, and gone from the store.
    let s = t.open().0;
    if let Auth::OAuth2 { config } = &mut c.auth { config.token = Default::default(); }
    s.save_collection(&c).unwrap();
    assert_eq!(t.open().1.collections[0], c);
    let s = t.open().0;
    s.delete_collection(&c.id).unwrap();
    no_plaintext(&t.path("trash"), "TOKEN-", "");
    s.restore(&c.id).unwrap();
    assert_eq!(t.open().1.collections[0], c);
}

#[test] fn history_never_holds_known_secrets() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let t = Temp::new();
    let (s, _) = t.open();
    let secret = "p@ss w0rd/+=";
    s.save_environment(&Environment { variables: vec![secret_named("k", secret), secret_named("word", "http")], ..Default::default() }).unwrap();
    let basic = STANDARD.encode(format!("user:{secret}"));
    let request = Request {
        url: "https://x.test/?a=p%40ss%20w0rd%2F%2B%3D&b=p%40ss+w0rd%2f%2b%3d".into(),
        headers: vec![KeyValue::new("Authorization", format!("Basic {basic}")), KeyValue::new("X", secret), KeyValue::new("Y", STANDARD.encode(secret))],
        body: Body::Raw { lang: RawLang::Text, text: format!("{{\"p\":\"{secret}\"}}") },
        variables: vec![secret_named("own", "OWN-SECRET")], docs: "OWN-SECRET".into(), ..Default::default()
    };
    let response = Response { body: format!("echo {secret}").into_bytes(), headers: vec![KeyValue::new("Set-Cookie", secret)], ..Default::default() };
    s.append_history(&entry(request, Some(response))).unwrap();
    let text = t.read("history.jsonl");
    for m in [secret, "p%40ss", basic.as_str(), STANDARD.encode(secret).as_str(), "OWN-SECRET", "w0rd"] { assert!(!text.contains(m), "{m}\n{text}"); }
    let h = s.load_history(1);
    assert_eq!(h[0].response.as_ref().unwrap().text(), "echo ***");
    assert_eq!(h[0].request.protocol, Protocol::Http);
}

#[test] fn history_deletes_do_not_drop_what_another_process_appends() {
    let t = Temp::new();
    t.open();
    let writer = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "store::tests::review::history_child"]).env("PK_HISTORY_ROOT", &t.0)
        .stdout(std::process::Stdio::piped()).spawn().unwrap();
    let s = Store { root: t.0.clone() };
    for i in 0..150 { s.delete_history(&[format!("none{i}")]).unwrap(); }
    assert!(writer.wait_with_output().unwrap().status.success());
    assert_eq!(s.load_history(1000).len(), 150);
}
#[test] fn history_child() {
    let Some(root) = std::env::var_os("PK_HISTORY_ROOT") else { return };
    let s = Store { root: PathBuf::from(root) };
    for _ in 0..150 { s.append_history(&entry(Request::default(), None)).unwrap(); }
}

#[test] fn an_interrupted_folder_move_is_finished() {
    for arriving in [false, true] {
        let t = Temp::new();
        let (s, _) = t.open();
        let c = coll("API", vec![folder("one", vec![req("a")]), folder("two", vec![req("b")])]);
        s.save_collection(&c).unwrap();
        // Stopped with both folders set aside (swapping their places).
        t.write(".packet-move/journal.json", &serde_json::json!({ "arriving": arriving, "moves": [["x-0", "collections/api/one", "collections/api/two"], ["x-1", "collections/api/two", "collections/api/one"]] }).to_string());
        std::fs::rename(t.path("collections/api/one"), t.path(".packet-move/x-0")).unwrap();
        std::fs::rename(t.path("collections/api/two"), t.path(".packet-move/x-1")).unwrap();
        let (s, w) = t.open();
        assert_eq!((w.collections[0].clone(), s.problems()), (c, vec![]));
        assert!(!t.path(".packet-move").exists());
        assert_eq!(t.path("collections/api/two/a.yaml").is_file(), arriving);
        assert!(t.read(".gitignore").contains("/.packet-move/"));
    }
}

#[test] fn proxy_passwords_and_passphrases_are_kept_outside_the_workspace() {
    let t = Temp::new();
    let (s, _) = t.open();
    let cert = |host: &str, pass: &str| ClientCert { host: host.into(), port: Some(443), passphrase: pass.into(), ..Default::default() };
    let mut c = coll("API", vec![req("r")]);
    c.proxy = Some(ProxySettings { password: "HUSH-proxy".into(), ..Default::default() });
    c.client_certs = vec![cert("a.test", "HUSH-a"), cert("b.test", "HUSH-b"), cert("c.test", "{{passphrase}}")];
    s.save_collection(&c).unwrap();
    s.save_version(&c, "v").unwrap();
    no_plaintext(&t.0, "HUSH", "");
    assert!(t.read("collections/api/collection.yaml").contains("{{passphrase}}"));
    let (s, w) = t.open();
    assert_eq!(w.collections[0], c);
    c.client_certs.reverse();
    s.save_collection(&c).unwrap();
    assert_eq!(t.open().1.collections[0], c);
    assert_eq!(s.load_version(&s.versions(&c.id)[0]).unwrap().client_certs[0].passphrase, "HUSH-a");
    let s = t.open().0;
    s.delete_collection(&c.id).unwrap();
    no_plaintext(&t.path("trash"), "HUSH", "");
    s.restore(&c.id).unwrap();
    let (s, w) = t.open();
    assert_eq!(w.collections[0], c);
    c.proxy.as_mut().unwrap().password.clear();
    s.save_collection(&c).unwrap();
    assert_eq!(t.open().1.collections[0], c);

    // Typed into the file: read, then moved out at the next save; never in a plain backup.
    let text = t.read("collections/api/collection.yaml").replace("host: a.test", "host: a.test\n    passphrase: HUSH-typed");
    t.write("collections/api/collection.yaml", &text);
    t.write("sync/previous/x.yaml", "password: HUSH-undo\n");
    let (s, w) = t.open();
    assert_eq!(w.collections[0].client_certs.iter().find(|x| x.host == "a.test").unwrap().passphrase, "HUSH-typed");
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(s.backup_zip(false).unwrap())).unwrap();
    for i in 0..zip.len() {
        let mut e = zip.by_index(i).unwrap();
        let mut text = String::new();
        e.read_to_string(&mut text).unwrap();
        assert!(!text.contains("HUSH"), "{}", e.name().unwrap());
    }
    assert!(t.read(".gitignore").contains("/sync/previous/"));
    s.save_collection(&w.collections[0]).unwrap();
    assert!(!t.read("collections/api/collection.yaml").contains("HUSH"));
    assert_eq!(t.open().1.collections[0], w.collections[0]);
}
