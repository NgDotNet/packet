use super::*;

/// `status` is git's letter: A added, M modified, D deleted, R renamed, C copied, T type changed.
#[derive(Clone, Debug, PartialEq)]
pub struct FileChange { pub status: char, pub path: String, /** for renames and copies */ pub old_path: Option<String> }
#[derive(Clone, Debug)]
pub struct CommitDetail { pub commit: Commit, pub body: String, pub parents: Vec<String>, /** against the first parent */ pub files: Vec<FileChange> }
/// One commit that touched a file, with the file's name at that commit.
#[derive(Clone, Debug)]
pub struct FileVersion { pub commit: Commit, pub change: FileChange }

const DIFF: [&str; 5] = ["diff", "--no-color", "--no-ext-diff", "--no-textconv", "-M"];

fn changes(text: &str) -> Vec<FileChange> {
    let mut fields = text.trim_start_matches(['\0', '\n']).split('\0').filter(|f| !f.is_empty());
    let mut out = vec![];
    while let Some(code) = fields.next() {
        let Some(status) = code.trim_start_matches('\n').chars().next() else { continue };
        let Some(first) = fields.next() else { break };
        out.push(match status {
            'R' | 'C' => FileChange { status, path: fields.next().unwrap_or_default().to_owned(), old_path: Some(first.to_owned()) },
            _ => FileChange { status, path: first.to_owned(), old_path: None },
        });
    }
    out
}

/// Files that differ between two revisions, relative to the folder.
pub async fn compare(d: &Path, from: &str, to: &str) -> anyhow::Result<Vec<FileChange>> {
    name("revision", from)?;
    name("revision", to)?;
    let mut a = DIFF.to_vec();
    a.extend(["--relative", "--name-status", "-z", from, to, "--"]);
    Ok(changes(&text(d, &a).await?))
}

/// Unified diff of one changed file between two revisions.
pub async fn file_diff(d: &Path, from: &str, to: &str, change: &FileChange) -> anyhow::Result<String> {
    name("revision", from)?;
    name("revision", to)?;
    let paths: Vec<String> = change.old_path.iter().chain([&change.path]).map(|p| relative(p).map(|()| literal(p))).collect::<anyhow::Result<_>>()?;
    let mut a = DIFF.to_vec();
    a.extend(["--relative", from, to, "--"]);
    a.extend(paths.iter().map(String::as_str));
    text(d, &a).await
}

/// The first parent of `rev`, or the empty tree for a first commit: the left side of that commit's diff.
pub(super) async fn base_of(d: &Path, parents: &[String]) -> anyhow::Result<String> {
    Ok(match parents.first() {
        Some(p) => p.clone(),
        None => text(d, &["hash-object", "-t", "tree", "--stdin"]).await?.trim().to_owned(),
    })
}

/// A commit with its changed files; diff one with `file_diff(d, base, hash, change)`, where `base` is
/// `parents[0]`, or [`show_commit`]'s second result.
pub async fn show_commit(d: &Path, rev: &str) -> anyhow::Result<(CommitDetail, String)> {
    name("revision", rev)?;
    let out = text(d, &["log", "-1", "--format=%H%x1f%an%x1f%aI%x1f%s%x1f%P%x1f%b", rev, "--"]).await?;
    let f: Vec<&str> = out.splitn(6, '\u{1f}').collect();
    anyhow::ensure!(f.len() == 6, "git log: unexpected output");
    let commit = Commit { hash: f[0].into(), author: f[1].into(), date: f[2].into(), subject: f[3].into() };
    let parents: Vec<String> = f[4].split_whitespace().map(str::to_owned).collect();
    let base = base_of(d, &parents).await?;
    let files = compare(d, &base, &commit.hash).await?;
    Ok((CommitDetail { commit, body: f[5].trim_end().to_owned(), parents, files }, base))
}

/// Commits that changed a file, newest first, following renames.
pub async fn history(d: &Path, path: &str, limit: usize) -> anyhow::Result<Vec<FileVersion>> {
    relative(path)?;
    let n = format!("-n{limit}");
    let spec = literal(path);
    let out = exec(d, &["log", &n, "--follow", "-M", "--relative", "--name-status", "-z", "--format=%x1e%H%x1f%an%x1f%aI%x1f%s%x1f", "--", &spec]).await?;
    if !out.ok {
        if out.stderr.contains("does not have any commits") { return Ok(vec![]); }
        return Err(failure(&["log"], &out));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .split('\u{1e}')
        .filter_map(|record| {
            let (head, files) = record.rsplit_once('\u{1f}')?;
            let mut f = head.split('\u{1f}');
            let commit = Commit { hash: f.next()?.into(), author: f.next()?.into(), date: f.next()?.into(), subject: f.next()?.into() };
            Some(FileVersion { commit, change: changes(files).into_iter().next()? })
        })
        .collect())
}

/// A file's bytes as stored in a revision; no filters or conversions run.
pub async fn file_at(d: &Path, rev: &str, path: &str) -> anyhow::Result<Vec<u8>> {
    name("revision", rev)?;
    relative(path)?;
    checked(d, &["cat-file", "blob", &format!("{rev}:./{path}")], LOCAL).await
}
