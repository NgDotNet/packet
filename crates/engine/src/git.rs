//! Thin wrapper over the user's `git` for a workspace folder. Argument arrays only, never a shell,
//! never interactive: no prompts, pager or editor, and every call has a time limit.
use std::{path::{Component, Path}, process::Stdio, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio_util::sync::CancellationToken;

mod clone;
mod history;
mod merge;
mod remotes;
mod stash;
mod trust;

pub use clone::clone;
pub use history::{CommitDetail, FileChange, FileVersion, compare, file_at, file_diff, history, show_commit};
pub use merge::{MergeState, Outcome, Resolution, Sides, abort, conflict_sides, conflicts, continue_merge, merge_state, pull, resolve};
pub use remotes::{BranchTracking, Remote, ahead_behind, checkout_remote, fetch, remote_add, remote_branches, remote_remove, remote_set_url, remotes};
pub use trust::{Untrusted, check_trust, local_commands, trust};
pub use stash::{Stash, stash_apply, stash_drop, stash_list, stash_push, stash_show};

#[derive(Clone, Debug, Default)] pub struct Status { pub branch: String, pub ahead: u32, pub behind: u32, pub changes: Vec<(String, String)> }
#[derive(Clone, Debug)] pub struct Commit { pub hash: String, pub author: String, pub date: String, pub subject: String }

const VERBS: [&str; 18] = ["ls-files", "ls-tree", "init", "add", "commit", "branch", "checkout", "pull", "push", "diff", "log", "stash", "remote", "status", "fetch", "tag", "show", "restore"];
const LOCAL: Duration = Duration::from_secs(120);
const NETWORK: Duration = Duration::from_secs(600);

fn command(d: Option<&Path>, args: &[&str]) -> tokio::process::Command {
    let mut c = tokio::process::Command::new("git");
    if let Some(d) = d { c.arg("-C").arg(d); }
    c.args(["-c", "core.fsmonitor=false", "-c", "core.pager=cat"]).args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        // Keeps a hostile remote URL (ext::, fd::) from running commands.
        .env("GIT_ALLOW_PROTOCOL", "file:git:http:https:ssh")
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .env("GIT_MERGE_AUTOEDIT", "no")
        .env("GIT_PAGER", "cat")
        // Reads such as status must not hold index.lock, or an add or commit at the same moment fails.
        .env("GIT_OPTIONAL_LOCKS", "0")
        // Messages are matched in English.
        .env_remove("LC_ALL").env("LC_MESSAGES", "C").env("LANGUAGE", "C")
        .env_remove("GIT_DIR").env_remove("GIT_WORK_TREE").env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .kill_on_drop(true);
    // ssh prompts on the controlling terminal unless told to use an askpass program.
    if std::env::var_os("SSH_ASKPASS").is_none() { c.env("SSH_ASKPASS", "false").env("SSH_ASKPASS_REQUIRE", "force"); }
    // Gives up on a stalled HTTP transfer.
    for (k, v) in [("GIT_HTTP_LOW_SPEED_LIMIT", "1000"), ("GIT_HTTP_LOW_SPEED_TIME", "60")] {
        if std::env::var_os(k).is_none() { c.env(k, v); }
    }
    #[cfg(unix)]
    c.process_group(0);
    c
}

/// Kills git together with the helpers it started (ssh, remote-https) if the call is abandoned.
struct Group(Option<u32>);
impl Drop for Group {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.0 {
            let _ = std::process::Command::new("kill").args(["-KILL", "--", &format!("-{pid}")]).stderr(Stdio::null()).status();
        }
    }
}

async fn drain(from: Option<impl AsyncRead + Unpin>, mut each: impl FnMut(&[u8])) -> std::io::Result<()> {
    let Some(mut from) = from else { return Ok(()) };
    let mut buf = [0u8; 8192];
    loop {
        match from.read(&mut buf).await? { 0 => return Ok(()), n => each(&buf[..n]) }
    }
}

struct Output { ok: bool, stdout: Vec<u8>, stderr: String }

/// `progress` receives each line of stderr as it arrives (`\r` also ends a line).
async fn spawn(mut command: tokio::process::Command, limit: Duration, cancel: Option<&CancellationToken>, progress: &mut (dyn FnMut(&str) + Send)) -> anyhow::Result<Output> {
    let mut child = command.spawn().map_err(|e| anyhow::anyhow!("cannot run git: {e}"))?;
    let mut group = Group(child.id());
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let work = async {
        let (mut stdout, mut stderr, mut line) = (vec![], vec![], vec![]);
        let (a, b) = tokio::join!(
            drain(out, |bytes| stdout.extend_from_slice(bytes)),
            drain(err, |bytes| for &byte in bytes {
                if byte == b'\n' || byte == b'\r' {
                    if !line.is_empty() {
                        progress(&mask(&String::from_utf8_lossy(&line)));
                        // Progress redraws (`\r`) are not kept, so errors stay readable.
                        if byte == b'\n' { stderr.extend_from_slice(&line); stderr.push(b'\n'); }
                        line.clear();
                    }
                } else {
                    line.push(byte);
                }
            })
        );
        a?; b?;
        stderr.extend_from_slice(&line);
        let status = child.wait().await?;
        anyhow::Ok(Output { ok: status.success(), stdout, stderr: String::from_utf8_lossy(&stderr).into_owned() })
    };
    let timed = tokio::time::timeout(limit, work);
    let result = match cancel {
        Some(c) => tokio::select! { biased; _ = c.cancelled() => Err(anyhow::anyhow!("git: cancelled")), r = timed => r.map_err(|_| late(limit)) },
        None => timed.await.map_err(|_| late(limit)),
    };
    let output = match result {
        Ok(finished) => finished?,
        Err(e) => {
            // Callers clean up files next, so git must be gone before this returns.
            drop(group);
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
            return Err(e);
        }
    };
    group.0 = None;
    Ok(output)
}

fn late(limit: Duration) -> anyhow::Error { anyhow::anyhow!("git did not finish within {} s", limit.as_secs()) }

/// The only way a command reaches a repository: untrusted settings stop it here.
async fn within(d: &Path, args: &[&str], limit: Duration) -> anyhow::Result<Output> {
    let hooks = trust::gate(d).await?;
    let mut all = vec!["-c", "submodule.recurse=false"];
    if let Some(h) = &hooks { all.extend(["-c", h.as_str()]); }
    all.extend(args);
    spawn(command(Some(d), &all), limit, None, &mut |_| {}).await
}
async fn exec(d: &Path, args: &[&str]) -> anyhow::Result<Output> { within(d, args, LOCAL).await }

/// Removes credentials from URLs, for error messages and anything shown or logged.
pub fn mask(text: &str) -> String {
    static USER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r#"(?i)\b([a-z][a-z0-9+.-]*://)[^/\s'"]*@"#).expect("pattern"));
    static QUERY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r#"(?i)([?&][a-z_]*(?:token|password|secret|key|signature|sig)=)[^&\s'"]+"#).expect("pattern"));
    QUERY.replace_all(&USER.replace_all(text, "${1}***@"), "${1}***").into_owned()
}

fn failure(args: &[&str], out: &Output) -> anyhow::Error {
    let verb = args.iter().find(|a| !a.starts_with('-') && !a.contains('=')).copied().unwrap_or_default();
    let err = out.stderr.trim();
    let msg = if err.is_empty() { String::from_utf8_lossy(&out.stdout).trim().to_owned() } else { err.to_owned() };
    anyhow::anyhow!("git {verb}: {}", mask(&msg))
}

async fn checked(d: &Path, args: &[&str], limit: Duration) -> anyhow::Result<Vec<u8>> {
    let out = within(d, args, limit).await?;
    if !out.ok { return Err(failure(args, &out)); }
    Ok(out.stdout)
}
async fn text(d: &Path, args: &[&str]) -> anyhow::Result<String> { Ok(String::from_utf8_lossy(&checked(d, args, LOCAL).await?).into_owned()) }

/// A branch, tag, remote or revision name that cannot be read as an option or a pathspec.
fn name(kind: &str, value: &str) -> anyhow::Result<()> {
    let bad = value.is_empty() || value.starts_with('-') || value.contains("..") || value.contains(|c: char| c.is_control() || c.is_whitespace() || ":?*[\\".contains(c));
    anyhow::ensure!(!bad, "'{}' is not a valid {kind}", mask(value));
    Ok(())
}
/// Revisions may also use `~`, `^` and `@{n}`; branch and remote names may not.
fn branch_name(kind: &str, value: &str) -> anyhow::Result<()> {
    name(kind, value)?;
    anyhow::ensure!(!value.contains(['~', '^']) && !value.contains("@{"), "'{value}' is not a valid {kind}");
    Ok(())
}
fn url(value: &str) -> anyhow::Result<()> {
    let helper = value.split_once("::").is_some_and(|(head, _)| !head.is_empty() && head.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c)));
    let option_host = value.split_once("://").is_some_and(|(_, rest)| rest.starts_with('-') || rest.split('/').next().is_some_and(|a| a.contains("@-")));
    let bad = value.is_empty() || value.starts_with('-') || helper || option_host || value.contains(|c: char| c.is_control());
    anyhow::ensure!(!bad, "'{}' is not an allowed repository address", mask(value));
    Ok(())
}
/// A file path inside the repository folder.
fn relative(path: &str) -> anyhow::Result<()> {
    let ok = !path.is_empty() && !path.contains('\0') && Path::new(path).components().all(|c| matches!(c, Component::Normal(_)) && c.as_os_str() != ".git");
    anyhow::ensure!(ok, "'{path}' is not a path inside the repository");
    Ok(())
}
/// Stops git from treating characters in file names as glob patterns.
fn literal(path: &str) -> String { format!(":(literal){path}") }

pub async fn status(d: &Path) -> anyhow::Result<Option<Status>> {
    let out = exec(d, &["status", "--porcelain=v1", "--branch", "-z"]).await?;
    if !out.ok {
        if out.stderr.contains("not a git repository") { return Ok(None); }
        anyhow::bail!("git status: {}", mask(out.stderr.trim()));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut status = Status::default();
    let mut fields = text.split('\0').filter(|f| !f.is_empty());
    while let Some(f) = fields.next() {
        if let Some(head) = f.strip_prefix("## ") {
            let (name, tracking) = head.split_once(" [").unwrap_or((head, ""));
            let name = name.strip_prefix("No commits yet on ").unwrap_or(name);
            status.branch = name.split("...").next().unwrap_or_default().to_owned();
            for part in tracking.trim_end_matches(']').split(", ") {
                if let Some(n) = part.strip_prefix("ahead ") { status.ahead = n.parse().unwrap_or(0); }
                if let Some(n) = part.strip_prefix("behind ") { status.behind = n.parse().unwrap_or(0); }
            }
        } else if let (Some(code), Some(path)) = (f.get(..2), f.get(3..)) {
            status.changes.push((code.to_owned(), path.to_owned()));
            // Renames and copies are followed by the original path.
            if code.contains(['R', 'C']) { fields.next(); }
        }
    }
    Ok(Some(status))
}

/// Whitelisted verbs: init, add, commit, branch, checkout, pull, push, diff, log, stash, remote, status, fetch, tag, show, restore.
pub async fn run(d: &Path, args: &[&str]) -> anyhow::Result<String> {
    let verb = args.first().copied().unwrap_or_default();
    anyhow::ensure!(VERBS.contains(&verb), "git '{verb}' is not allowed");
    // These options name programs to execute or files to overwrite; git accepts abbreviations.
    for a in &args[1..] {
        anyhow::ensure!(!["--upl", "--rece", "--exe", "--out", "--ext-d"].iter().any(|p| a.starts_with(p)), "git option '{a}' is not allowed");
    }
    let limit = if ["pull", "push", "fetch"].contains(&verb) { NETWORK } else { LOCAL };
    Ok(String::from_utf8_lossy(&checked(d, args, limit).await?).into_owned())
}

/// Takes everything out of the index; files on disk are not touched.
pub async fn unstage_all(d: &Path) -> anyhow::Result<()> {
    // A reset would silently forget that a merge is in progress.
    anyhow::ensure!(merge_state(d).await?.is_none(), "a merge or rebase is in progress; finish or abort it first");
    checked(d, &["reset", "-q"], LOCAL).await?;
    Ok(())
}

pub async fn log(d: &Path, limit: usize) -> anyhow::Result<Vec<Commit>> {
    let n = format!("-n{limit}");
    let out = exec(d, &["log", &n, "--format=%H%x1f%an%x1f%aI%x1f%s%x1e"]).await?;
    if !out.ok {
        if out.stderr.contains("does not have any commits") { return Ok(vec![]); }
        anyhow::bail!("git log: {}", mask(out.stderr.trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .split('\u{1e}')
        .filter_map(|record| {
            let mut f = record.trim_start_matches('\n').split('\u{1f}');
            Some(Commit { hash: f.next().filter(|h| !h.is_empty())?.into(), author: f.next()?.into(), date: f.next()?.into(), subject: f.next()?.into() })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masking_and_validation() {
        assert_eq!(mask("fatal: https://me:tok@en@host/x.git and ssh://u@h/y?access_token=abc&a=1"), "fatal: https://***@host/x.git and ssh://***@h/y?access_token=***&a=1");
        for bad in ["-o", "ext::sh -c x", "fd::3", "ssh://-oProxyCommand=x/y", "ssh://u@-x/y", "", "a\nb"] { assert!(url(bad).is_err(), "{bad}"); }
        for good in ["https://h/r.git", "git@h:o/r.git", "/tmp/r", "ssh://git@h:22/r", "https://[::1]/r"] { assert!(url(good).is_ok(), "{good}"); }
        for bad in ["-x", "a b", "a..b", "a:b", ""] { assert!(name("rev", bad).is_err(), "{bad}"); }
        assert!(name("rev", "HEAD~2^").is_ok() && branch_name("branch", "a~1").is_err());
        for bad in ["/etc/passwd", "../x", "a/../../x", ".git/config", ""] { assert!(relative(bad).is_err(), "{bad}"); }
    }
}
