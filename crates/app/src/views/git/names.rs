//! Names for files in the workspace folder, read from their contents, and the ignore rules.
use packet_core::store::write_atomic;
use std::path::{Path, PathBuf};

/// Files that hold secrets or machine-local state and must never be committed.
pub const IGNORED: [&str; 15] = [".env", "backup/", "local.json", "sync/previous/", "*.key", "cookies.json", "history.jsonl", "vault.json", "vault_ui.json", "ui_state.json", "data_ui.json", "trash/", "versions/", "*.corrupt", "*.tmp"];

pub fn ensure_gitignore(dir: &Path) -> anyhow::Result<()> {
    let path = dir.join(".gitignore");
    let mut text = std::fs::read_to_string(&path).unwrap_or_default();
    let missing = missing_rules(&text);
    if missing.is_empty() { return Ok(()); }
    if !text.is_empty() && !text.ends_with('\n') { text.push('\n'); }
    text.push_str("# Packet: secrets and local state\n");
    for m in missing { text.push_str(m); text.push('\n'); }
    write_atomic(&path, text.as_bytes())
}

pub fn missing_rules(gitignore: &str) -> Vec<&'static str> {
    IGNORED.into_iter().filter(|r| !gitignore.lines().any(|l| l.trim().trim_start_matches('/') == *r)).collect()
}

/// Why a file must stay out of the history, judged by its path alone.
pub fn private_reason(path: &str) -> Option<&'static str> {
    let name = path.rsplit('/').next().unwrap_or(path);
    if name == ".env" || (name.starts_with(".env.") && !name.ends_with(".example") && !name.ends_with(".sample")) { return Some("environment file with secrets"); }
    if path.starts_with("backup/") { return Some("backup that may hold secrets in plain text"); }
    if path.starts_with("sync/previous/") { return Some("undo copy that may hold sign-in details"); }
    if name.ends_with(".key") { return Some("key file"); }
    match name {
        "cookies.json" => Some("cookies"),
        "history.jsonl" => Some("request history"),
        "local.json" if path == name => Some("settings of this computer only"),
        "vault.json" => Some("vault"),
        _ => None,
    }
}

fn yaml(text: &str) -> Option<serde_yaml_ng::Value> { serde_yaml_ng::from_str(text).ok() }
fn field(text: &str, key: &str) -> Option<String> { yaml(text)?.get(key)?.as_str().map(str::to_owned) }
fn read_field(path: &Path, key: &str) -> Option<String> { field(&std::fs::read_to_string(path).ok()?, key) }

/// "Name  (where)" for a file of the workspace. `content` is used when the file is not on disk
/// (deleted, or read from an old revision). Unknown files keep their path.
pub fn label(root: &Path, path: &str, content: Option<&str>) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    let file = *parts.last().unwrap_or(&path);
    let own = read_field(&root.join(path), "name").or_else(|| field(content?, "name"));
    if path == "globals.json" { return "Global variables".into(); }
    if parts[0] == "environments" && file.ends_with(".yaml") {
        return format!("{}  (environment)", own.unwrap_or_else(|| path.into()));
    }
    if parts[0] != "collections" || parts.len() < 3 || !file.ends_with(".yaml") { return path.into(); }
    // Names of the collection and folders above the file.
    let mut dir = root.join("collections").join(parts[1]);
    let mut above = vec![read_field(&dir.join("collection.yaml"), "name").unwrap_or_else(|| parts[1].into())];
    for part in &parts[2..parts.len() - 1] {
        dir = dir.join(part);
        if *part != "environments" { above.push(read_field(&dir.join("folder.yaml"), "name").unwrap_or_else(|| (*part).into())); }
    }
    let name = own.unwrap_or_else(|| file.trim_end_matches(".yaml").into());
    match file {
        "collection.yaml" => format!("{name}  (collection settings)"),
        "folder.yaml" => { above.pop(); format!("{name}  (folder in {})", above.join(" / ")) }
        _ if parts.get(2) == Some(&"environments") => format!("{name}  (environment of {})", above[0]),
        _ => format!("{name}  ({})", above.join(" / ")),
    }
}

/// The folder (relative to the workspace) of the collection with this id.
pub fn collection_dir(root: &Path, id: &str) -> Option<PathBuf> {
    collections_on_disk(root).into_iter().find(|(_, i)| i.as_deref() == Some(id)).map(|(d, _)| d)
}

/// Every `collections/<dir>` with a `collection.yaml`, and its id when the file can be read.
pub fn collections_on_disk(root: &Path) -> Vec<(PathBuf, Option<String>)> {
    let mut out: Vec<(PathBuf, Option<String>)> = std::fs::read_dir(root.join("collections")).into_iter().flatten().flatten()
        .filter(|e| e.path().join("collection.yaml").is_file())
        .map(|e| (Path::new("collections").join(e.file_name()), read_field(&e.path().join("collection.yaml"), "id")))
        .collect();
    out.sort();
    out
}

/// The file of a request, relative to the workspace.
pub fn request_file(root: &Path, collection: &str, request: &str) -> Option<String> {
    let mut stack = vec![collection_dir(root, collection)?];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(root.join(&dir)).into_iter().flatten().flatten() {
            let rel = dir.join(e.file_name());
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_dir() { stack.push(rel); }
            else if e.file_name() != "collection.yaml" && e.file_name() != "folder.yaml" && read_field(&e.path(), "id").as_deref() == Some(request) {
                return Some(rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"));
            }
        }
    }
    None
}

pub fn has_markers(text: &str) -> bool {
    text.lines().any(|l| l.starts_with("<<<<<<< ")) && text.lines().any(|l| l.starts_with(">>>>>>> "))
}
