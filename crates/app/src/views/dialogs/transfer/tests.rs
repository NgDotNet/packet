//! Import from disk, text, the web and git, and export back out.
use super::{export, import};
use crate::views::{dialogs::Dialog, git::tests::{Harness, identity, sh}};
use packet_core::{store::Store, *};
use std::{io::{Read, Write}, sync::Arc};

const POSTMAN: &str = r#"{"info":{"name":"From Postman","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},"item":[{"name":"Ping","request":{"method":"GET","url":"https://x.test/ping"}}]}"#;

fn sample() -> Collection {
    let r = Request { id: "r".into(), name: "Ping".into(), url: "{{base}}/ping".into(), ..Default::default() };
    let secret = Variable { key: "token".into(), value: "local-only".into(), initial: "shared-secret-9".into(), secret: true, ..Default::default() };
    let env = Environment { id: "ce".into(), name: "Local".into(), variables: vec![Variable { key: "base".into(), value: "http://127.0.0.1".into(), initial: "http://127.0.0.1".into(), ..Default::default() }, secret], ..Default::default() };
    Collection { id: "c".into(), name: "Ping/Pong".into(), items: vec![Item::Request(Box::new(r))], environments: vec![env], ..Default::default() }
}

fn preview(h: &mut Harness) -> packet_convert::import::Imported {
    h.wait("preview", |a| a.git.transfer.busy.is_none() && (a.git.transfer.found.is_some() || !a.git.transfer.errors.is_empty()));
    h.app.git.transfer.found.take().unwrap_or_else(|| panic!("{:?}", h.app.git.transfer.errors))
}

#[test]
fn bruno_zip_previews_then_keeps_collection_environments() {
    let mut h = Harness::new();
    let (zip, _) = packet_convert::export::bruno_zip(&sample(), &[]).unwrap();
    let file = h.dir.join("pp.zip");
    std::fs::write(&file, zip).unwrap();
    import::import_path(&mut h.app, file);
    assert!(matches!(h.app.dialog, Some(Dialog::Import { .. })));
    h.frame();
    let found = preview(&mut h);
    assert_eq!((found.collections.len(), found.collections[0].environments.len()), (1, 1));
    import::apply(&mut h.app, found);
    let (_, ws) = Store::open(&h.dir).unwrap();
    let c = ws.collections.iter().find(|c| c.name == "Ping/Pong").unwrap();
    assert_eq!(c.environments[0].name, "Local", "collection environments must be saved");
    // A file that is nothing gives an error, not an empty import.
    let bad = h.dir.join("bad.json");
    std::fs::write(&bad, "{\"hello\":1}").unwrap();
    h.app.git.transfer.clear();
    import::import_path(&mut h.app, bad);
    h.wait("error", |a| a.git.transfer.busy.is_none() && !a.git.transfer.errors.is_empty());
    assert!(h.app.git.transfer.found.is_none());
}

#[test]
fn folders_and_git_clones_offer_what_they_hold() {
    let mut h = Harness::new();
    let repo = h.dir.join("source");
    let (files, _) = packet_convert::export::bruno_folder(&sample(), &[]);
    export::write_into(&repo.join("bruno"), &files).unwrap();
    std::fs::write(repo.join("ping.postman_collection.json"), POSTMAN).unwrap();
    std::fs::write(repo.join("package.json"), "{\"name\":\"x\",\"version\":\"1\"}").unwrap();
    sh(&repo, &["init", "-b", "main"]);
    identity(&repo);
    sh(&repo, &["add", "-A"]);
    sh(&repo, &["commit", "-m", "x"]);

    h.app.git.transfer.source = import::Source::Git;
    h.app.git.transfer.git_url = repo.display().to_string();
    h.app.git.transfer.into = h.dir.join("cloned").display().to_string();
    h.app.dialog = Some(Dialog::import());
    import::clone(&mut h.app);
    h.wait("clone", |a| a.git.transfer.scan.is_some());
    let scan = h.app.git.transfer.scan.clone().unwrap();
    assert_eq!(scan.workspace, None);
    assert_eq!(scan.bruno.len(), 1);
    assert_eq!(scan.files.iter().map(|f| f.0.display().to_string()).collect::<Vec<_>>(), ["ping.postman_collection.json"]);
    h.frame();
    import::preview_scan(&mut h.app);
    let found = preview(&mut h);
    let mut names: Vec<_> = found.collections.iter().map(|c| c.name.clone()).collect();
    names.sort();
    assert_eq!(names, ["From Postman", "Ping/Pong"]);
    assert_eq!(import::repo_name("git@host:team/api.git"), "api");

    // A Packet workspace is recognised and can be copied without being touched.
    let other = Harness::new();
    let scan = import::scan(&other.dir);
    assert_eq!(scan.workspace, Some(false));
    assert!(scan.files.is_empty() && scan.bruno.is_empty());

    h.app.git.transfer.clear();
    h.app.git.transfer.git_url = "ext::sh -c id".into();
    import::clone(&mut h.app);
    h.wait("refused", |a| a.git.transfer.busy.is_none() && !a.git.transfer.errors.is_empty());
}

#[test]
fn a_web_address_is_downloaded_and_previewed() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/c.postman_collection.json", l.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let _ = s.read(&mut [0; 4096]).unwrap();
        write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{POSTMAN}", POSTMAN.len()).unwrap();
    });
    let mut h = Harness::new();
    h.app.git.transfer.url = url;
    import::fetch_url(&mut h.app);
    assert_eq!(preview(&mut h).collections[0].name, "From Postman");
    server.join().unwrap();
}

#[test]
fn every_export_format_renders_warns_and_never_overwrites_unasked() {
    let c = sample();
    for f in [export::POSTMAN, export::OPENAPI, export::MARKDOWN, export::HTML, export::BRUNO_JSON, export::BRUNO_FOLDER, export::BRUNO_ZIP, export::OPENCOLLECTION] {
        let out = export::render(&c, &c.environments, f).unwrap();
        assert!(!out.files.is_empty() && out.files.iter().all(|f| !f.1.is_empty()), "format {f}");
        assert!(out.files.iter().all(|f| !String::from_utf8_lossy(&f.1).contains("local-only")), "format {f} leaks a local secret");
    }
    let out = export::render(&c, &c.environments, export::POSTMAN).unwrap();
    assert_eq!(out.files.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["Ping-Pong.postman_collection.json", "Local.postman_environment.json"]);
    assert!(out.warnings.iter().any(|w| w.contains("plain text")), "{:?}", out.warnings);
    let back = packet_convert::import::import_bytes(&out.files[0].0, &out.files[0].1).unwrap();
    assert_eq!(back.collections[0].name, "Ping/Pong");

    let mut h = Harness::new();
    let target = h.dir.join("out");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("Local.postman_environment.json"), "keep me").unwrap();
    let out = Arc::new(out);
    export::save_into(&mut h.app, target.clone(), out.clone());
    let confirm = h.app.confirm.take().expect("asks before replacing");
    assert!(confirm.body.contains("Local.postman_environment.json"));
    assert_eq!(std::fs::read_to_string(target.join("Local.postman_environment.json")).unwrap(), "keep me");
    assert!(!target.join("Ping-Pong.postman_collection.json").exists(), "nothing is written before the answer");
    (confirm.on_ok)(&mut h.app);
    h.wait("written", |_| target.join("Ping-Pong.postman_collection.json").exists());
    assert!(export::write_into(&target, &[("../escape".into(), vec![1])]).is_err());
}

#[test]
fn preview_wording_is_plain_and_skips_zeros() {
    assert_eq!(import::summary(1, 3, 0, 0), "Found 1 collection and 3 requests");
    assert_eq!(import::summary(0, 0, 2, 0), "Found 2 environments");
    assert_eq!(import::format_name("bruno-folder"), "Bruno folder");
    assert_eq!(import::format_name("openapi-3.0"), "OpenAPI 3.0");
}

#[test]
fn an_imported_specification_is_linked_only_when_accepted() {
    let mut h = Harness::new();
    let file = h.dir.join("pets.yaml");
    std::fs::write(&file, "openapi: 3.0.3\ninfo: { title: Pets, version: '1' }\npaths:\n  /pets:\n    get:\n      responses: { '200': { description: OK } }\n").unwrap();
    import::import_path(&mut h.app, file.clone());
    let found = preview(&mut h);
    import::apply(&mut h.app, found);
    let linked = |a: &crate::state::AppState| a.ws.collections.iter().find(|c| c.name == "Pets").unwrap().spec.clone();
    assert!(linked(&h.app).is_none(), "nothing is linked before the question is answered");
    let ask = h.app.confirm.take().expect("the offer");
    assert!(ask.body.contains("pets.yaml"));
    (ask.on_ok)(&mut h.app);
    let spec = linked(&h.app).unwrap();
    assert!(spec.source.ends_with("pets.yaml") && spec.poll_minutes == 0);
    h.wait("baseline", |a| a.ws.collections.iter().any(|c| c.spec.as_ref().is_some_and(|s| !s.applied_hash.is_empty())));
}

#[test]
fn a_copied_workspace_is_inert_and_read_only_imports_say_nothing_was_saved() {
    let mut other = Harness::new();
    let c = other.app.collection_mut("c1").unwrap();
    c.spec = Some(SpecLink { source: "http://127.0.0.1:1/spec".into(), poll_minutes: 1, ..Default::default() });
    c.auth = Auth::OAuth2 { config: Box::new(OAuth2 { auto_fetch: true, ..Default::default() }) };
    let c = c.clone();
    other.app.store.save_collection(&c).unwrap();
    let mut h = Harness::new();
    h.app.dialog = Some(Dialog::import());
    h.app.git.transfer.scan = Some(import::scan(&other.dir));
    import::copy_workspace(&mut h.app, other.dir.clone());
    let found = preview(&mut h);
    let copied = &found.collections[0];
    assert!(copied.spec.is_none() && matches!(&copied.auth, Auth::OAuth2 { config } if !config.auto_fetch));
    let before = h.app.ws.collections.len();
    h.app.files.read_only = true;
    assert!(!import::apply(&mut h.app, found));
    assert_eq!(h.app.ws.collections.len(), before);
}
