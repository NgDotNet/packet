//! Outside edits, conversion, saving, shortcuts, secret managers and workspace tools, driven
//! through the real state against temp folders and 127.0.0.1 servers.
use crate::{state::{*, workspace::*}, theme, views::{self, dialogs::{secretmgr, workspaces}, reveal, shortcuts}};
use packet_core::{store::Store, vault::Vault, *};
use eframe::egui;
use std::{io::{Read, Write}, path::{Path, PathBuf}, time::{Duration, Instant}};

struct Dir(PathBuf);
impl Drop for Dir { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
fn temp() -> Dir {
    // Everything Packet keeps outside a workspace must go to a temp folder too.
    let d = std::env::temp_dir().join(format!("packet-shell-{}", new_id()));
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

struct Harness { app: AppState, ctx: egui::Context, _rt: tokio::runtime::Runtime, time: f64, dir: Dir }

impl Harness {
    fn open(dir: Dir) -> Self {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let (store, ws) = load(&dir.0).unwrap();
        let app = AppState::new(store, ws, AppSettings::default(), rt.handle().clone(), ctx.clone(), false);
        Self { app, ctx, _rt: rt, time: 0.0, dir }
    }
    /// A workspace with one collection of two requests and one environment, saved to disk.
    fn new() -> Self {
        let dir = temp();
        let (store, _) = Store::open(&dir.0).unwrap();
        let req = |id: &str, name: &str| Item::Request(Box::new(Request { id: id.into(), name: name.into(), method: "GET".into(), url: format!("http://127.0.0.1/{id}"), ..Default::default() }));
        store.save_collection(&Collection { id: "c1".into(), name: "Shop".into(), items: vec![req("one", "One"), req("two", "Two")], ..Default::default() }).unwrap();
        store.save_environment(&Environment { id: "e1".into(), name: "Local".into(), variables: vec![Variable { key: "host".into(), value: "a".into(), ..Default::default() }], ..Default::default() }).unwrap();
        Self::open(dir)
    }
    fn frame(&mut self, events: Vec<egui::Event>) {
        self.time += 0.1;
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(Default::default(), egui::vec2(1280.0, 800.0))), time: Some(self.time), events, focused: true, ..Default::default() };
        self.app.drain();
        self.app.apply_theme(&self.ctx);
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(input, |ui| views::root(ui, app));
        out.textures_delta.clear();
    }
    fn wait(&mut self, done: impl Fn(&AppState) -> bool) {
        let start = Instant::now();
        while !done(&self.app) {
            assert!(start.elapsed() < Duration::from_secs(10), "timed out");
            std::thread::sleep(Duration::from_millis(10));
            self.frame(vec![]);
        }
    }
    fn file(&self, rel: &str) -> PathBuf { self.dir.0.join(rel) }
    fn read(&self, rel: &str) -> String { std::fs::read_to_string(self.file(rel)).unwrap() }
    /// What an editor or git would do.
    fn outside(&self, rel: &str, from: &str, to: &str) {
        let text = self.read(rel);
        assert!(text.contains(from), "{rel} has no {from}: {text}");
        std::fs::write(self.file(rel), text.replace(from, to)).unwrap();
    }
    fn open_request(&mut self, id: &str) -> u64 { self.app.open_request("c1", id, true); self.app.tabs[self.app.active].id }
    fn tab(&mut self, id: u64) -> &mut RequestTab { self.app.request_tab_mut(id).unwrap() }
    fn save(&mut self, id: u64) -> bool { let i = self.app.tab_index(id).unwrap(); self.app.save_tab(i, None) }
}

const ONE: &str = "collections/shop/one.yaml";
const TWO: &str = "collections/shop/two.yaml";

#[test]
fn unmodified_tabs_reload_quietly_and_deleted_ones_stay_as_drafts() {
    let mut h = Harness::new();
    let one = h.open_request("one");
    let two = h.open_request("two");
    h.outside(ONE, "127.0.0.1/one", "127.0.0.1/changed-outside");
    std::fs::remove_file(h.file(TWO)).unwrap();
    h.app.sync_outside();
    assert_eq!(h.tab(one).draft.url, "http://127.0.0.1/changed-outside");
    assert!(!h.tab(one).dirty() && h.app.files.clashes.is_empty());
    let t = h.tab(two);
    assert!(t.saved.is_none() && t.collection.is_none() && t.dirty() && t.draft.url.ends_with("/two"));
    // A collection made outside appears.
    std::fs::create_dir_all(h.file("collections/new")).unwrap();
    std::fs::write(h.file("collections/new/collection.yaml"), "id: c9\nname: Pulled\n").unwrap();
    h.app.sync_outside();
    assert!(h.app.collection("c9").is_some());
}

#[test]
fn an_unsaved_tab_offers_mine_theirs_or_both_and_loses_neither() {
    for choice in [Choice::Mine, Choice::Theirs, Choice::Both] {
        let mut h = Harness::new();
        let id = h.open_request("one");
        h.tab(id).draft.url = "http://mine".into();
        h.outside(ONE, "http://127.0.0.1/one", "http://theirs");
        // Saving must not overwrite: it asks.
        assert!(!h.save(id));
        assert!(h.app.tab_clash(id) && h.app.files.show_clash);
        assert!(h.read(ONE).contains("http://theirs"));
        h.frame(vec![]);
        h.app.resolve_clash(0, choice);
        let versions: String = h.app.store.versions("c1").iter().map(|v| std::fs::read_to_string(&v.path).unwrap()).collect();
        match choice {
            Choice::Mine => {
                assert!(h.read(ONE).contains("http://mine") && !h.tab(id).dirty());
                assert!(versions.contains("http://theirs"), "the other version is kept");
            }
            Choice::Theirs => {
                assert_eq!(h.tab(id).draft.url, "http://theirs");
                assert!(h.read(ONE).contains("http://theirs"));
                h.app.reopen_closed(None);
                assert!(matches!(&h.app.tabs[h.app.active].kind, TabKind::Request(r) if r.draft.url == "http://mine" && r.saved.is_none()));
            }
            Choice::Both => {
                assert_eq!(h.tab(id).draft.url, "http://theirs");
                let TabKind::Request(copy) = &h.app.tabs[h.app.active].kind else { panic!() };
                assert!(copy.draft.url == "http://mine" && copy.saved.is_none() && copy.draft.name == "One (my copy)" && copy.draft.id != "one");
            }
        }
        assert!(h.app.files.clashes.is_empty());
    }
}

#[test]
fn a_refused_save_keeps_both_versions_whatever_is_chosen() {
    for choice in [Choice::Mine, Choice::Theirs, Choice::Both] {
        let mut h = Harness::new();
        // A rename from the tree, while another program edits the same file and another one.
        if let Some(Item::Request(r)) = h.app.collection_mut("c1").unwrap().find_mut("one") { r.url = "http://mine".into(); }
        h.outside(ONE, "http://127.0.0.1/one", "http://theirs");
        h.outside(TWO, "http://127.0.0.1/two", "http://theirs-two");
        assert!(!h.app.try_save_collection("c1"));
        assert!(h.read(ONE).contains("http://theirs"), "nothing is overwritten before a choice");
        let kept = |h: &Harness| h.app.store.versions("c1").iter().map(|v| std::fs::read_to_string(&v.path).unwrap()).collect::<String>();
        assert!(kept(&h).contains("http://mine"));
        h.app.resolve_clash(0, choice);
        let two = h.read(TWO);
        assert!(two.contains("theirs-two"), "an outside edit to another file survives: {two}");
        match choice {
            Choice::Mine => assert!(h.read(ONE).contains("http://mine") && kept(&h).contains("http://theirs")),
            Choice::Theirs => assert!(h.read(ONE).contains("http://theirs")),
            Choice::Both => {
                assert!(h.read(ONE).contains("http://theirs"));
                let copy = h.app.ws.collections.iter().find(|c| c.name == "Shop (my copy)").unwrap();
                assert!(matches!(&copy.items[0], Item::Request(r) if r.url == "http://mine"));
            }
        }
    }
}

#[test]
fn environment_and_globals_conflicts_ask_too() {
    let mut h = Harness::new();
    h.app.open_env(Some("e1"), true);
    let id = h.app.tabs[h.app.active].id;
    let edit = |h: &mut Harness, v: &str| if let Some(Tab { kind: TabKind::Env(e), .. }) = h.app.active_tab_mut() { e.draft.variables[0].value = v.into(); };
    edit(&mut h, "mine");
    h.outside("environments/local.yaml", "value: a", "value: theirs");
    assert!(!h.save(id));
    h.app.resolve_clash(0, Choice::Both);
    assert_eq!(h.app.ws.environments[0].variables[0].value, "theirs");
    assert!(matches!(h.app.active_tab(), Some(Tab { kind: TabKind::Env(e), .. }) if e.draft.variables[0].value == "mine" && e.draft.name == "Local (my copy)"));
    let copy = h.app.tabs[h.app.active].id;
    assert!(h.save(copy), "the unsaved copy can be saved");
    assert_eq!(h.app.ws.environments.len(), 2);

    h.app.ws.globals = vec![Variable { key: "g".into(), value: "one".into(), ..Default::default() }];
    assert!(h.app.try_save_misc());
    std::fs::write(h.file("globals.json"), r#"[{"key":"g","value":"from-outside"}]"#).unwrap();
    h.app.ws.globals[0].value = "mine".into();
    assert!(!h.app.try_save_misc());
    assert!(h.read("globals.json").contains("from-outside"));
    h.app.resolve_clash(0, Choice::Theirs);
    assert_eq!(h.app.ws.globals[0].value, "from-outside");
}

#[test]
fn the_watcher_reports_edits_while_the_workspace_is_open() {
    let mut h = Harness::new();
    let id = h.open_request("one");
    h.app.start_watching();
    h.frame(vec![]);
    std::thread::sleep(Duration::from_millis(300));
    h.outside(ONE, "127.0.0.1/one", "127.0.0.1/seen-by-watcher");
    h.wait(|app| app.tabs.iter().any(|t| matches!(&t.kind, TabKind::Request(r) if t.id == id && r.draft.url.ends_with("seen-by-watcher"))));
}

#[test]
fn an_unreadable_file_is_listed_and_dismissible() {
    let dir = temp();
    std::fs::create_dir_all(dir.0.join("environments")).unwrap();
    std::fs::write(dir.0.join("environments/bad.yaml"), ": : :").unwrap();
    let mut h = Harness::open(dir);
    assert_eq!(h.app.files.problems.len(), 1);
    assert!(views::outside::has_notice(&h.app));
    h.app.files.show_problems = true;
    h.frame(vec![]);
    h.app.files.dismissed = h.app.files.problems.clone();
    assert!(!views::outside::has_notice(&h.app));
}

#[test]
fn an_old_workspace_is_not_touched_until_the_user_chooses() {
    let dir = temp();
    std::fs::create_dir_all(dir.0.join("collections")).unwrap();
    let item = Item::Request(Box::new(Request { id: "one".into(), name: "One".into(), url: "http://old".into(), ..Default::default() }));
    let old = serde_json::to_string(&Collection { id: "c1".into(), name: "Old".into(), items: vec![item], ..Default::default() }).unwrap();
    std::fs::write(dir.0.join("collections/c1.json"), &old).unwrap();
    assert!(needs_conversion(&dir.0));
    let mut h = Harness::open(dir);
    assert!(h.app.files.ask_convert && h.app.files.read_only);
    h.frame(vec![]);
    let only_original = |h: &Harness| std::fs::read_dir(h.file("collections")).unwrap().count() == 1 && h.read("collections/c1.json") == old && !h.file("backup").exists();
    assert!(only_original(&h));
    // "Open without converting": every save is refused.
    h.app.files.ask_convert = false;
    let id = h.open_request("one");
    h.tab(id).draft.url = "http://edited".into();
    assert!(!h.save(id));
    assert!(!h.app.try_save_collection("c1"));
    h.app.settings.auto_save = true;
    h.app.save_ui_state();
    for _ in 0..30 { h.frame(vec![]); }
    assert!(only_original(&h) && !h.file("ui_state.json").exists() && h.tab(id).dirty());
    views::outside::convert_now(&mut h.app);
    assert!(!h.app.files.read_only && !h.file("collections/c1.json").exists() && h.file("collections/old/one.yaml").exists());
    assert!(views::outside::can_undo(&h.dir.0) && !needs_conversion(&h.dir.0));
    // Undo brings the old file back and asks again instead of converting.
    Store::undo_migration(&h.dir.0).unwrap();
    assert!(needs_conversion(&h.dir.0));
    let path = h.dir.0.clone();
    views::header::open_workspace(&mut h.app, path, None);
    assert!(h.app.files.ask_convert && h.read("collections/c1.json") == old);
}

#[test]
fn auto_save_writes_saved_requests_only_and_stops_on_a_conflict() {
    let mut h = Harness::new();
    h.app.settings.auto_save = true;
    h.app.settings.auto_save_ms = 300;
    let id = h.open_request("one");
    let draft = h.app.new_request(Request { url: "http://never-saved".into(), ..Default::default() });
    h.app.activate(h.app.tab_index(id).unwrap());
    h.tab(id).draft.url = "http://auto".into();
    h.frame(vec![]);
    assert!(h.read(ONE).contains("127.0.0.1/one"), "not before the delay");
    for _ in 0..6 { h.frame(vec![]); }
    assert!(h.read(ONE).contains("http://auto"));
    assert!(h.tab(draft).dirty() && h.app.dialog.is_none());
    h.outside(ONE, "http://auto", "http://theirs");
    h.tab(id).draft.url = "http://later".into();
    for _ in 0..20 { h.frame(vec![]); }
    assert!(h.app.tab_clash(id) && h.read(ONE).contains("http://theirs") && h.app.files.clashes.len() == 1);
}

#[test]
fn save_all_and_moving_tabs() {
    let mut h = Harness::new();
    let one = h.open_request("one");
    let two = h.open_request("two");
    let draft = h.app.new_request(Request { url: "http://draft".into(), ..Default::default() });
    h.tab(one).draft.url = "http://all-1".into();
    h.tab(two).draft.url = "http://all-2".into();
    h.app.save_all();
    assert!(h.read(ONE).contains("all-1") && h.read(TWO).contains("all-2") && h.tab(draft).dirty() && h.app.dialog.is_none());
    let order = |h: &Harness| h.app.tabs.iter().map(|t| t.id).collect::<Vec<_>>();
    h.app.move_tab(-1);
    assert_eq!((order(&h), h.app.active), (vec![one, draft, two], 1));
    h.app.move_tab(-1);
    h.app.move_tab(-1);
    assert_eq!((order(&h), h.app.active), (vec![draft, one, two], 0));
}

#[test]
fn shortcuts_can_be_changed_and_bad_ones_are_explained() {
    use egui::{Key, KeyboardShortcut as K, Modifiers as M};
    let mut map = shortcuts::Bindings::new();
    let check = |map: &shortcuts::Bindings, k: K| shortcuts::check(map, Action::NewTab, k, true).unwrap_err();
    assert!(check(&map, K::new(M::NONE, Key::J)).contains("on its own"));
    assert!(check(&map, K::new(M::SHIFT, Key::J)).contains("on its own"));
    assert!(check(&map, K::new(M::COMMAND, Key::Q)).contains("system"));
    assert!(check(&map, K::new(M::COMMAND, Key::S)).contains("“Save”"));
    assert!(check(&map, K::new(M::CTRL, Key::Tab)).contains("“Next tab”"));
    assert!(check(&map, K::new(M::COMMAND, Key::D)).contains("editor"));
    assert!(shortcuts::check(&map, Action::NewTab, K::new(M::COMMAND, Key::T), true).is_ok(), "its own keys are fine");
    assert!(shortcuts::check(&map, Action::NewTab, K::new(M::ALT, Key::F4), false).is_err());
    for (a, _, k) in shortcuts::SHORTCUTS {
        assert_eq!(shortcuts::parse(&shortcuts::encode(k)), Some(*k), "{a:?}");
        assert!(shortcuts::accelerator(k).starts_with(|c: char| c.is_ascii_lowercase()));
    }
    map.insert(shortcuts::name(Action::Save), String::new());
    assert!(shortcuts::binding(&map, Action::Save).is_none() && shortcuts::check(&map, Action::NewTab, K::new(M::COMMAND, Key::S), true).is_ok());

    let mut h = Harness::new();
    h.app.settings.keybindings.insert(shortcuts::name(Action::NewTab), "Cmd+Shift+J".into());
    let press = |key, m: M| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: m };
    let command = M { command: true, mac_cmd: cfg!(target_os = "macos"), ctrl: !cfg!(target_os = "macos"), ..M::NONE };
    h.frame(vec![press(Key::T, command)]);
    assert!(h.app.tabs.is_empty(), "the old keys are free");
    h.frame(vec![press(Key::J, command | M::SHIFT)]);
    assert_eq!(h.app.tabs.len(), 1);
    assert!(shortcuts::text(&h.ctx, Action::NewTab).contains('J'), "menus show the new keys");

    // Recording in Settings takes the next key press and does not run anything.
    h.app.dialog = Some(views::dialogs::Dialog::settings(2));
    if let Some(views::dialogs::Dialog::Settings(s)) = &mut h.app.dialog { s.recording = Some(Action::Send); }
    h.frame(vec![press(Key::U, command)]);
    assert_eq!(h.app.settings.keybindings.get("Send").map(String::as_str), Some("Cmd+U"));
    if let Some(views::dialogs::Dialog::Settings(s)) = &mut h.app.dialog { s.recording = Some(Action::Send); }
    h.frame(vec![press(Key::S, command)]);
    assert!(matches!(&h.app.dialog, Some(views::dialogs::Dialog::Settings(s)) if s.recording == Some(Action::Send) && s.key_error.is_some()));
    h.frame(vec![press(Key::Escape, M::NONE)]);
    assert!(matches!(&h.app.dialog, Some(views::dialogs::Dialog::Settings(s)) if s.recording.is_none()), "Escape ends recording, not the dialog");
}

#[test]
fn reveal_and_terminal_never_go_through_a_shell() {
    let dir = temp();
    let odd = dir.0.join("-rf \"quoted\" $(x) name");
    #[cfg(windows)]
    let odd = dir.0.join("-rf $(x) name");
    std::fs::create_dir_all(&odd).unwrap();
    let mut commands = reveal::terminal_commands(&odd).unwrap();
    commands.push(reveal::reveal_command(&odd).unwrap());
    for c in commands {
        let program = c.get_program().to_string_lossy().into_owned();
        assert!(!["sh", "bash", "zsh", "powershell"].contains(&program.as_str()));
        let args: Vec<_> = c.get_args().collect();
        let passed = args.iter().any(|a| Path::new(a) == odd || Path::new(a) == odd.parent().unwrap()) || c.get_current_dir() == Some(odd.as_path()) || cfg!(windows);
        assert!(passed, "{program} {args:?}");
        assert!(args.iter().all(|a| !a.to_string_lossy().starts_with("-rf")));
    }
    assert!(reveal::reveal_command(&dir.0.join("missing")).is_err());
    let h = Harness::new();
    assert_eq!(reveal::locate(&h.dir.0, &"c1".into(), Some(&"one".into())), Some(h.file(ONE)));
    assert_eq!(reveal::locate(&h.dir.0, &"c1".into(), None), Some(h.file("collections/shop")));
    assert_eq!(reveal::locate(&h.dir.0, &"c1".into(), Some(&"nope".into())), None);
}

/// Answers every request with `body` and counts them.
fn server(status: &'static str, body: &'static str) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let hits: std::sync::Arc<std::sync::atomic::AtomicUsize> = Default::default();
    let count = hits.clone();
    std::thread::spawn(move || for s in l.incoming() {
        let Ok(mut s) = s else { break };
        let mut buf = vec![0; 8192];
        let _ = s.read(&mut buf);
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    });
    (url, hits)
}

#[test]
fn updates_are_asked_for_once_a_day_and_shown_as_text() {
    assert!(update_due(None, 100_000) && update_due(Some("garbage"), 100_000) && update_due(Some("10"), 100_000));
    assert!(!update_due(Some("99999"), 100_000));
    let mut h = Harness::new();
    assert!(!h.app.settings.check_updates, "off by default");
    let (url, _) = server("200 OK", r#"{"tag_name":"v99.0.0","html_url":"https://github.com/NgDotNet/packet/releases/tag/v99.0.0","body":"<b>notes</b> [x](http://evil)"}"#);
    h.app.check_updates_at(url);
    h.wait(|a| !a.files.update.checking);
    assert!(matches!(&h.app.files.update.result, Some(Ok(Some(r))) if r.version == "99.0.0"));
    h.app.dialog = Some(views::dialogs::Dialog::settings(7));
    h.frame(vec![]);
    let (url, _) = server("500 Internal Server Error", "{}");
    h.app.check_updates_at(url);
    h.wait(|a| !a.files.update.checking);
    assert!(matches!(&h.app.files.update.result, Some(Err(_))));
    h.frame(vec![]);
}

#[test]
fn secret_manager_credentials_go_to_the_vault_and_can_be_tested() {
    let mut h = Harness::new();
    let (url, hits) = server("200 OK", r#"{"data":{}}"#);
    let mut form = secretmgr::Form { name: "team".into(), provider: "hashicorp".into(), ..Default::default() };
    form.config.insert("url".into(), url);
    form.credential.insert("token".into(), "s.very-secret".into());
    assert!(secretmgr::save(&mut h.app, &form).unwrap_err().contains("Unlock the vault"));
    assert!(h.app.settings.secret_managers.is_empty());
    *h.app.engine.vault.lock() = Some(Vault::unlock(&h.app.vault_path(), "test passphrase").unwrap());
    secretmgr::save(&mut h.app, &form).unwrap();
    assert!(!serde_json::to_string(&h.app.settings).unwrap().contains("very-secret"));
    let entry = |h: &Harness, n: &str| h.app.engine.vault.lock().as_ref().unwrap().secrets.iter().find(|s| s.name == n).map(|s| s.value.clone());
    assert!(entry(&h, "sm:team").unwrap().contains("very-secret"));
    let engine = h.app.engine.clone();
    h._rt.block_on(packet_engine::secretmgr::test(&engine, "team")).unwrap();
    assert!(hits.load(std::sync::atomic::Ordering::SeqCst) > 0);
    // Renaming keeps the stored credential when nothing new is typed.
    let renamed = secretmgr::Form { original: Some("team".into()), name: "ops".into(), credential: Default::default(), ..form.clone() };
    secretmgr::save(&mut h.app, &renamed).unwrap();
    assert!(entry(&h, "sm:team").is_none() && entry(&h, "sm:ops").unwrap().contains("very-secret"));
    assert!(secretmgr::save(&mut h.app, &secretmgr::Form { name: "a/b".into(), ..form }).is_err());
    secretmgr::delete(&mut h.app, "ops");
    assert!(entry(&h, "sm:ops").is_none() && h.app.settings.secret_managers.is_empty());
}

#[test]
fn backup_restores_into_a_new_folder_and_rename_keeps_the_data() {
    let mut h = Harness::new();
    let zip = h.app.store.backup_zip(false).unwrap();
    let out = temp();
    let file = out.0.join("shop-backup.zip");
    std::fs::write(&file, &zip).unwrap();
    let into = workspaces::restore_into(&file, &out.0, "restored").unwrap();
    assert!(into.join(ONE).exists());
    assert!(workspaces::restore_into(&file, &out.0, "restored").is_err(), "nothing existing is overwritten");
    assert!(workspaces::restore_into(&file, &out.0, "../escape").is_err());
    let path = h.dir.0.clone();
    let name = format!("packet-shell-renamed-{}", new_id());
    workspaces::rename(&mut h.app, &name);
    assert_eq!(h.app.ws.name, name);
    assert!(!path.exists() && h.app.store.root.join(ONE).exists());
    h.dir = Dir(h.app.store.root.clone());
    h.app.actions.push(Action::SaveAll);
    h.frame(vec![]);
}

#[test]
fn every_new_screen_draws() {
    for view in views::outside::DEMOS {
        let mut h = Harness::new();
        theme::install_fonts(&h.ctx);
        assert!(views::outside::demo(&mut h.app, view), "{view}");
        for _ in 0..3 { h.frame(vec![]); }
    }
}

#[test]
fn old_files_appearing_while_open_change_nothing_until_chosen() {
    let mut h = Harness::new();
    let id = h.open_request("one");
    let new = h.read(ONE);
    // Checking out a branch from before the conversion: YAML goes, one JSON file comes.
    let old = serde_json::to_string(&h.app.ws.collections[0]).unwrap();
    std::fs::rename(h.file("collections/shop"), h.file("parked")).unwrap();
    std::fs::write(h.file("collections/c1.json"), &old).unwrap();
    h.app.sync_outside();
    assert!(h.app.files.old_layout && h.app.collection("c1").is_some() && !h.tab(id).dirty());
    assert!(views::outside::has_notice(&h.app));
    h.tab(id).draft.url = "http://mine".into();
    assert!(!h.save(id) && !h.app.try_save_collection("c1"));
    h.app.settings.auto_save = true;
    for _ in 0..20 { h.frame(vec![]); }
    assert!(h.read("collections/c1.json") == old && !h.file("collections/shop").exists() && !h.file("backup").exists());
    // Switching back clears the notice and nothing was lost.
    std::fs::remove_file(h.file("collections/c1.json")).unwrap();
    std::fs::rename(h.file("parked"), h.file("collections/shop")).unwrap();
    h.app.settings.auto_save = false;
    h.app.sync_outside();
    assert!(!h.app.files.old_layout && h.tab(id).draft.url == "http://mine" && h.read(ONE) == new);
    // Converting from the notice works like on first open and keeps the draft.
    std::fs::write(h.file("collections/c2.json"), serde_json::to_string(&Collection { id: "c2".into(), name: "From branch".into(), ..Default::default() }).unwrap()).unwrap();
    h.app.sync_outside();
    assert!(h.app.files.old_layout);
    views::outside::convert_now(&mut h.app);
    assert!(!h.app.files.old_layout && h.app.collection("c2").is_some() && !h.file("collections/c2.json").exists());
    assert!(h.app.tabs.iter().any(|t| matches!(&t.kind, TabKind::Request(r) if r.draft.url == "http://mine")));
}

#[test]
fn nothing_is_written_over_a_file_with_conflict_markers() {
    let mut h = Harness::new();
    let id = h.open_request("one");
    h.tab(id).draft.url = "http://mine".into();
    let conflicted = h.read(ONE).replace("url: http://127.0.0.1/one", "<<<<<<< HEAD\nurl: http://ours\n=======\nurl: http://theirs\n>>>>>>> other");
    std::fs::write(h.file(ONE), &conflicted).unwrap();
    // Auto save and Save all leave it alone.
    h.app.settings.auto_save = true;
    h.app.settings.auto_save_ms = 100;
    h.app.sync_outside();
    assert!(h.app.files.blocked.collection("c1"));
    for _ in 0..10 { h.frame(vec![]); }
    h.app.save_all();
    assert_eq!(h.read(ONE), conflicted);
    assert!(h.tab(id).dirty() && h.tab(id).draft.url == "http://mine" && h.app.collection("c1").unwrap().find("one").is_some());
    // A manual save is refused by the store and "Keep mine" does not force it.
    assert!(!h.save(id));
    assert!(matches!(h.app.files.clashes.first(), Some(Clash::Collection { .. })));
    assert!(h.app.clash_blocked(&h.app.files.clashes[0]));
    h.frame(vec![]);
    for choice in [Choice::Mine, Choice::Theirs, Choice::Both] { h.app.resolve_clash(0, choice); }
    assert_eq!((h.read(ONE), h.app.files.clashes.len()), (conflicted, 1));
    // Once resolved the choice works.
    std::fs::write(h.file(ONE), h.read(ONE).split("<<<<<<<").next().unwrap().to_owned() + "url: http://resolved\n").unwrap();
    h.app.sync_outside();
    h.app.resolve_clash(0, Choice::Mine);
    assert!(h.app.files.clashes.is_empty());

    std::fs::write(h.file("globals.json"), "<<<<<<< HEAD\n[]\n=======\n[]\n>>>>>>> other\n").unwrap();
    h.app.sync_outside();
    h.app.ws.globals = vec![Variable { key: "g".into(), value: "mine".into(), ..Default::default() }];
    assert!(!h.app.try_save_misc());
    h.app.resolve_clash(0, Choice::Mine);
    assert!(h.read("globals.json").starts_with("<<<<<<<"), "neither overwritten nor moved aside");
}

#[test]
fn a_git_conflict_without_markers_blocks_overwriting_too() {
    let mut h = Harness::new();
    let git = |h: &Harness, args: &[&str]| std::process::Command::new("git").current_dir(&h.dir.0)
        .args(["-c", "user.name=t", "-c", "user.email=t@localhost", "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null"]).args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null").output().unwrap().status.success();
    assert!(git(&h, &["init", "-q", "-b", "main"]) && git(&h, &["add", "-A"]) && git(&h, &["commit", "-qm", "1"]));
    assert!(git(&h, &["checkout", "-qb", "other"]));
    std::fs::remove_file(h.file(ONE)).unwrap();
    assert!(git(&h, &["commit", "-qam", "delete"]) && git(&h, &["checkout", "-q", "main"]));
    h.outside(ONE, "http://127.0.0.1/one", "http://kept");
    assert!(git(&h, &["commit", "-qam", "edit"]));
    assert!(!git(&h, &["merge", "other"]), "modify/delete conflict, no markers");
    h.app.sync_outside();
    assert!(h.app.files.blocked.collection("c1"));
}

#[test]
fn an_unreadable_workspace_file_is_shown_and_not_replaced() {
    let dir = temp();
    Store::open(&dir.0).unwrap();
    std::fs::write(dir.0.join("workspace.json"), "{ not json").unwrap();
    // Opening either reports it or fails; it must never replace the file.
    let mut h = Harness::open(dir);
    h.frame(vec![]);
    h.app.files.dismissed = h.app.files.problems.clone();
    h.app.ws.globals = vec![Variable { key: "token".into(), value: "hush".into(), secret: true, ..Default::default() }];
    assert!(!h.app.try_save_misc(), "saving a secret value is refused");
    assert!(views::outside::has_notice(&h.app), "{:?}", h.app.files.problems);
    assert_eq!(h.read("workspace.json"), "{ not json");
    assert!(h.app.files.problems.iter().any(|p| p.path == Path::new("workspace.json")));
    assert!(!h.file("globals.json").exists() || !h.read("globals.json").contains("hush"));
}
