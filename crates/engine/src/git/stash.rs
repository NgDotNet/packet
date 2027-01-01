use super::*;
use super::history::{base_of, compare};

#[derive(Clone, Debug, PartialEq)] pub struct Stash { pub index: usize, pub hash: String, pub date: String, pub message: String }

fn entry(index: usize) -> String { format!("stash@{{{index}}}") }

/// Puts the changes aside. Returns false when there was nothing to stash.
pub async fn stash_push(d: &Path, message: &str, include_untracked: bool) -> anyhow::Result<bool> {
    let mut a = vec!["stash", "push"];
    if include_untracked { a.push("--include-untracked"); }
    if !message.is_empty() { a.extend(["-m", message]); }
    Ok(!text(d, &a).await?.contains("No local changes to save"))
}

pub async fn stash_list(d: &Path) -> anyhow::Result<Vec<Stash>> {
    Ok(text(d, &["stash", "list", "--format=%H%x1f%aI%x1f%gs"]).await?.lines().enumerate().filter_map(|(index, l)| {
        let mut f = l.splitn(3, '\u{1f}');
        Some(Stash { index, hash: f.next()?.into(), date: f.next()?.into(), message: f.next()?.into() })
    }).collect())
}

/// Files in a stash with each one's diff, including stashed untracked files.
pub async fn stash_show(d: &Path, index: usize) -> anyhow::Result<Vec<(FileChange, String)>> {
    let stash = entry(index);
    let parents: Vec<String> = text(d, &["log", "-1", "--format=%P", &stash, "--"]).await?.split_whitespace().map(str::to_owned).collect();
    let base = base_of(d, &parents).await?;
    let mut out = vec![];
    for change in compare(d, &base, &stash).await? {
        let diff = file_diff(d, &base, &stash, &change).await?;
        out.push((change, diff));
    }
    // A third parent holds the untracked files.
    if let Some(untracked) = parents.get(2) {
        let empty = base_of(d, &[]).await?;
        for change in compare(d, &empty, untracked).await? {
            let diff = file_diff(d, &empty, untracked, &change).await?;
            out.push((change, diff));
        }
    }
    Ok(out)
}

/// Applies a stash and keeps it. Conflicting changes are left in the files and reported.
pub async fn stash_apply(d: &Path, index: usize) -> anyhow::Result<Outcome> {
    anyhow::ensure!(conflicts(d).await?.is_empty(), "resolve the conflicted files first");
    let stash = entry(index);
    let args = ["stash", "apply", &stash];
    let out = exec(d, &args).await?;
    let found = conflicts(d).await?;
    if !found.is_empty() { return Ok(Outcome::Conflicts(found)); }
    if !out.ok { return Err(failure(&args, &out)); }
    Ok(Outcome::Done)
}

pub async fn stash_drop(d: &Path, index: usize) -> anyhow::Result<()> {
    checked(d, &["stash", "drop", &entry(index)], LOCAL).await?;
    Ok(())
}
