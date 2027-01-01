//! The Git page against real repositories in temp folders.
use super::*;
use crate::{demo, theme, views};
use packet_core::{store::Store, *};
use std::time::{Duration, Instant};

pub(crate) struct Harness { pub app: AppState, pub ctx: egui::Context, _rt: tokio::runtime::Runtime, pub dir: PathBuf, root: PathBuf }
impl Drop for Harness { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.root); } }

pub(crate) fn sh(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A repository-local identity keeps tests independent of the machine's git configuration.
pub(crate) fn identity(dir: &Path) {
    for a in [["user.name", "t"], ["user.email", "t@example.com"], ["commit.gpgsign", "false"], ["core.autocrlf", "false"]] { sh(dir, &["config", a[0], a[1]]); }
}

fn request(id: &str, name: &str, url: &str) -> Item { Item::Request(Box::new(Request { id: id.into(), name: name.into(), url: url.into(), ..Default::default() })) }

impl Harness {
    /// A stored workspace with one collection holding two requests; no repository yet.
    pub(crate) fn new() -> Self {
        let root = std::env::temp_dir().join(format!("packet-gitui-{}", new_id()));
        let dir = root.join("ws");
        std::fs::create_dir_all(&dir).unwrap();
        let (store, _) = Store::open(&dir).unwrap();
        let c = Collection { id: "c1".into(), name: "Orders API".into(), items: vec![Item::Folder(Folder { id: "f1".into(), name: "Orders".into(), items: vec![request("r1", "List orders", "https://x.test/orders")], ..Default::default() }), request("r2", "Health", "https://x.test/health")], ..Default::default() };
        store.save_collection(&c).unwrap();
        let (store, ws) = Store::open(&dir).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let app = AppState::new(store, ws, AppSettings::default(), rt.handle().clone(), ctx.clone(), false);
        Self { app, ctx, _rt: rt, dir, root }
    }
    /// With a repository and a first commit.
    fn repo() -> Self {
        let mut h = Self::new();
        sh(&h.dir, &["init", "-b", "main"]);
        identity(&h.dir);
        ensure_gitignore(&h.dir).unwrap();
        sh(&h.dir, &["add", "-A"]);
        sh(&h.dir, &["commit", "-m", "first"]);
        h.app.section = crate::state::Section::Git;
        h.refreshed();
        h
    }
    pub(crate) fn frame(&mut self) {
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(Default::default(), egui::vec2(1100.0, 700.0))), focused: true, ..Default::default() };
        self.app.drain();
        self.app.apply_theme(&self.ctx);
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(input, |ui| views::root(ui, app));
        out.textures_delta.clear();
    }
    pub(crate) fn wait(&mut self, what: &str, done: impl Fn(&AppState) -> bool) {
        let start = Instant::now();
        while !done(&self.app) {
            assert!(start.elapsed() < Duration::from_secs(20), "timed out: {what}; git error {:?}, import errors {:?}", self.app.git.error, self.app.git.transfer.errors);
            std::thread::sleep(Duration::from_millis(5));
            self.frame();
        }
    }
    fn refreshed(&mut self) {
        self.app.git.snap = None;
        refresh(&mut self.app);
        self.wait("refresh", |a| a.git.snap.is_some() && a.git.busy.is_none());
    }
    /// Waits for the running operation and the snapshot that follows it.
    fn settle(&mut self) {
        self.wait("operation", |a| a.git.busy.is_none());
        self.refreshed();
    }
    fn snap(&self) -> Arc<Snapshot> { self.app.git.snap.clone().unwrap() }
    fn set_url(&mut self, id: &str, url: &str) {
        let c = self.app.collection_mut("c1").unwrap();
        let Some(Item::Request(r)) = c.find_mut(id) else { panic!("no request") };
        r.url = url.into();
        let c = c.clone();
        self.app.store.save_collection(&c).unwrap();
    }
    fn url(&self, id: &str) -> String { match self.app.collection("c1").and_then(|c| c.find(id)) { Some(Item::Request(r)) => r.url.clone(), _ => String::new() } }
}

const LIST: &str = "collections/orders-api/orders/list-orders.yaml";

#[test]
fn changes_show_names_from_the_files_and_history_follows_a_request() {
    let mut h = Harness::repo();
    h.set_url("r1", "https://x.test/v2/orders");
    std::fs::write(h.dir.join(".env"), "TOKEN=abcdef123456\n").unwrap();
    h.refreshed();
    let s = h.snap();
    assert_eq!(s.status.changes, [(" M".to_string(), LIST.to_string())], ".env must be ignored");
    assert_eq!(s.labels[LIST], "List orders  (Orders API / Orders)");
    assert_eq!(names::request_file(&h.dir, "c1", "r1").as_deref(), Some(LIST));
    stage_all(&mut h.app);
    h.settle();
    unstage_all(&mut h.app);
    h.settle();
    assert_eq!(h.snap().status.changes[0].0, " M");
    stage_all(&mut h.app);
    h.settle();
    h.app.git.message = "Move to v2".into();
    commit(&mut h.app);
    h.wait("commit", |a| a.git.busy.is_none() && a.git.message.is_empty());
    assert_eq!(h.app.git.error, None);

    open_request_history(&mut h.app, "c1", "r1");
    h.wait("history", |a| a.git.history.versions.len() == 2 && !a.git.history.diff.is_empty());
    assert!(h.app.git.history.diff.contains("+url: https://x.test/v2/orders"), "{}", h.app.git.history.diff);
    let v = h.app.git.history.view.clone().unwrap();
    assert_eq!((v.title.as_str(), v.files[0].1.as_str()), ("Move to v2", "List orders  (Orders API / Orders)"));
    let first = h.app.git.history.versions[1].commit.hash.clone();
    let last = h.app.git.history.versions[0].commit.hash.clone();
    history::compare(&mut h.app, first, last);
    h.wait("compare", |a| a.git.history.view.as_ref().is_some_and(|v| v.title.starts_with("Changes from")));
    assert_eq!(h.app.git.history.view.as_ref().unwrap().files.len(), 1);
    for tab in [Tab::History, Tab::Branches, Tab::Stash] { h.app.git.tab = tab; h.frame(); h.frame(); }
}

#[test]
fn stash_remotes_and_branches() {
    let mut h = Harness::repo();
    h.set_url("r1", "https://x.test/wip");
    h.app.sync_outside();
    h.app.git.stash.message = "wip".into();
    stash::push(&mut h.app);
    h.settle();
    assert_eq!(h.snap().stashes.len(), 1);
    assert_eq!(h.url("r1"), "https://x.test/orders", "the stash must be reloaded from disk");
    let s = h.snap().stashes[0].clone();
    stash::view(&mut h.app, &s);
    h.wait("show", |a| !a.git.stash.files.is_empty());
    assert_eq!(h.app.git.stash.files[0].0, "List orders  (Orders API / Orders)");
    stash::apply(&mut h.app, 0);
    h.settle();
    assert_eq!(h.url("r1"), "https://x.test/wip");
    stash::drop_stash(&mut h.app, s);
    assert!(h.app.confirm.is_some(), "dropping asks first");
    let c = h.app.confirm.take().unwrap();
    (c.on_ok)(&mut h.app);
    h.settle();
    assert!(h.snap().stashes.is_empty());

    let bare = h.root.join("remote.git");
    std::fs::create_dir_all(&bare).unwrap();
    sh(&bare, &["init", "--bare", "-b", "main"]);
    h.app.git.remote_form.url = bare.display().to_string();
    branches::add_remote(&mut h.app);
    h.settle();
    assert_eq!(h.snap().remotes[0].name, "origin");
    sh(&h.dir, &["stash"]);
    sh(&h.dir, &["push", "-u", "origin", "main"]);
    sh(&h.dir, &["push", "origin", "main:feature/x"]);
    fetch(&mut h.app);
    h.settle();
    assert!(h.snap().remote_branches.contains(&"origin/feature/x".to_string()));
    branches::checkout_remote(&mut h.app, "origin/feature/x".into());
    h.settle();
    assert_eq!(h.snap().status.branch, "feature/x");
    branches::set_url(&mut h.app, "origin".into(), "ext::sh -c x".into());
    h.wait("bad url", |a| a.git.busy.is_none() && a.git.error.is_some());
}

/// Another clone changes the same request (and the collection file) and pushes; returns with the
/// local side committed too.
fn diverged() -> Harness {
    let mut h = Harness::repo();
    let bare = h.root.join("remote.git");
    sh(&h.root, &["clone", "--bare", "ws", "remote.git"]);
    sh(&h.dir, &["remote", "add", "origin", &bare.display().to_string()]);
    sh(&h.dir, &["fetch", "origin"]);
    sh(&h.dir, &["branch", "-u", "origin/main"]);
    let other = h.root.join("other");
    sh(&h.root, &["clone", "remote.git", "other"]);
    identity(&other);
    let file = other.join(LIST);
    let text = std::fs::read_to_string(&file).unwrap().replace("https://x.test/orders", "https://x.test/theirs");
    std::fs::write(&file, text).unwrap();
    sh(&other, &["commit", "-am", "theirs"]);
    sh(&other, &["push"]);
    h.set_url("r1", "https://x.test/mine");
    h.app.sync_outside();
    sh(&h.dir, &["commit", "-am", "mine"]);
    h.refreshed();
    h
}

#[test]
fn a_conflict_is_resolved_only_with_a_result_that_still_loads() {
    let mut h = diverged();
    pull(&mut h.app, false);
    h.wait("diverged", |a| a.git.busy.is_none() && a.confirm.is_some());
    let c = h.app.confirm.take().unwrap();
    (c.on_ok)(&mut h.app);
    h.settle();
    assert_eq!(h.snap().conflicts, [LIST]);
    assert_eq!(h.snap().labels[LIST], "List orders  (Orders API / Orders)");
    assert!(h.app.collection("c1").is_some(), "the collection must not vanish");
    // Saving while the merge is open leaves the conflicted file alone.
    let marked = std::fs::read_to_string(h.dir.join(LIST)).unwrap();
    assert!(names::has_markers(&marked));
    let c = h.app.collection("c1").cloned().unwrap();
    let _ = h.app.store.save_collection(&c);
    assert_eq!(std::fs::read_to_string(h.dir.join(LIST)).unwrap(), marked);
    // A restart during the merge explains why the request is missing.
    let (_, _) = Store::open(&h.dir).unwrap();
    let paths: Vec<_> = h.app.store.problems().into_iter().map(|p| p.path).collect();
    assert_eq!(paths, [PathBuf::from(LIST)]);
    h.app.section = crate::state::Section::Collections;
    h.frame();
    h.app.section = crate::state::Section::Git;

    h.app.git.tab = Tab::Conflicts;
    h.wait("sides", |a| a.git.conflict.texts.is_some());
    let t = h.app.git.conflict.texts.clone().unwrap();
    assert!(t.ours.as_ref().unwrap().contains("/mine") && t.theirs.as_ref().unwrap().contains("/theirs") && t.base.is_some());
    conflicts::edit(&mut h.app);
    let markers = h.app.git.conflict.result.clone().unwrap();
    conflicts::resolve(&mut h.app, git::Resolution::Content(markers.into_bytes()));
    assert!(h.app.git.conflict.problem.as_ref().unwrap().contains("markers"));
    conflicts::resolve(&mut h.app, git::Resolution::Content(b"id: r1\nname: [broken".to_vec()));
    assert!(h.app.git.conflict.problem.as_ref().unwrap().contains("YAML"));
    assert_eq!(h.snap().conflicts.len(), 1);
    let merged = t.theirs.clone().unwrap().replace("/theirs", "/both");
    conflicts::resolve(&mut h.app, git::Resolution::Content(merged.into_bytes()));
    h.settle();
    assert!(h.snap().conflicts.is_empty());
    assert_eq!(h.url("r1"), "https://x.test/both");
    h.app.git.conflict.message = "Merged".into();
    conflicts::finish(&mut h.app);
    h.wait("finish", |a| a.git.busy.is_none() && a.git.snap.as_ref().is_some_and(|s| s.merge.is_none()));
    assert_eq!(sh(&h.dir, &["log", "-1", "--format=%s"]).trim(), "Merged");
}

#[test]
fn abort_returns_to_my_version_after_asking() {
    let mut h = diverged();
    pull(&mut h.app, true);
    h.settle();
    assert!(h.snap().merge.is_some());
    conflicts::abort(&mut h.app);
    let c = h.app.confirm.take().unwrap();
    (c.on_ok)(&mut h.app);
    h.settle();
    assert!(h.snap().merge.is_none() && h.snap().conflicts.is_empty());
    assert_eq!(h.url("r1"), "https://x.test/mine");
}

#[test]
fn old_layout_files_are_never_converted_by_a_reload() {
    let mut h = Harness::repo();
    let old = h.dir.join("collections/c9.json");
    std::fs::write(&old, serde_json::to_vec(&Collection { id: "c9".into(), name: "Old".into(), ..Default::default() }).unwrap()).unwrap();
    reload_workspace(&mut h.app);
    assert!(old.is_file() && h.app.git.error.as_ref().unwrap().contains("old one-file"));
    assert!(h.app.collection("c1").is_some());
}

#[test]
fn the_guard_reads_yaml_and_private_paths() {
    let known = vec!["p\"ss: word-1".to_string()];
    assert!(guard::findings(".env", "A=1", &[]).unwrap().contains("environment file"));
    assert!(guard::findings("backup/1/collections/a.json", "{}", &[]).is_some());
    assert!(guard::findings("collections/a/r.yaml", "id: r\nheaders:\n- key: x\n  value: \"p\\\"ss: word-1\"\n", &known).unwrap().contains("secret variable"), "a quoted value");
    assert!(guard::findings("environments/e.yaml", "id: e\nvariables:\n- key: t\n  value: hunter22\n  secret: true\n", &[]).unwrap().contains("written in the file"));
    assert_eq!(guard::findings("environments/e.yaml", "id: e\nvariables:\n- key: t\n  value: ''\n  secret: true\n", &known), None);
    let mut h = Harness::new();
    let v = Variable { key: "k".into(), value: "in-a-collection-env".into(), secret: true, ..Default::default() };
    h.app.collection_mut("c1").unwrap().environments.push(Environment { id: "e".into(), name: "E".into(), variables: vec![v], ..Default::default() });
    assert!(known_secrets(&h.app).contains(&"in-a-collection-env".to_string()));
    assert!(names::missing_rules("/backup/\n.env\n").iter().all(|r| *r != "backup/" && *r != ".env"));
}

#[test]
fn demo_screens_draw() {
    let mut h = Harness::new();
    for view in ["git-trust", "git-history", "git-branches", "git-stash", "git-conflicts", "import-preview", "import-git", "import-choose", "export-bruno", "export-folder"] {
        h.app.ws = demo::workspace();
        demo::setup(&mut h.app, view);
        h.frame();
        h.frame();
    }
}

#[cfg(unix)]
#[test]
fn a_repository_with_hooks_is_not_touched_until_trusted() {
    use std::os::unix::fs::PermissionsExt;
    // Consent is written to the app folder, which test runs point at a temp folder.
    let mut h = Harness::repo();
    let hook = h.dir.join(".git/hooks/post-index-change");
    let mark = h.root.join("ran");
    std::fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n", mark.display())).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    h.set_url("r1", "https://x.test/changed");
    h.refreshed();
    let shown = h.snap().untrusted.clone();
    assert!(shown.len() == 1 && !h.snap().repo, "{shown:?}");
    h.frame();
    h.app.git.declined = true;
    h.frame();
    assert!(!mark.exists());
    trust(&mut h.app, shown);
    h.settle();
    assert!(h.snap().repo && h.snap().untrusted.is_empty());
}
