use packet_engine::git::{self, MergeState, Outcome, Resolution};
use std::{path::{Path, PathBuf}, sync::Once};
use tokio_util::sync::CancellationToken;

struct Tmp(PathBuf);
impl Tmp {
    fn new() -> Self {
        isolate();
        let p = std::env::temp_dir().join(format!("packet-git-{}", packet_core::new_id()));
        std::fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }
}
impl Drop for Tmp { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }

/// Keeps the user's git configuration out of the tests.
fn isolate() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let none = if cfg!(windows) { "NUL" } else { "/dev/null" };
        // Safety: set once, before any test of this binary starts a process.
        unsafe {
            std::env::set_var("GIT_CONFIG_GLOBAL", none);
            std::env::set_var("GIT_CONFIG_SYSTEM", none);
            for (k, v) in [("GIT_AUTHOR_NAME", "T"), ("GIT_AUTHOR_EMAIL", "t@example.invalid"), ("GIT_COMMITTER_NAME", "T"), ("GIT_COMMITTER_EMAIL", "t@example.invalid")] {
                std::env::set_var(k, v);
            }
        }
    });
}

fn write(d: &Path, name: &str, text: &str) { std::fs::write(d.join(name), text).unwrap(); }
fn read(d: &Path, name: &str) -> String { std::fs::read_to_string(d.join(name)).unwrap() }
async fn commit(d: &Path, message: &str) {
    git::run(d, &["add", "-A"]).await.unwrap();
    git::run(d, &["commit", "-m", message]).await.unwrap();
}
/// Plain git, for setting scenes up; `succeeds` says which outcome is expected.
fn raw(d: &Path, args: &[&str], succeeds: bool) {
    let out = std::process::Command::new("git").arg("-C").arg(d).args(args).env("GIT_EDITOR", "true").output().unwrap();
    assert_eq!(out.status.success(), succeeds, "git {args:?}: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}
async fn repo() -> Tmp {
    let t = Tmp::new();
    git::run(&t.0, &["init", "-b", "main"]).await.unwrap();
    write(&t.0, "a.txt", "one\ntwo\nthree\n");
    commit(&t.0, "first").await;
    t
}
async fn cloned(from: &Path) -> Tmp {
    let t = Tmp::new();
    git::clone(from.to_str().unwrap(), None, &t.0, CancellationToken::new(), |_| {}).await.unwrap();
    t
}

#[tokio::test]
async fn clone_fetch_pull_and_branches() {
    let origin = repo().await;
    git::run(&origin.0, &["branch", "side"]).await.unwrap();
    let t = Tmp::new();
    let into = t.0.join("copy");
    let mut lines = vec![];
    git::clone(origin.0.to_str().unwrap(), Some("main"), &into, CancellationToken::new(), |l| lines.push(l.to_owned())).await.unwrap();
    assert!(!lines.is_empty() && into.join("a.txt").exists());
    assert_eq!(git::pull(&into, false).await.unwrap(), Outcome::UpToDate);
    assert_eq!(git::remotes(&into).await.unwrap()[0].name, "origin");
    assert_eq!(git::remote_branches(&into).await.unwrap(), ["origin/main", "origin/side"]);

    write(&origin.0, "b.txt", "new\n");
    commit(&origin.0, "second").await;
    git::fetch(&into, Some("origin")).await.unwrap();
    let main = git::ahead_behind(&into).await.unwrap().into_iter().find(|b| b.name == "main").unwrap();
    assert_eq!((main.behind, main.ahead, main.current, main.upstream.as_deref()), (1, 0, true, Some("origin/main")));
    assert_eq!(git::pull(&into, false).await.unwrap(), Outcome::Done);
    assert_eq!(read(&into, "b.txt"), "new\n");

    git::checkout_remote(&into, "origin/side").await.unwrap();
    assert_eq!(git::status(&into).await.unwrap().unwrap().branch, "side");
    assert!(git::checkout_remote(&into, "origin/side").await.is_err());

    git::remote_add(&into, "other", "https://user:hunter2@example.invalid/r.git").await.unwrap();
    git::remote_set_url(&into, "other", origin.0.to_str().unwrap()).await.unwrap();
    git::fetch(&into, None).await.unwrap();
    git::remote_remove(&into, "other").await.unwrap();
    assert_eq!(git::remotes(&into).await.unwrap().len(), 1);
}

#[tokio::test]
async fn hostile_input_is_refused_and_errors_are_masked() {
    let r = repo().await;
    let t = Tmp::new();
    let pwn = t.0.join("pwned");
    let ext = format!("ext::sh -c \"touch {}\"", pwn.display());
    for address in [ext.as_str(), "--upload-pack=touch x", "-c"] {
        assert!(git::clone(address, None, &t.0.join("x"), CancellationToken::new(), |_| {}).await.is_err());
        assert!(git::remote_add(&r.0, "evil", address).await.is_err());
    }
    assert!(git::clone(r.0.to_str().unwrap(), Some("--upload-pack=x"), &t.0.join("y"), CancellationToken::new(), |_| {}).await.is_err());
    assert!(git::remote_add(&r.0, "--mirror=fetch", "/tmp/x").await.is_err());
    assert!(git::file_at(&r.0, "--output=x", "a.txt").await.is_err() && git::file_at(&r.0, "HEAD", "../a.txt").await.is_err());
    // Nothing listens on port 1: a real failure from git with a password in the address.
    let e = git::clone("http://me:hunter2@127.0.0.1:1/r.git", None, &t.0.join("z"), CancellationToken::new(), |l| assert!(!l.contains("hunter2"))).await.unwrap_err();
    assert!(!e.to_string().contains("hunter2") && !t.0.join("z").exists() && !pwn.exists(), "{e}");
    // A non-empty target is left alone.
    write(&t.0, "keep", "x");
    assert!(git::clone(r.0.to_str().unwrap(), None, &t.0, CancellationToken::new(), |_| {}).await.is_err() && t.0.join("keep").exists());
}

#[tokio::test]
async fn clone_can_be_cancelled() {
    let t = Tmp::new();
    // Accepts connections and never answers.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/r.git", listener.local_addr().unwrap());
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    tokio::spawn(async move { tokio::time::sleep(std::time::Duration::from_millis(300)).await; stop.cancel(); });
    let into = t.0.join("c");
    let e = tokio::time::timeout(std::time::Duration::from_secs(10), git::clone(&address, None, &into, cancel, |_| {})).await.unwrap().unwrap_err();
    assert!(e.to_string().contains("cancelled") && !into.exists(), "{e}");
}

#[tokio::test]
async fn stash_commits_history_and_unstage() {
    let r = repo().await;
    let d = &r.0;
    assert!(!git::stash_push(d, "none", false).await.unwrap());
    write(d, "a.txt", "one\nTWO\nthree\n");
    write(d, "new.txt", "fresh\n");
    assert!(git::stash_push(d, "work", true).await.unwrap());
    assert!(!d.join("new.txt").exists());
    let list = git::stash_list(d).await.unwrap();
    assert!(list.len() == 1 && list[0].index == 0 && list[0].message.contains("work"), "{list:?}");
    let shown = git::stash_show(d, 0).await.unwrap();
    assert_eq!(shown.iter().map(|(c, _)| (c.status, c.path.as_str())).collect::<Vec<_>>(), [('M', "a.txt"), ('A', "new.txt")]);
    assert!(shown[0].1.contains("+TWO") && shown[1].1.contains("+fresh"));
    assert_eq!(git::stash_apply(d, 0).await.unwrap(), Outcome::Done);
    assert_eq!(git::stash_list(d).await.unwrap().len(), 1, "apply keeps the stash");
    git::stash_drop(d, 0).await.unwrap();
    assert!(git::stash_list(d).await.unwrap().is_empty() && git::stash_drop(d, 0).await.is_err());

    git::run(d, &["add", "-A"]).await.unwrap();
    git::unstage_all(d).await.unwrap();
    let status = git::status(d).await.unwrap().unwrap();
    assert!(status.changes.iter().all(|(c, _)| c == " M" || c == "??"), "{status:?}");
    commit(d, "second").await;
    std::fs::rename(d.join("a.txt"), d.join("renamed [1].txt")).unwrap();
    commit(d, "rename").await;

    let (detail, base) = git::show_commit(d, "HEAD").await.unwrap();
    assert_eq!((detail.commit.subject.as_str(), detail.parents.len()), ("rename", 1));
    assert_eq!((detail.files[0].status, detail.files[0].old_path.as_deref()), ('R', Some("a.txt")));
    assert!(git::file_diff(d, &base, &detail.commit.hash, &detail.files[0]).await.unwrap().contains("rename to"));
    let (first, base) = git::show_commit(d, "HEAD~2").await.unwrap();
    assert!(first.parents.is_empty() && first.files[0].status == 'A');
    assert!(git::file_diff(d, &base, "HEAD~2", &first.files[0]).await.unwrap().contains("+one"));
    assert_eq!(git::compare(d, "HEAD~2", "HEAD").await.unwrap().len(), 2);

    let versions = git::history(d, "renamed [1].txt", 10).await.unwrap();
    assert_eq!(versions.iter().map(|v| (v.commit.subject.as_str(), v.change.path.as_str())).collect::<Vec<_>>(), [("rename", "renamed [1].txt"), ("second", "a.txt"), ("first", "a.txt")]);
    assert_eq!(git::file_at(d, &versions[2].commit.hash, &versions[2].change.path).await.unwrap(), b"one\ntwo\nthree\n");
    assert!(git::file_at(d, "HEAD", "a.txt").await.is_err());
}

/// A clone and its origin that changed the same line.
async fn diverged() -> (Tmp, Tmp) {
    let origin = repo().await;
    let copy = cloned(&origin.0).await;
    write(&origin.0, "a.txt", "one\nTHEIRS\nthree\n");
    commit(&origin.0, "theirs").await;
    write(&copy.0, "a.txt", "one\nOURS\nthree\n");
    commit(&copy.0, "ours").await;
    (origin, copy)
}

#[tokio::test]
async fn merge_conflicts_resolve_continue_and_abort() {
    let (_origin, copy) = diverged().await;
    let d = &copy.0;
    assert!(git::pull(d, false).await.is_err(), "fast-forward only");
    assert_eq!(git::merge_state(d).await.unwrap(), None);
    assert_eq!(git::pull(d, true).await.unwrap(), Outcome::Conflicts(vec!["a.txt".into()]));
    assert_eq!(git::merge_state(d).await.unwrap(), Some(MergeState::Merge));
    assert!(git::unstage_all(d).await.is_err() && git::pull(d, true).await.is_err());
    git::abort(d).await.unwrap();
    assert_eq!(read(d, "a.txt"), "one\nOURS\nthree\n");
    assert!(git::abort(d).await.is_err() && git::continue_merge(d, "").await.is_err());

    git::pull(d, true).await.unwrap();
    let sides = git::conflict_sides(d, "a.txt").await.unwrap();
    assert_eq!(sides.base.as_deref(), Some(&b"one\ntwo\nthree\n"[..]));
    assert_eq!((sides.ours.unwrap(), sides.theirs.unwrap()), (b"one\nOURS\nthree\n".to_vec(), b"one\nTHEIRS\nthree\n".to_vec()));
    assert_eq!(git::continue_merge(d, "early").await.unwrap(), Outcome::Conflicts(vec!["a.txt".into()]));
    assert!(git::resolve(d, "nope.txt", Resolution::Ours).await.is_err());
    git::resolve(d, "a.txt", Resolution::Theirs).await.unwrap();
    assert_eq!(read(d, "a.txt"), "one\nTHEIRS\nthree\n");
    assert_eq!(git::continue_merge(d, "-merged both").await.unwrap(), Outcome::Done);
    assert_eq!(git::merge_state(d).await.unwrap(), None);
    assert_eq!(git::log(d, 1).await.unwrap()[0].subject, "-merged both");
}

#[tokio::test]
async fn delete_conflicts_rebase_and_stash_conflicts() {
    let (origin, copy) = diverged().await;
    let d = &copy.0;
    git::fetch(d, None).await.unwrap();
    // The rebase is meant to stop on the conflict, so git must fail, and say so.
    raw(d, &["rebase", "origin/main"], false);
    assert_eq!(git::merge_state(d).await.unwrap(), Some(MergeState::Rebase));
    git::resolve(d, "a.txt", Resolution::Content(b"one\nBOTH\nthree\n".to_vec())).await.unwrap();
    assert_eq!(git::continue_merge(d, "").await.unwrap(), Outcome::Done);
    assert_eq!((git::merge_state(d).await.unwrap(), read(d, "a.txt").as_str()), (None, "one\nBOTH\nthree\n"));

    write(d, "a.txt", "stashed\n");
    git::stash_push(d, "s", false).await.unwrap();
    write(d, "a.txt", "committed\n");
    commit(d, "third").await;
    assert_eq!(git::stash_apply(d, 0).await.unwrap(), Outcome::Conflicts(vec!["a.txt".into()]));
    git::resolve(d, "a.txt", Resolution::Ours).await.unwrap();

    // Deleted on one side: choosing that side deletes the file.
    std::fs::remove_file(origin.0.join("a.txt")).unwrap();
    commit(&origin.0, "delete").await;
    assert!(matches!(git::pull(d, true).await.unwrap(), Outcome::Conflicts(_)));
    assert!(git::conflict_sides(d, "a.txt").await.unwrap().theirs.is_none());
    git::resolve(d, "a.txt", Resolution::Theirs).await.unwrap();
    assert!(!d.join("a.txt").exists());
    assert_eq!(git::continue_merge(d, "").await.unwrap(), Outcome::Done);
}

#[cfg(unix)]
#[tokio::test]
async fn a_hostile_repository_runs_nothing_before_it_is_trusted() {
    use std::os::unix::fs::PermissionsExt;
    let t = repo().await;
    let d = &t.0;
    assert!(git::local_commands(d).await.is_empty(), "an ordinary repository asks nothing");

    let marks = Tmp::new();
    let mark = |n: &str| marks.0.join(n);
    let script = |n: &str| format!("#!/bin/sh\ntouch '{}'\ncat\n", mark(n).display());
    for hook in ["pre-commit", "post-index-change"] {
        let path = d.join(".git/hooks").join(hook);
        std::fs::write(&path, script(hook)).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    raw(d, &["config", "filter.evil.clean", &format!("touch '{}'; cat", mark("filter").display())], true);
    raw(d, &["config", "core.fsmonitor", &format!("touch '{}'", mark("fsmonitor").display())], true);
    write(d, ".gitattributes", "* filter=evil\n");
    write(d, "a.txt", "changed\n");

    let commands = git::local_commands(d).await;
    assert!(commands.iter().any(|c| c.contains("filter “evil”")) && commands.iter().any(|c| c.contains("pre-commit")), "{commands:?}");
    for r in [git::status(d).await.err(), git::log(d, 5).await.err(), git::run(d, &["add", "-A"]).await.err(), git::run(d, &["commit", "-m", "x"]).await.err(), git::conflicts(d).await.err(), git::stash_push(d, "", true).await.err()] {
        assert!(r.is_some_and(|e| e.is::<git::Untrusted>()));
    }
    assert_eq!(std::fs::read_dir(&marks.0).unwrap().count(), 0, "something ran before trust");

    assert!(git::trust(d, &[]).await.is_err(), "consent for something else");
    git::trust(d, &commands).await.unwrap();
    git::run(d, &["add", "-A"]).await.unwrap();
    assert!(mark("filter").exists() && !mark("fsmonitor").exists());
    // A changed hook asks again.
    std::fs::write(d.join(".git/hooks/pre-commit"), script("other")).unwrap();
    assert!(git::status(d).await.is_err_and(|e| e.is::<git::Untrusted>()));
}

#[tokio::test]
async fn config_based_hooks_are_gated() {
    let t = repo().await;
    let d = &t.0;
    let marker = d.join("PWNED");
    // Git 2.54 "config-based hooks", as a folder received from someone else could carry them.
    raw(d, &["config", "hook.x.command", &format!("echo ran > '{}'", marker.display())], true);
    raw(d, &["config", "--add", "hook.x.event", "post-index-change"], true);
    assert!(git::local_commands(d).await.iter().any(|c| c.contains("Hook “x”")));
    write(d, "a", "a");
    assert!(git::run(d, &["add", "--", "a"]).await.is_err_and(|e| e.is::<git::Untrusted>()));
    assert!(!marker.exists(), "the folder's command ran although the user never trusted it");
}

#[tokio::test]
async fn ordinary_clones_ask_nothing_and_everything_else_is_named() {
    let origin = repo().await;
    let t = cloned(&origin.0).await;
    let d = &t.0;
    let set = |k: &str, v: &str| raw(d, &["config", k, v], true);
    // What git, GitHub's and GitLab's tools, editors, sparse and partial clones leave behind.
    set("remote.origin.url", "git@github.com:team/api.git");
    set("remote.upstream.url", "https://gitlab.example.com/team/api.git");
    set("remote.upstream.fetch", "+refs/heads/*:refs/remotes/upstream/*");
    set("remote.origin.gh-resolved", "base");
    for (k, v) in [("branch.main.vscode-merge-base", "origin/main"), ("user.name", "a"), ("user.email", "a@b"), ("pull.rebase", "false"), ("push.autosetupremote", "true"), ("init.defaultbranch", "main"), ("core.autocrlf", "input"),
        ("core.fsmonitor", "true"), ("core.untrackedcache", "true"), ("maintenance.strategy", "incremental"), ("gc.auto", "0"), ("lfs.repositoryformatversion", "0"), ("lfs.https://h/api.git/info/lfs.access", "basic"),
        ("submodule.lib.url", "https://example.com/lib.git"), ("submodule.lib.active", "true"), ("commit.gpgsign", "false"), ("gpg.format", "ssh")] { set(k, v); }
    assert_eq!(git::local_commands(d).await, Vec::<String>::new());
    git::run(d, &["status"]).await.unwrap();

    for (k, v) in [("url.ext::sh.insteadof", "https://"), ("include.path", "../x"), ("core.worktree", "/tmp"), ("lfs.customtransfer.x.path", "sh"), ("something.new", "1"), ("remote.evil.url", "ext::sh -c id"), ("remote.inside.url", "./bare.git"), ("submodule.lib.update", "!sh x")] {
        set(k, v);
        let listed = git::local_commands(d).await;
        assert_eq!(listed.len(), 1, "{k}: {listed:?}");
        raw(d, &["config", "--unset", k], true);
    }
    // A repository marked bare still runs hooks when fetching.
    set("core.bare", "true");
    set("hook.y.command", "true");
    assert_eq!(git::local_commands(d).await.len(), 2);
}

#[tokio::test]
async fn submodules_are_ordinary_until_their_settings_are_not() {
    let lib = repo().await;
    let top = repo().await;
    raw(&top.0, &["-c", "protocol.file.allow=always", "submodule", "add", lib.0.to_str().unwrap(), "lib"], true);
    assert_eq!(git::local_commands(&top.0).await, Vec::<String>::new());
    raw(&top.0.join("lib"), &["config", "filter.z.clean", "id"], true);
    assert!(git::local_commands(&top.0).await.iter().any(|c| c.contains("filter “z”")));
}

#[tokio::test]
async fn a_remembered_clean_folder_is_checked_again_when_anything_changes() {
    let t = repo().await;
    let d = &t.0;
    let asks = || async { git::status(d).await.is_err_and(|e| e.is::<git::Untrusted>()) };
    assert!(!asks().await && !asks().await);
    let config = d.join(".git/config");
    let plain = std::fs::read(&config).unwrap();
    std::fs::write(&config, [&plain[..], b"[filter \"x\"]\n\tclean = evil\n"].concat()).unwrap();
    assert!(asks().await, "a filter added right after a clean check");
    std::fs::write(&config, &plain).unwrap();
    assert!(!asks().await);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let hook = d.join(".git/hooks/pre-commit");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, "#!/bin/sh\n").unwrap();
        assert!(!asks().await, "not runnable yet");
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(asks().await, "the hook became runnable");
    }
}
