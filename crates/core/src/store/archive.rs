//! ZIP backup and restore, and the list of workspaces.
use std::collections::HashSet;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};
use crate::model::AppSettings;
use super::{Meta, Store, files::read_in, new_id, read_or_peek, redact, secrets, sync, write_atomic, write_json};

const SECRETS: &str = ".packet-secrets.json";
const MAX_ENTRIES: usize = 50_000;
const MAX_FILE: u64 = 64 << 20;
const MAX_TOTAL: u64 = 512 << 20;

#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceRef { pub name: String, pub path: PathBuf, /** outside the app directory; can be forgotten */ pub external: bool }

/// Left out of a backup unless secrets were asked for.
fn private(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    name.starts_with(".env") || name.ends_with(".corrupt") || rel.starts_with("backup/") || rel.starts_with("sync/previous/")
        || matches!(rel, "cookies.json" | "history.jsonl" | "ui_state.json" | "vault.json")
}

fn collect(root: &Path, rel: &str, out: &mut Vec<String>) -> anyhow::Result<()> {
    for e in std::fs::read_dir(root.join(rel))? {
        let e = e?;
        let (kind, name) = (e.file_type()?, e.file_name().to_string_lossy().into_owned());
        if name.ends_with(".tmp") || matches!(name.as_str(), ".git" | ".migrating" | ".packet-move" | ".packet-lock" | SECRETS) { continue; }
        let child = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        if kind.is_dir() { collect(root, &child, out)?; }
        else if kind.is_file() { out.push(child); }
    }
    Ok(())
}

/// A relative path that stays inside, with nothing git or the system would act on.
fn safe_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['\\', '\0']) && !name.starts_with('/') && name.as_bytes().get(1) != Some(&b':')
        && name.trim_end_matches('/').split('/').all(|p| !matches!(p, "" | "." | "..") && !p.trim_end_matches(['.', ' ']).eq_ignore_ascii_case(".git"))
}

fn add_dir(settings: &mut AppSettings, app: &Path, path: &Path) -> bool {
    let text = path.to_string_lossy().into_owned();
    if path.parent() == Some(&app.join("workspaces")) || settings.workspace_dirs.contains(&text) { return false; }
    settings.workspace_dirs.push(text);
    true
}
fn listed(app: &Path, settings: &AppSettings, names: Vec<String>) -> Vec<WorkspaceRef> {
    let mut out: Vec<WorkspaceRef> = names.into_iter().map(|n| WorkspaceRef { path: app.join("workspaces").join(&n), name: n, external: false }).collect();
    for d in &settings.workspace_dirs {
        let path = PathBuf::from(d);
        if !path.is_dir() || out.iter().any(|w| w.path == path) { continue; }
        out.push(WorkspaceRef { name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| d.clone()), path, external: true });
    }
    out
}

impl Store {
    /// The workspaces of the app directory plus the outside folders in the settings.
    pub fn workspaces() -> Vec<WorkspaceRef> { listed(&Self::app_dir(), &Self::load_settings(), Self::list_workspaces()) }
    /// Keeps an outside folder in the list.
    pub fn remember_workspace(path: &Path) -> anyhow::Result<()> {
        let mut s = Self::load_settings();
        if add_dir(&mut s, &Self::app_dir(), path) { Self::save_settings(&s)?; }
        Ok(())
    }
    /// Takes an outside folder off the list. Its files stay.
    pub fn forget_workspace(path: &Path) -> anyhow::Result<()> {
        let mut s = Self::load_settings();
        let before = s.workspace_dirs.len();
        s.workspace_dirs.retain(|d| Path::new(d) != path);
        anyhow::ensure!(s.workspace_dirs.len() != before, "{} is not an added folder", path.display());
        Self::save_settings(&s)
    }

    /// Renames the workspace folder; secret values follow it. Use the returned store from now on.
    pub fn rename_workspace(&self, name: &str) -> anyhow::Result<Store> {
        anyhow::ensure!(!name.trim().is_empty() && name.len() <= 100 && !name.starts_with('.') && !name.contains(['/', '\\', ':', '\0']), "not a usable workspace name");
        let parent = self.root.parent().ok_or_else(|| anyhow::anyhow!("this workspace cannot be renamed"))?;
        let target = parent.join(name);
        let old_name = self.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        anyhow::ensure!(target.symlink_metadata().is_err() || old_name.to_lowercase() == name.to_lowercase(), "'{name}' already exists");
        std::fs::rename(&self.root, &target)?;
        // Cached state is keyed by path.
        let from = sync::state(&self.root);
        let moved = std::mem::take(&mut *from.lock());
        *sync::state(&target).lock() = moved;
        if parent == Self::app_dir().join("workspaces") {
            let last = Self::app_dir().join("last_workspace");
            if std::fs::read_to_string(&last).is_ok_and(|l| l.trim() == old_name) { write_atomic(&last, name.as_bytes())?; }
        } else {
            let mut s = Self::load_settings();
            let mut changed = false;
            for d in &mut s.workspace_dirs {
                if Path::new(d) == self.root { *d = target.to_string_lossy().into_owned(); changed = true; }
            }
            if changed { Self::save_settings(&s)?; }
        }
        Ok(Store { root: target })
    }

    /// The workspace as a ZIP. Without `include_secrets`: no `.env`, cookies, history, backups or
    /// secret values. With it the archive holds secrets in plain text.
    pub fn backup_zip(&self, include_secrets: bool) -> anyhow::Result<Vec<u8>> {
        let mut files = vec![];
        collect(&self.root, "", &mut files)?;
        files.sort();
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).unix_permissions(0o600);
        for rel in files.iter().filter(|f| include_secrets || !private(f)) {
            let mut data = read_in(&self.root, &self.root.join(rel))?;
            if !include_secrets { data = redact::file(rel, data)?; }
            zip.start_file(rel.as_str(), options)?;
            zip.write_all(&data)?;
        }
        if include_secrets && self.stored_id()?.is_some() {
            let values = self.vaulted()?.values()?;
            if !values.is_empty() {
                zip.start_file(SECRETS, options)?;
                zip.write_all(&serde_json::to_vec(&values)?)?;
            }
        }
        Ok(zip.finish()?.into_inner())
    }

    /// Unpacks a backup into `into`, which must be absent or empty. Nothing is left behind on failure.
    pub fn restore_zip(bytes: &[u8], into: &Path) -> anyhow::Result<()> {
        anyhow::ensure!(!into.exists() || std::fs::read_dir(into)?.next().is_none(), "{} is not empty", into.display());
        let parent = into.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        std::fs::create_dir_all(parent)?;
        let staging = parent.join(format!(".restoring-{}", uuid::Uuid::new_v4().simple()));
        let result = unpack(bytes, &staging).and_then(|secrets| {
            if into.exists() { std::fs::remove_dir(into)?; }
            std::fs::rename(&staging, into)?;
            let store = Store { root: into.to_owned() };
            // A copy gets its own identity, so that it cannot reach the values of the original.
            // An unreadable file stays as it is; the folder still gets its own record of values.
            if let Ok(mut meta) = read_or_peek::<Meta>(into, "workspace.json") {
                meta.id = new_id();
                write_json(&store.meta_path(), &meta)?;
            }
            if !secrets.is_empty() { store.vaulted()?.apply(&secrets)?; }
            Ok(())
        });
        if result.is_err() { let _ = std::fs::remove_dir_all(&staging); }
        result
    }
}

type Secrets = Vec<(secrets::Slot, Option<secrets::Value>)>;

fn unpack(bytes: &[u8], staging: &Path) -> anyhow::Result<Secrets> {
    let mut zip = ZipArchive::new(Cursor::new(bytes))?;
    anyhow::ensure!(zip.len() <= MAX_ENTRIES, "the archive has too many entries");
    let (mut seen, mut total, mut secrets, mut workspace) = (HashSet::new(), 0u64, vec![], false);
    std::fs::create_dir_all(staging)?;
    for i in 0..zip.len() {
        let mut e = zip.by_index(i)?;
        let name = e.name()?.into_owned();
        anyhow::ensure!(safe_name(&name), "unsafe path in the archive: {name:?}");
        anyhow::ensure!(!e.is_symlink(), "the archive contains a link: {name:?}");
        if e.is_dir() { continue; }
        anyhow::ensure!(seen.insert(name.to_lowercase()), "the archive lists {name:?} twice");
        let mut data = vec![];
        (&mut e).take(MAX_FILE + 1).read_to_end(&mut data)?;
        total += data.len() as u64;
        anyhow::ensure!(data.len() as u64 <= MAX_FILE && total <= MAX_TOTAL, "the archive is too large when unpacked");
        if name == SECRETS {
            let values: Vec<(secrets::Slot, secrets::Value)> = serde_json::from_slice(&data).map_err(|_| anyhow::anyhow!("the secrets in the archive are damaged"))?;
            secrets = values.into_iter().map(|(s, v)| (s, Some(v))).collect();
            continue;
        }
        workspace |= name.starts_with("collections/") || name.starts_with("environments/") || matches!(name.as_str(), "workspace.json" | "globals.json");
        let path = staging.join(&name);
        std::fs::create_dir_all(path.parent().unwrap_or(staging))?;
        write_atomic(&path, &data)?;
    }
    anyhow::ensure!(workspace, "this is not a Packet workspace backup");
    Ok(secrets)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test] fn outside_folders_are_listed_once() {
        let app = std::env::temp_dir().join(format!("pk-app-{}", new_id()));
        let outside = std::env::temp_dir().join(format!("pk-out-{}", new_id()));
        std::fs::create_dir_all(&outside).unwrap();
        let mut s = AppSettings::default();
        assert!(add_dir(&mut s, &app, &outside));
        assert!(!add_dir(&mut s, &app, &outside));
        assert!(!add_dir(&mut s, &app, &app.join("workspaces").join("inner")));
        s.workspace_dirs.push(app.join("gone").to_string_lossy().into_owned());
        let all = listed(&app, &s, vec!["default".into()]);
        assert_eq!(all.iter().map(|w| w.external).collect::<Vec<_>>(), [false, true]);
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test] fn old_layout_secrets_never_reach_a_plain_backup() {
        let root = std::env::temp_dir().join(format!("pk-old-zip-{}", uuid::Uuid::new_v4().simple()));
        let old = |v: &str| format!(r#"{{"id":"c","name":"C","variables":[{{"key":"t","value":"{v}","secret":true}}],"items":[]}}"#);
        std::fs::create_dir_all(root.join("collections")).unwrap();
        std::fs::create_dir_all(root.join("versions/c")).unwrap();
        std::fs::write(root.join("collections/c.json"), old("HUSH")).unwrap();
        std::fs::write(root.join("versions/c/1.json"), format!(r#"{{"label":"","collection":{}}}"#, old("HUSH"))).unwrap();
        let store = Store { root: root.clone() };
        assert!(store.backup_zip(true).is_ok());
        let mut zip = zip::ZipArchive::new(Cursor::new(store.backup_zip(false).unwrap())).unwrap();
        let names: Vec<String> = (0..zip.len()).map(|i| zip.by_index(i).unwrap().name().unwrap().into_owned()).collect();
        assert_eq!(names, ["collections/c.json", "versions/c/1.json"]);
        for n in names { assert!(!std::io::read_to_string(zip.by_name(&n).unwrap()).unwrap().contains("HUSH"), "{n}"); }
        std::fs::remove_dir_all(root).unwrap();
    }
}
