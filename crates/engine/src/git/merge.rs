use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum MergeState { Merge, Rebase, CherryPick, Revert }
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome { Done, UpToDate, /** files that need [`resolve`] */ Conflicts(Vec<String>) }
/// A side that is `None` did not have the file (added or deleted there). During a rebase `ours` is the
/// branch being rebased onto and `theirs` the commit being replayed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sides { pub base: Option<Vec<u8>>, pub ours: Option<Vec<u8>>, pub theirs: Option<Vec<u8>> }
#[derive(Clone, Debug, PartialEq)]
pub enum Resolution { Ours, Theirs, Content(Vec<u8>) }

pub async fn merge_state(d: &Path) -> anyhow::Result<Option<MergeState>> {
    let git_dir = d.join(text(d, &["rev-parse", "--git-dir"]).await?.trim_end_matches(['\r', '\n']));
    let has = |name: &str| git_dir.join(name).exists();
    Ok(if has("rebase-merge") || has("rebase-apply") { Some(MergeState::Rebase) }
        else if has("MERGE_HEAD") { Some(MergeState::Merge) }
        else if has("CHERRY_PICK_HEAD") { Some(MergeState::CherryPick) }
        else if has("REVERT_HEAD") { Some(MergeState::Revert) }
        else { None })
}

/// Paths with unresolved conflicts, relative to the folder.
pub async fn conflicts(d: &Path) -> anyhow::Result<Vec<String>> {
    Ok(text(d, &["diff", "--name-only", "--relative", "--no-ext-diff", "--diff-filter=U", "-z"]).await?.split('\0').filter(|p| !p.is_empty()).map(str::to_owned).collect())
}

/// Runs a command that may stop on conflicts.
async fn merging(d: &Path, args: &[&str], limit: Duration) -> anyhow::Result<Outcome> {
    let out = within(d, args, limit).await?;
    let found = conflicts(d).await?;
    if !found.is_empty() { return Ok(Outcome::Conflicts(found)); }
    if !out.ok { return Err(failure(args, &out)); }
    Ok(if String::from_utf8_lossy(&out.stdout).contains("Already up to date") { Outcome::UpToDate } else { Outcome::Done })
}

/// Fast-forward only, unless `merge` allows a merge commit when both sides have new commits.
pub async fn pull(d: &Path, merge: bool) -> anyhow::Result<Outcome> {
    anyhow::ensure!(conflicts(d).await?.is_empty() && merge_state(d).await?.is_none(), "finish or abort the merge in progress first");
    let mut a = vec!["pull", "--no-rebase", "--no-edit", "--no-recurse-submodules"];
    a.push(if merge { "--ff" } else { "--ff-only" });
    merging(d, &a, NETWORK).await
}

async fn conflicted(d: &Path, path: &str) -> anyhow::Result<()> {
    relative(path)?;
    anyhow::ensure!(conflicts(d).await?.iter().any(|p| p == path), "'{path}' has no conflict");
    Ok(())
}

pub async fn conflict_sides(d: &Path, path: &str) -> anyhow::Result<Sides> {
    conflicted(d, path).await?;
    let stage = async |n: u8| {
        let out = exec(d, &["cat-file", "blob", &format!(":{n}:./{path}")]).await?;
        anyhow::Ok(out.ok.then_some(out.stdout))
    };
    Ok(Sides { base: stage(1).await?, ours: stage(2).await?, theirs: stage(3).await? })
}

/// Settles one conflicted file and stages it. Choosing a side that deleted the file deletes it.
pub async fn resolve(d: &Path, path: &str, resolution: Resolution) -> anyhow::Result<()> {
    let sides = conflict_sides(d, path).await?;
    let spec = literal(path);
    let content = match resolution {
        Resolution::Content(c) => Some(c),
        Resolution::Ours => sides.ours,
        Resolution::Theirs => sides.theirs,
    };
    match content {
        Some(c) => {
            let full = d.join(path);
            if let Some(parent) = full.parent() { std::fs::create_dir_all(parent)?; }
            packet_core::store::write_atomic(&full, &c)?;
            checked(d, &["add", "--", &spec], LOCAL).await?;
        }
        None => { checked(d, &["rm", "-q", "-f", "--", &spec], LOCAL).await?; }
    }
    Ok(())
}

/// Commits the resolved merge, cherry-pick or revert, or continues the rebase (which may stop on the
/// next conflict). An empty message keeps git's own.
pub async fn continue_merge(d: &Path, message: &str) -> anyhow::Result<Outcome> {
    let state = merge_state(d).await?.ok_or_else(|| anyhow::anyhow!("no merge or rebase is in progress"))?;
    let left = conflicts(d).await?;
    if !left.is_empty() { return Ok(Outcome::Conflicts(left)); }
    let commit: &[&str] = if message.trim().is_empty() { &["commit", "--no-edit"] } else { &["commit", "-m", message] };
    match state {
        MergeState::Merge => { checked(d, commit, LOCAL).await?; }
        MergeState::CherryPick | MergeState::Revert if !message.trim().is_empty() => { checked(d, commit, LOCAL).await?; }
        MergeState::CherryPick => return merging(d, &["cherry-pick", "--continue"], LOCAL).await,
        MergeState::Revert => return merging(d, &["revert", "--continue"], LOCAL).await,
        MergeState::Rebase => {
            if !message.trim().is_empty() && !exec(d, &["diff", "--cached", "--quiet"]).await?.ok { checked(d, commit, LOCAL).await?; }
            return merging(d, &["rebase", "--continue"], LOCAL).await;
        }
    }
    Ok(Outcome::Done)
}

/// Returns to the state before the merge, rebase, cherry-pick or revert started.
pub async fn abort(d: &Path) -> anyhow::Result<()> {
    let verb = match merge_state(d).await?.ok_or_else(|| anyhow::anyhow!("no merge or rebase is in progress"))? {
        MergeState::Merge => "merge",
        MergeState::Rebase => "rebase",
        MergeState::CherryPick => "cherry-pick",
        MergeState::Revert => "revert",
    };
    checked(d, &[verb, "--abort"], LOCAL).await?;
    Ok(())
}
