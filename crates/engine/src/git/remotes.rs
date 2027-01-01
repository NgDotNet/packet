use super::*;

#[derive(Clone, Debug, PartialEq)] pub struct Remote { pub name: String, /** may contain credentials: show through `mask` */ pub url: String }
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BranchTracking { pub name: String, pub upstream: Option<String>, pub ahead: u32, pub behind: u32, pub current: bool, /** the upstream no longer exists */ pub gone: bool }

pub async fn remotes(d: &Path) -> anyhow::Result<Vec<Remote>> {
    Ok(text(d, &["remote", "-v"]).await?.lines().filter_map(|l| {
        let (name, rest) = l.split_once('\t')?;
        Some(Remote { name: name.into(), url: rest.strip_suffix(" (fetch)")?.into() })
    }).collect())
}
pub async fn remote_add(d: &Path, remote: &str, address: &str) -> anyhow::Result<()> {
    branch_name("remote name", remote)?;
    url(address)?;
    checked(d, &["remote", "add", "--", remote, address], LOCAL).await?;
    Ok(())
}
pub async fn remote_remove(d: &Path, remote: &str) -> anyhow::Result<()> {
    branch_name("remote name", remote)?;
    checked(d, &["remote", "remove", "--", remote], LOCAL).await?;
    Ok(())
}
pub async fn remote_set_url(d: &Path, remote: &str, address: &str) -> anyhow::Result<()> {
    branch_name("remote name", remote)?;
    url(address)?;
    checked(d, &["remote", "set-url", "--", remote, address], LOCAL).await?;
    Ok(())
}

/// Updates remote-tracking branches of one remote, or of all. Nothing is pruned or merged.
pub async fn fetch(d: &Path, remote: Option<&str>) -> anyhow::Result<()> {
    let mut a = vec!["fetch", "--no-recurse-submodules"];
    match remote {
        Some(r) => { branch_name("remote name", r)?; a.extend(["--", r]); }
        None => a.push("--all"),
    }
    checked(d, &a, NETWORK).await?;
    Ok(())
}

/// `remote/branch` names known from the last fetch.
pub async fn remote_branches(d: &Path) -> anyhow::Result<Vec<String>> {
    Ok(text(d, &["for-each-ref", "--format=%(refname)", "refs/remotes"]).await?.lines()
        .filter_map(|l| l.strip_prefix("refs/remotes/")).filter(|n| !n.ends_with("/HEAD")).map(str::to_owned).collect())
}

/// Creates a local branch tracking `remote/branch` and switches to it. Fails if that local branch exists.
pub async fn checkout_remote(d: &Path, remote_branch: &str) -> anyhow::Result<()> {
    branch_name("remote branch", remote_branch)?;
    checked(d, &["switch", "-q", "--no-recurse-submodules", "--track", &format!("refs/remotes/{remote_branch}")], LOCAL).await?;
    Ok(())
}

/// Every local branch with how far it is from its upstream.
pub async fn ahead_behind(d: &Path) -> anyhow::Result<Vec<BranchTracking>> {
    let out = text(d, &["for-each-ref", "--format=%(refname:short)%1f%(upstream:short)%1f%(upstream:track,nobracket)%1f%(HEAD)", "refs/heads"]).await?;
    Ok(out.lines().filter_map(|l| {
        let f: Vec<&str> = l.split('\u{1f}').collect();
        let [name, upstream, track, head] = f[..] else { return None };
        let mut b = BranchTracking { name: name.into(), upstream: (!upstream.is_empty()).then(|| upstream.into()), current: head == "*", gone: track == "gone", ..Default::default() };
        for part in track.split(", ") {
            if let Some(n) = part.strip_prefix("ahead ") { b.ahead = n.parse().unwrap_or(0); }
            if let Some(n) = part.strip_prefix("behind ") { b.behind = n.parse().unwrap_or(0); }
        }
        Some(b)
    }).collect())
}
