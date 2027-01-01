//! Thin wrapper over the user's `git` for a workspace folder. Argument arrays only, never a shell.
use std::path::Path;
#[derive(Clone, Debug, Default)] pub struct Status { pub branch: String, pub ahead: u32, pub behind: u32, pub changes: Vec<(String, String)> }
#[derive(Clone, Debug)] pub struct Commit { pub hash: String, pub author: String, pub date: String, pub subject: String }

const VERBS: [&str; 16] = ["init", "add", "commit", "branch", "checkout", "pull", "push", "diff", "log", "stash", "remote", "status", "fetch", "tag", "show", "restore"];

async fn exec(d: &Path, args: &[&str]) -> anyhow::Result<std::process::Output> {
    tokio::process::Command::new("git")
        .arg("-C").arg(d).args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        // Keeps a hostile remote URL (ext::, fd::) from running commands.
        .env("GIT_ALLOW_PROTOCOL", "file:git:http:https:ssh")
        .env("GIT_EDITOR", "true")
        // Reads such as status must not hold index.lock, or an add or commit at the same moment fails.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| anyhow::anyhow!("cannot run git: {e}"))
}

pub async fn status(d: &Path) -> anyhow::Result<Option<Status>> {
    let out = exec(d, &["status", "--porcelain=v1", "--branch", "-z"]).await?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        if err.contains("not a git repository") { return Ok(None); }
        anyhow::bail!("git status: {}", err.trim());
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
    let out = exec(d, args).await?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let msg = if err.trim().is_empty() { stdout.trim() } else { err.trim() };
        anyhow::bail!("git {verb}: {msg}");
    }
    Ok(stdout)
}

pub async fn log(d: &Path, limit: usize) -> anyhow::Result<Vec<Commit>> {
    let n = format!("-n{limit}");
    let out = exec(d, &["log", &n, "--format=%H%x1f%an%x1f%aI%x1f%s%x1e"]).await?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        if err.contains("does not have any commits") { return Ok(vec![]); }
        anyhow::bail!("git log: {}", err.trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .split('\u{1e}')
        .filter_map(|record| {
            let mut f = record.trim_start_matches('\n').split('\u{1f}');
            Some(Commit { hash: f.next().filter(|h| !h.is_empty())?.into(), author: f.next()?.into(), date: f.next()?.into(), subject: f.next()?.into() })
        })
        .collect())
}
