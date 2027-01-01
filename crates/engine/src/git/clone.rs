use super::*;

/// Clones into `into`, which must be missing or empty. Nothing in the repository is executed: hooks are
/// off, submodules are not fetched and symlinks are checked out as plain files. `progress` gets git's
/// progress lines. On failure or cancel what this call created is removed again.
pub async fn clone(address: &str, branch: Option<&str>, into: &Path, cancel: CancellationToken, mut progress: impl FnMut(&str) + Send) -> anyhow::Result<()> {
    url(address)?;
    if let Some(b) = branch { branch_name("branch", b)?; }
    let existed = into.exists();
    anyhow::ensure!(!existed || std::fs::read_dir(into).is_ok_and(|mut d| d.next().is_none()), "{} already exists and is not an empty folder", into.display());
    let into = std::path::absolute(into)?;
    let mut args = vec!["-c", "core.hooksPath=/dev/null", "-c", "protocol.ext.allow=never", "clone", "--progress", "--template=", "--no-recurse-submodules", "--config", "core.symlinks=false"];
    if let Some(b) = branch { args.extend(["--branch", b]); }
    let mut c = command(None, &args);
    c.arg("--").arg(address).arg(&into);
    let result = match spawn(c, Duration::from_secs(3600), Some(&cancel), &mut progress).await {
        Ok(out) if out.ok => return Ok(()),
        Ok(out) => Err(failure(&["clone"], &out)),
        Err(e) => Err(e),
    };
    if existed {
        for entry in std::fs::read_dir(&into).into_iter().flatten().flatten() {
            let path = entry.path();
            let _ = if entry.file_type().is_ok_and(|t| t.is_dir()) { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
        }
    } else {
        // A helper process of git may need a moment to end after it was killed.
        for _ in 0..20 {
            let _ = std::fs::remove_dir_all(&into);
            if !into.exists() { break; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    result
}
