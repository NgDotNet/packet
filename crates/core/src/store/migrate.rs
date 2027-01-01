//! From one JSON file per collection to the folder layout. New files are complete before the old one
//! moves to `backup/`, so an interruption at any point leaves at least one whole copy; running again
//! finishes the job.
use std::path::{Path, PathBuf};
use serde::de::DeserializeOwned;
use crate::model::*;
use super::{FORMAT, LOCK, Local, Meta, Problem, Store, files::*, json_bytes, layout::*, id_in, now_ms, read_or_peek, write_in, records::*, secrets, sync::{self, State}, write_atomic, write_json};

fn backup(root: &Path, stamp: i64, path: &Path, keep_original: bool) -> anyhow::Result<()> {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let mut to = root.join("backup").join(stamp.to_string()).join(rel);
    guard(root, &to)?;
    while to.exists() { to.set_extension("again.json"); }
    std::fs::create_dir_all(to.parent().unwrap_or(root))?;
    if keep_original { write_atomic(&to, &std::fs::read(path)?)?; } else { std::fs::rename(path, to)?; }
    Ok(())
}

/// A file written by Packet before the folder layout: string `id` and `name`, and a `items` or
/// `variables` list. Anything else (a `package.json`, say) is not ours and stays where it is.
/// Damaged files stay too, and are reported.
fn old<T: DeserializeOwned>(root: &Path, st: &mut State, path: &Path, list: &str) -> Option<T> {
    let parsed = read_in(root, path).map_err(anyhow::Error::from).and_then(|b| Ok(serde_json::from_slice::<serde_json::Value>(&b)?)).and_then(|v| {
        if !ours(&v, list) { return Ok(None); }
        Ok(Some(serde_json::from_value(v)?))
    });
    parsed.unwrap_or_else(|e| {
        let rel = path.strip_prefix(root).unwrap_or(path).to_owned();
        eprintln!("packet: skipping {}: {e}", path.display());
        st.problems.push(Problem { path: rel, message: format!("not migrated: {e}") });
        None
    })
}
fn ours(v: &serde_json::Value, list: &str) -> bool {
    let text = |k: &str| v.get(k).is_some_and(serde_json::Value::is_string);
    text("id") && text("name") && v.get(list).is_some_and(serde_json::Value::is_array)
}
fn list_of(dir: &str) -> &'static str { if dir == "collections" { "items" } else { "variables" } }

fn skipped(root: &Path, st: &mut State, path: &Path) {
    let rel = path.strip_prefix(root).unwrap_or(path).to_owned();
    st.problems.push(Problem { path: rel, message: "its id already exists in the new layout, so it was not converted; the file is in backup/".into() });
}

/// The collections or environments still in the old layout, for reading only.
pub(super) fn old_files<T: DeserializeOwned>(root: &Path, st: &mut State, dir: &str) -> Vec<T> {
    json_files(root, &root.join(dir)).into_iter().filter_map(|p| old(root, st, &p, list_of(dir))).collect()
}

/// Ids already present in the new layout.
fn existing(root: &Path, dir: &str) -> std::collections::HashSet<String> {
    let loader = Loader::new(root);
    let (dirs, files) = loader.list(Path::new(dir));
    let paths: Vec<PathBuf> = if dir == "collections" { dirs.into_iter().map(|d| Path::new(dir).join(d).join(COLLECTION)).collect() } else { files.into_iter().map(|f| Path::new(dir).join(f)).collect() };
    paths.into_iter().filter_map(|p| id_in(root, &p)).collect()
}

impl Store {
    pub(super) fn migrate(&self, st: &mut State) -> anyhow::Result<()> {
        let root = &self.root;
        let stamp = now_ms();
        let staging = root.join(".migrating");
        // Whatever an interrupted run left here is incomplete; its source is still in place.
        guard(root, &staging)?;
        if staging.is_dir() { std::fs::remove_dir_all(&staging)?; }

        let collections = json_files(root, &root.join("collections"));
        if !collections.is_empty() {
            let mut have = existing(root, "collections");
            for path in collections {
                let Some(c) = old::<Collection>(root, st, &path, "items") else { continue };
                if have.insert(c.id.clone()) { self.migrate_collection(&staging, c)?; }
                else { skipped(root, st, &path); }
                backup(root, stamp, &path, false)?;
            }
            let _ = std::fs::remove_dir_all(&staging);
        }
        let environments = json_files(root, &root.join("environments"));
        if !environments.is_empty() {
            let mut have = existing(root, "environments");
            for path in environments {
                let Some(e) = old::<Environment>(root, st, &path, "variables") else { continue };
                if !have.insert(e.id.clone()) { skipped(root, st, &path); }
                else {
                    let mut vars = e.variables.clone();
                    self.seal(&mut Default::default(), vec![(format!("env:{}", e.id), &mut vars)])?;
                    let mut shown = e.clone();
                    secrets::strip(&mut shown.variables);
                    sync::apply(root, &mut State::default(), &format!("e:{}", e.id), vec![env_node(shown, None)], false, |_| Ok(()))?;
                }
                backup(root, stamp, &path, false)?;
            }
        }

        // An unreadable workspace.json is reported by the caller and never written over.
        if !read_or_peek::<Meta>(root, "workspace.json").is_ok_and(|m| m.format < FORMAT) { return Ok(()); }
        self.scrub(st, stamp)?;
        let mut meta: Meta = read_or_peek(root, "workspace.json")?;
        meta.format = FORMAT;
        write_in(root, "workspace.json", &json_bytes(&meta)?)
    }

    /// Writes the whole folder aside, then moves it into place in one step.
    fn migrate_collection(&self, staging: &Path, c: Collection) -> anyhow::Result<()> {
        let mut full = c.clone();
        secrets::with_secrets(&mut full, |l| self.seal(&mut Default::default(), l))?;
        let mut shown = c;
        secrets::strip_collection(&mut shown);
        let work = staging.join(uuid::Uuid::new_v4().simple().to_string());
        std::fs::create_dir_all(work.join("collections"))?;
        sync::apply(&work, &mut State::default(), "c:new", nodes(shown, &Default::default()), false, |_| Ok(()))?;
        let built = std::fs::read_dir(work.join("collections"))?.flatten().next().ok_or_else(|| anyhow::anyhow!("migration produced nothing"))?.path();
        let name = built.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut target = self.root.join("collections").join(&name);
        for k in 2.. {
            if target.symlink_metadata().is_err() { break; }
            target = self.root.join("collections").join(format!("{name}-{k}"));
        }
        std::fs::rename(built, target)?;
        Ok(())
    }

    /// Clears secret values out of files written before they were encrypted.
    fn scrub(&self, st: &mut State, stamp: i64) -> anyhow::Result<()> {
        let path = self.root.join("globals.json");
        if is_file(&path) && let Some(mut g) = old_quiet::<Vec<Variable>>(&path) && secrets::has_plain(&g) {
            self.seal(&mut Default::default(), vec![("globals".into(), &mut g)])?;
            secrets::strip(&mut g);
            backup(&self.root, stamp, &path, true)?;
            write_atomic(&path, &json_bytes(&g)?)?;
        }
        let versions = std::fs::read_dir(self.root.join("versions")).into_iter().flatten().flatten().flat_map(|d| json_files(&self.root, &d.path()));
        for path in versions {
            let Some(ts) = path.file_stem().and_then(|s| s.to_str()).map(str::to_owned) else { continue };
            let Some(mut v) = old_quiet::<VersionFile>(&path) else { continue };
            if !secrets::collection_has_plain(&mut v.collection) { continue; }
            secrets::with_secrets(&mut v.collection, |l| self.seal_copy(&format!("ver:{ts}"), l))?;
            secrets::strip_collection(&mut v.collection);
            backup(&self.root, stamp, &path, true)?;
            write_json(&path, &v)?;
        }
        for path in json_files(&self.root, &self.root.join("trash")) {
            let Some(mut t) = old_quiet::<TrashFile>(&path) else {
                st.problems.push(Problem { path: path.strip_prefix(&self.root).unwrap_or(&path).to_owned(), message: "not a readable trash item".into() });
                continue;
            };
            let changed = match t.kind.as_str() {
                "collection" => {
                    let Ok(mut c) = serde_json::from_value::<Collection>(t.data.clone()) else { continue };
                    let plain = secrets::collection_has_plain(&mut c);
                    if plain {
                        secrets::with_secrets(&mut c, |l| self.seal(&mut Default::default(), l))?;
                        secrets::strip_collection(&mut c);
                        t.data = serde_json::to_value(c)?;
                    }
                    plain
                }
                "environment" => {
                    let Ok(mut e) = serde_json::from_value::<Environment>(t.data.clone()) else { continue };
                    let plain = secrets::has_plain(&e.variables);
                    if plain {
                        let owner = format!("env:{}", e.id);
                        self.seal(&mut Default::default(), vec![(owner, &mut e.variables)])?;
                        secrets::strip(&mut e.variables);
                        t.data = serde_json::to_value(e)?;
                    }
                    plain
                }
                _ => false,
            };
            if !changed { continue; }
            backup(&self.root, stamp, &path, true)?;
            write_json(&path, &t)?;
        }
        Ok(())
    }
}

fn old_quiet<T: DeserializeOwned>(path: &Path) -> Option<T> { serde_json::from_slice(&std::fs::read(path).ok()?).ok() }

/// What [`Store::undo_migration`] did; paths are relative to the workspace.
#[derive(Debug, Default)]
pub struct Undone { pub restored: Vec<PathBuf>, pub moved_aside: Vec<PathBuf> }

fn files_below(dir: &Path, rel: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir.join(rel)).into_iter().flatten().flatten() {
        let child = rel.join(e.file_name());
        if e.file_type().is_ok_and(|t| t.is_dir()) { files_below(dir, &child, out); } else { out.push(child); }
    }
}

impl Store {
    /// True when [`Store::open`] would rewrite files of an older Packet. Callers ask the user first.
    pub fn needs_conversion(root: &Path) -> bool {
        let read = |p: &Path| read_in(root, p).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
        let old = |dir: &str| json_files(root, &root.join(dir)).iter().any(|p| read(p).is_some_and(|v| ours(&v, list_of(dir))));
        if old("collections") || old("environments") { return true; }
        if read(&root.join("workspace.json")).and_then(|v| v.get("format")?.as_u64()).is_some_and(|f| f >= 2) { return false; }
        // Old globals, versions and trash are rewritten only where they hold secret values.
        fn secret(v: &serde_json::Value) -> bool {
            match v {
                serde_json::Value::Object(o) => {
                    let filled = |k: &str| o.get(k).and_then(|x| x.as_str()).is_some_and(|x| !x.is_empty());
                    o.get("secret") == Some(&true.into()) && (filled("value") || filled("initial")) || o.values().any(secret)
                }
                serde_json::Value::Array(a) => a.iter().any(secret),
                _ => false,
            }
        }
        let mut rest = vec![root.join("globals.json")];
        rest.extend(json_files(root, &root.join("trash")));
        for d in std::fs::read_dir(root.join("versions")).into_iter().flatten().flatten() { rest.extend(json_files(root, &d.path())); }
        rest.iter().any(|p| read(p).is_some_and(|v| secret(&v)))
    }

    /// The way back to the old one-JSON-file layout. Every original found in `backup/` is copied back,
    /// and the converted folders and environment files with the same ids are moved to
    /// `backup/undone-<ms>/`. Nothing is deleted. Edits made after the migration are only in those moved
    /// folders, and secret values return to how the originals held them (in plain text). The next
    /// [`Store::open`] migrates again; use an older Packet, or [`Store::open_read_only`], to avoid that.
    pub fn undo_migration(root: &Path) -> anyhow::Result<Undone> {
        let _lock = lock(root, LOCK)?;
        let mut stamps: Vec<i64> = std::fs::read_dir(root.join("backup")).into_iter().flatten().flatten()
            .filter_map(|e| e.file_name().to_str()?.parse().ok()).collect();
        stamps.sort();
        // For each file the copy to bring back: the newest collection or environment, but the first
        // (still unscrubbed) copy of anything rewritten in place.
        let mut originals = std::collections::BTreeMap::<PathBuf, PathBuf>::new();
        for ts in stamps {
            let from = root.join("backup").join(ts.to_string());
            let mut found = vec![];
            files_below(&from, Path::new(""), &mut found);
            for rel in found.into_iter().filter(|r| r.extension().is_some_and(|x| x == "json") && !r.to_string_lossy().ends_with("again.json")) {
                let whole = rel.parent().is_some_and(|p| p == Path::new("collections") || p == Path::new("environments"));
                if whole || !originals.contains_key(&rel) { originals.insert(rel, from.clone()); }
            }
        }
        anyhow::ensure!(!originals.is_empty(), "there is nothing to restore in {}", root.join("backup").display());
        let ids = |dir: &str| -> std::collections::HashSet<String> {
            originals.iter().filter(|(rel, _)| rel.parent() == Some(Path::new(dir))).filter_map(|(rel, from)| {
                Some(serde_json::from_slice::<serde_json::Value>(&std::fs::read(from.join(rel)).ok()?).ok()?.get("id")?.as_str()?.to_owned())
            }).collect()
        };
        let (collections, environments) = (ids("collections"), ids("environments"));
        let aside = PathBuf::from("backup").join(format!("undone-{}", now_ms()));
        let mut done = Undone::default();
        let move_aside = |rel: &Path, done: &mut Undone| -> anyhow::Result<()> {
            let to = root.join(&aside).join(rel);
            std::fs::create_dir_all(to.parent().unwrap_or(root))?;
            std::fs::rename(root.join(rel), to)?;
            done.moved_aside.push(rel.to_owned());
            Ok(())
        };
        let (dirs, _) = Loader::new(root).list(Path::new("collections"));
        for d in dirs {
            let dir = Path::new("collections").join(d);
            if id_in(root, &dir.join(COLLECTION)).is_some_and(|id| collections.contains(&id)) { move_aside(&dir, &mut done)?; }
        }
        for f in Loader::new(root).list(Path::new("environments")).1 {
            let rel = Path::new("environments").join(f);
            if id_in(root, &rel).is_some_and(|id| environments.contains(&id)) { move_aside(&rel, &mut done)?; }
        }
        for (rel, from) in &originals {
            let target = root.join(rel);
            let top = rel.components().next().map(|c| c.as_os_str().to_owned()).unwrap_or_default();
            // Versions and trash items removed since then stay removed.
            if !target.exists() && (top == "versions" || top == "trash") { continue; }
            guard(root, &target)?;
            let data = read_in(root, &from.join(rel))?;
            if target.exists() {
                if std::fs::read(&target)? == data { continue; }
                move_aside(rel, &mut done)?;
            }
            write_atomic(&target, &data)?;
            done.restored.push(rel.clone());
        }
        // A later migration has to clear these secrets again. Older versions look for the choice of
        // environment in workspace.json.
        if let Ok(mut meta) = read_or_peek::<Meta>(root, "workspace.json") {
            meta.format = 0;
            if let Ok(local) = read_or_peek::<Local>(root, "local.json") { (meta.active_env, meta.collection_envs) = (local.active_env, local.collection_envs); }
            write_in(root, "workspace.json", &json_bytes(&meta)?)?;
            if is_file(&root.join("local.json")) { move_aside(Path::new("local.json"), &mut done)?; }
        }
        *sync::state(root).lock() = State::default();
        Ok(done)
    }
}
