//! File primitives, slugs, `.env` and `.gitignore`.
use std::io::Write;
use std::path::{Path, PathBuf};
use sha2::Digest;
use crate::vars::Map;

pub type Hash = [u8; 32];
pub fn hash(data: &[u8]) -> Hash { sha2::Sha256::digest(data).into() }
/// `None` when there is no regular file; links and pipes are never opened.
pub fn hash_file(path: &Path) -> Option<Hash> { is_file(path).then(|| std::fs::read(path).ok()).flatten().map(|b| hash(&b)) }
/// A regular file, not a link to one.
pub fn is_file(path: &Path) -> bool { std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) }

/// Refuses `path` when it, or a directory between `root` and it, is a link or not a file or folder:
/// a workspace from elsewhere must not lead Packet to files outside it. `root` itself may be a link.
pub fn guard(root: &Path, path: &Path) -> std::io::Result<()> {
    let refuse = |p: &Path, what: &str| Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{} is {what}; Packet does not use it", p.display())));
    let rel = path.strip_prefix(root).unwrap_or(path);
    let mut at = root.to_owned();
    for part in rel.components() {
        if at != root && !at.as_os_str().is_empty() && !std::fs::symlink_metadata(&at).is_ok_and(|m| m.is_dir()) { return refuse(&at, "not a folder"); }
        at.push(part);
        match std::fs::symlink_metadata(&at) {
            Ok(m) if m.is_symlink() => return refuse(&at, "a link"),
            Ok(m) if !m.is_file() && !m.is_dir() => return refuse(&at, "not a regular file"),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
/// Reads a regular file of a workspace.
pub fn read_in(root: &Path, path: &Path) -> std::io::Result<Vec<u8>> {
    guard(root, path)?;
    if path.is_dir() { return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{} is a folder", path.display()))); }
    std::fs::read(path)
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Stamp(Option<std::time::SystemTime>, u64);
impl Stamp { pub fn key(self) -> (Option<std::time::SystemTime>, u64) { (self.0, self.1) } }
pub fn stamp(path: &Path) -> Stamp { std::fs::symlink_metadata(path).map(|m| Stamp(m.modified().ok(), m.len())).unwrap_or_default() }

pub fn private_options() -> std::fs::OpenOptions {
    #[allow(unused_mut)]
    let mut o = std::fs::OpenOptions::new();
    #[cfg(unix)]
    { use std::os::unix::fs::OpenOptionsExt; o.mode(0o600); }
    o
}

/// Replaces `path` atomically; the file is readable by the owner only.
pub fn write_atomic(path: &Path, data: &[u8]) -> anyhow::Result<()> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    anyhow::ensure!(path.file_name().is_some(), "not a file path: {}", path.display());
    // Short on purpose: the target name may already be near the file system's limit.
    let tmp = dir.join(format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
    let result = (|| -> std::io::Result<()> {
        let mut f = private_options().write(true).create_new(true).open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() { let _ = std::fs::remove_file(&tmp); }
    Ok(result?)
}

/// Syncing dominates the cost of many small files; overlapping syncs share it.
pub fn write_many(files: &[(PathBuf, Vec<u8>)]) -> anyhow::Result<()> {
    if files.len() < 4 { return files.iter().try_for_each(|(p, d)| write_atomic(p, d)); }
    std::thread::scope(|s| {
        let workers: Vec<_> = files.chunks(files.len().div_ceil(16)).map(|part| s.spawn(move || part.iter().try_for_each(|(p, d)| write_atomic(p, d)))).collect();
        workers.into_iter().try_for_each(|w| w.join().map_err(|_| anyhow::anyhow!("a file writer stopped"))?)
    })
}

/// Held while a workspace is migrated or written. The operating system drops it if the process dies,
/// so a crash never leaves a stale lock behind.
pub struct Lock(#[allow(dead_code)] Option<std::fs::File>);
pub fn lock(dir: &Path, name: &str) -> anyhow::Result<Lock> {
    std::fs::create_dir_all(dir)?;
    guard(dir, &dir.join(name))?;
    let f = private_options().write(true).create(true).truncate(false).open(dir.join(name))?;
    match f.lock() {
        Ok(()) => Ok(Lock(Some(f))),
        // Some network file systems cannot lock at all.
        Err(e) if e.kind() == std::io::ErrorKind::Unsupported => Ok(Lock(None)),
        Err(e) => Err(anyhow::anyhow!("cannot lock {}: {e}", dir.display())),
    }
}

/// Names no item may take: ours, git-ignored folders and Windows devices.
fn reserved(s: &str) -> bool {
    matches!(s, "collection" | "folder" | "environments" | "trash" | "versions" | "backup" | "node_modules" | "con" | "prn" | "aux" | "nul")
        || (s.len() == 4 && (s.starts_with("com") || s.starts_with("lpt")) && s.ends_with(|c: char| c.is_ascii_digit()))
}

/// A readable, portable file name. Only characters without a decomposed form are kept, so that two
/// different slugs never name the same file on a normalising file system.
pub fn slug(name: &str, max: usize) -> String {
    let mut out = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        let keep = c.is_ascii_alphanumeric() || c == '_' || matches!(c, 'а'..='и' | 'к'..='я' | 'α'..='ω' | '\u{4e00}'..='\u{9fff}');
        if out.len() + c.len_utf8() > max { break; }
        if keep { out.push(c); } else if !out.is_empty() && !out.ends_with('-') { out.push('-'); }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() { "item".into() } else if reserved(out) { format!("{out}-1") } else { out.into() }
}

/// Ids come from imported files too, so they must not be able to escape the directory.
pub fn file_stem(id: &str) -> String {
    let safe = !id.is_empty() && id.len() <= 100 && !id.starts_with('.') && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if safe { return id.to_owned(); }
    format!("x-{}", hex::encode(&hash(id.as_bytes())[..16]))
}

/// `KEY=value` lines with quotes, `export`, comments and multi-line quoted values. Nothing is expanded or run.
pub fn parse_env(text: &str) -> Map {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text).replace("\r\n", "\n");
    let mut out = Map::new();
    let mut rest = text.as_str();
    while !rest.is_empty() {
        let (line, after) = rest.split_once('\n').unwrap_or((rest, ""));
        let start = rest;
        rest = after;
        let line = line.trim_start();
        if line.starts_with('#') { continue; }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else { continue };
        let key = key.trim();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')) { continue; }
        let value = value.trim_start();
        let Some(quote) = value.chars().next().filter(|c| matches!(c, '"' | '\'' | '`')) else {
            let end = value.char_indices().find(|&(i, c)| c == '#' && (i == 0 || value[..i].ends_with([' ', '\t']))).map_or(value.len(), |x| x.0);
            out.insert(key.into(), value[..end].trim_end().into());
            continue;
        };
        let open = value.as_ptr() as usize - start.as_ptr() as usize + 1;
        let mut chars = start[open..].char_indices();
        let mut v = String::new();
        let mut closed = None;
        while let Some((i, c)) = chars.next() {
            if c == quote { closed = Some(open + i + 1); break; }
            if c == '\\' && quote == '"' {
                match chars.next() {
                    Some((_, 'n')) => v.push('\n'),
                    Some((_, 'r')) => v.push('\r'),
                    Some((_, 't')) => v.push('\t'),
                    Some((_, e @ ('"' | '\\'))) => v.push(e),
                    Some((_, e)) => { v.push('\\'); v.push(e); }
                    None => v.push('\\'),
                }
            } else { v.push(c); }
        }
        // An unterminated quote takes nothing, so the following lines still load.
        let Some(end) = closed else { continue };
        out.insert(key.into(), v);
        rest = start[end..].split_once('\n').map_or("", |x| x.1);
    }
    out
}

const IGNORE: [&str; 16] = ["/.packet-lock", "/sync/previous/", "/.packet-move/", "/local.json", ".env", "/cookies.json", "/history.jsonl", "/ui_state.json", "/trash/", "/versions/", "/backup/", "vault.json", "/vault_ui.json", "/data_ui.json", "*.corrupt", "*.tmp"];

/// Appends missing rules; existing content stays as it is.
pub fn ensure_gitignore(root: &Path) -> anyhow::Result<()> {
    let path = root.join(".gitignore");
    let mut data = match read_in(root, &path) { Ok(d) => d, Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![], Err(e) => return Err(e.into()) };
    let text = String::from_utf8_lossy(&data).into_owned();
    let missing: Vec<&str> = IGNORE.into_iter().filter(|r| !text.lines().any(|l| l.trim().trim_start_matches('/') == r.trim_start_matches('/'))).collect();
    if missing.is_empty() { return Ok(()); }
    if !data.is_empty() && !data.ends_with(b"\n") { data.push(b'\n'); }
    data.extend_from_slice(b"# Packet: secrets and local state\n");
    for m in missing { data.extend_from_slice(m.as_bytes()); data.push(b'\n'); }
    write_atomic(&path, &data)
}
