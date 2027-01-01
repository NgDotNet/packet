//! The folder layout: model <-> files. Both directions list files in the same order (collection,
//! its environments, then items depth first) so loading can record what it read for each node.
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use serde_json::{Map, Value};
use crate::model::*;
use super::{Problem, files::*, secrets, slim, yaml};

pub const COLLECTION: &str = "collection.yaml";
pub const FOLDER: &str = "folder.yaml";
/// Folders nested deeper than this are kept inside their parent's file; paths have a length limit.
const INLINE_DEPTH: usize = 16;
/// Never equal to a real hash: marks a file that must be rewritten, or never silently overwritten.
pub const SENTINEL: Hash = [0; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind { Collection, Folder, Request, Env }
impl Kind {
    pub fn is_dir(self) -> bool { matches!(self, Self::Collection | Self::Folder) }
    pub fn meta(self) -> &'static str { if self == Self::Collection { COLLECTION } else { FOLDER } }
}

pub struct Node { pub kind: Kind, pub id: String, pub name: String, pub parent: Option<usize>, pub value: Value, /** a folder that holds its items in its own file */ pub inline: bool }
/// Folders on disk below this depth are reported and left alone.
const MAX_DEPTH: usize = 64;

/// A child's place in `order`: its id, or more when siblings share one (hand-copied files).
fn order(items: &[Item]) -> Value {
    let mut count: HashMap<&str, u32> = HashMap::new();
    for i in items { *count.entry(i.id()).or_default() += 1; }
    Value::Array(items.iter().map(|i| if count[i.id()] == 1 { Value::String(i.id().into()) } else {
        serde_json::json!({ "id": i.id(), "name": i.name(), "folder": matches!(i, Item::Folder(_)) })
    }).collect())
}
fn composite(id: &str, name: &str, folder: bool) -> String { format!("{id}\0{name}\0{folder}") }
fn ids<'a>(it: impl Iterator<Item = &'a str>) -> Value { Value::Array(it.map(|s| Value::String(s.into())).collect()) }
fn with_order(mut o: Map<String, Value>, key: &str, v: Value) -> Value {
    if v.as_array().is_some_and(|a| !a.is_empty()) { o.insert(key.into(), v); }
    Value::Object(o)
}

/// `c` must already be stripped of secrets. `real` lists folders that already have files of their own.
pub fn nodes(mut c: Collection, real: &HashSet<String>) -> Vec<Node> {
    let items = std::mem::take(&mut c.items);
    let envs = std::mem::take(&mut c.environments);
    let value = with_order(slim::collection(&c), "order", order(&items));
    let value = match value { Value::Object(o) => with_order(o, "environment_order", ids(envs.iter().map(|e| e.id.as_str()))), v => v };
    let mut out = vec![Node { kind: Kind::Collection, id: c.id, name: c.name, parent: None, value, inline: false }];
    out.extend(envs.into_iter().map(|e| env_node(e, Some(0))));
    item_nodes(items, 0, 1, real, &mut out);
    out
}
pub fn env_node(e: Environment, parent: Option<usize>) -> Node {
    let value = Value::Object(slim::environment(&e));
    Node { kind: Kind::Env, id: e.id, name: e.name, parent, value, inline: false }
}
fn item_nodes(items: Vec<Item>, parent: usize, depth: usize, real: &HashSet<String>, out: &mut Vec<Node>) {
    for i in items {
        match i {
            Item::Request(r) => {
                let value = Value::Object(slim::request(&r));
                out.push(Node { kind: Kind::Request, id: r.id, name: r.name, parent: Some(parent), value, inline: false });
            }
            Item::Folder(mut f) => {
                let inline = depth >= INLINE_DEPTH && !real.contains(&f.id);
                let children = if inline { vec![] } else { std::mem::take(&mut f.items) };
                let value = with_order(slim::folder(&f), "order", order(&children));
                out.push(Node { kind: Kind::Folder, id: f.id, name: f.name, parent: Some(parent), value, inline });
                let me = out.len() - 1;
                item_nodes(children, me, depth + 1, real, out);
            }
        }
    }
}

/// What was on disk for one node.
pub struct Found { pub kind: Kind, pub id: String, pub inline: bool, pub rel: PathBuf, pub disk: Option<Hash>, pub stamp: Stamp, /** rewrite at the next save */ pub dirty: bool }

pub struct Loader<'a> { pub root: &'a Path, pub problems: Vec<Problem>, /** files looked at and left alone */ pub ignored: HashMap<PathBuf, Stamp> }

struct Doc { value: Value, disk: Hash, stamp: Stamp }

impl<'a> Loader<'a> {
    pub fn new(root: &'a Path) -> Self { Self { root, problems: vec![], ignored: HashMap::new() } }
    fn problem(&mut self, rel: &Path, message: impl Into<String>) {
        self.ignored.insert(rel.to_owned(), stamp(&self.root.join(rel)));
        self.problems.push(Problem { path: rel.to_owned(), message: message.into() });
    }
    fn doc(&mut self, rel: &Path) -> Option<Doc> {
        let path = self.root.join(rel);
        let stamp = stamp(&path);
        let read = read_in(self.root, &path).map_err(anyhow::Error::from).and_then(|b| {
            let text = std::str::from_utf8(&b)?;
            anyhow::ensure!(!text.trim().is_empty(), "the file is empty");
            Ok((yaml::load(text)?, hash(&b)))
        });
        match read {
            Ok((value, disk)) => Some(Doc { value, disk, stamp }),
            Err(e) => { self.problem(rel, format!("not loaded: {e}")); None }
        }
    }
    /// A mapping with `id` and `name`; `None` for anything else, reported when it looks like ours.
    fn item<T: serde::de::DeserializeOwned>(&mut self, rel: &Path, d: &Doc) -> Option<T> {
        let text = |k| d.value.get(k).is_some_and(Value::is_string);
        if !(text("id") && text("name")) {
            if ["id", "method", "url", "variables"].iter().any(|k| d.value.get(k).is_some()) { self.problem(rel, "not loaded: `id` and `name` are required"); }
            else { self.ignored.insert(rel.to_owned(), d.stamp); }
            return None;
        }
        match slim::parse::<T>(&d.value) { Ok(x) => Some(x), Err(e) => { self.problem(rel, format!("not loaded: {e}")); None } }
    }
    /// Sub-folders and `.yaml` files of a directory, sorted; links are not followed.
    pub fn list(&self, rel: &Path) -> (Vec<String>, Vec<String>) {
        let (mut dirs, mut files) = (vec![], vec![]);
        if guard(self.root, &self.root.join(rel)).is_err() { return (dirs, files); }
        for e in std::fs::read_dir(self.root.join(rel)).into_iter().flatten().flatten() {
            let (Ok(kind), Ok(name)) = (e.file_type(), e.file_name().into_string()) else { continue };
            if name.starts_with('.') { continue; }
            if kind.is_dir() { if name != "node_modules" { dirs.push(name); } }
            else if kind.is_file() && name.ends_with(".yaml") { files.push(name); }
        }
        dirs.sort();
        files.sort();
        (dirs, files)
    }

    /// Links are never followed; say so where one stands in for something Packet would read.
    pub fn report_links(&mut self, rel: &Path) {
        if let Err(e) = guard(self.root, &self.root.join(rel)) { return self.problem(rel, e.to_string()); }
        for e in std::fs::read_dir(self.root.join(rel)).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if e.file_type().is_ok_and(|t| t.is_symlink()) && !name.starts_with('.') && (name.ends_with(".yaml") || e.path().is_dir()) {
                self.problem(&rel.join(name), "not loaded: it is a link, and Packet does not follow links");
            }
        }
    }

    pub fn environments(&mut self, dir: &Path) -> Vec<(Environment, Found)> {
        let mut out = vec![];
        self.report_links(dir);
        for f in self.list(dir).1 {
            let rel = dir.join(f);
            let Some(d) = self.doc(&rel) else { continue };
            let Some(e) = self.item::<Environment>(&rel, &d) else { continue };
            let dirty = secrets::has_plain(&e.variables);
            out.push((e, Found { kind: Kind::Env, id: String::new(), inline: false, rel, disk: Some(d.disk), stamp: d.stamp, dirty }));
        }
        for (e, f) in &mut out { f.id = e.id.clone(); }
        out.sort_by_cached_key(|(e, f)| (e.name.to_lowercase(), f.rel.clone()));
        out
    }

    /// `None` when `dir` is not a collection or its own file cannot be read.
    pub fn collection(&mut self, dir: &Path) -> Option<(Collection, Vec<Found>)> {
        let rel = dir.join(COLLECTION);
        if self.root.join(&rel).symlink_metadata().is_err() {
            let (dirs, files) = self.list(dir);
            if !files.is_empty() || dirs.iter().any(|d| self.root.join(dir).join(d).join(FOLDER).is_file()) { self.problem(&rel, "collection.yaml is missing; the folder is not loaded"); }
            return None;
        }
        let d = self.doc(&rel)?;
        let mut c: Collection = self.item(&rel, &d)?;
        let dirty = secrets::has_plain(&c.variables);
        let dirty = dirty || secrets::has_token(&c.auth) || secrets::has_connection_secrets(&c);
        let mut found = vec![Found { kind: Kind::Collection, id: c.id.clone(), inline: false, rel, disk: Some(d.disk), stamp: d.stamp, dirty }];

        let mut envs = self.environments(&dir.join("environments"));
        let mut place = positions(&d.value, "environment_order");
        envs.sort_by_cached_key(|(e, _)| next_position(&mut place, &e.id));
        for (e, f) in envs { c.environments.push(e); found.push(f); }

        let (items, inner) = self.items(dir, &d.value, true, 1);
        c.items = items;
        found.extend(inner);
        Some((c, found))
    }

    /// Marks everything under a folder that is not loaded, so that it does not count as new.
    fn skip(&mut self, dir: &Path) {
        let mut dirs = vec![dir.to_owned()];
        while let Some(d) = dirs.pop() {
            let (sub, files) = self.list(&d);
            dirs.extend(sub.into_iter().map(|s| d.join(s)));
            for f in files { let rel = d.join(f); let s = stamp(&self.root.join(&rel)); self.ignored.insert(rel, s); }
        }
    }

    fn items(&mut self, dir: &Path, parent: &Value, top: bool, depth: usize) -> (Vec<Item>, Vec<Found>) {
        self.report_links(dir);
        let (dirs, files) = self.list(dir);
        let mut children: Vec<(Item, Vec<Found>, String)> = vec![];
        for name in dirs {
            if top && name == "environments" { continue; }
            if depth > MAX_DEPTH {
                self.problem(&dir.join(&name), "not loaded: folders are nested too deeply");
                self.skip(&dir.join(&name));
                continue;
            }
            if let Some((f, found)) = self.folder(&dir.join(&name), depth) { children.push((Item::Folder(f), found, name)); }
        }
        for name in files {
            if name == FOLDER || (top && name == COLLECTION) { continue; }
            let rel = dir.join(&name);
            let Some(d) = self.doc(&rel) else { continue };
            let Some(r) = self.item::<Request>(&rel, &d) else { continue };
            let dirty = secrets::has_plain(&r.variables) || secrets::has_token(&r.auth);
            let id = r.id.clone();
            children.push((Item::Request(Box::new(r)), vec![Found { kind: Kind::Request, id, inline: false, rel, disk: Some(d.disk), stamp: d.stamp, dirty }], name));
        }
        children.sort_by_cached_key(|(i, _, file)| (i.name().to_lowercase(), file.clone()));
        let mut place = positions(parent, "order");
        children.sort_by_cached_key(|(i, ..)| {
            let exact = next_position(&mut place, &composite(i.id(), i.name(), matches!(i, Item::Folder(_))));
            if exact == usize::MAX { next_position(&mut place, i.id()) } else { exact }
        });
        let (mut items, mut found) = (vec![], vec![]);
        for (i, f, _) in children { items.push(i); found.extend(f); }
        (items, found)
    }

    fn folder(&mut self, dir: &Path, depth: usize) -> Option<(Folder, Vec<Found>)> {
        let rel = dir.join(FOLDER);
        let exists = self.root.join(&rel).symlink_metadata().is_ok();
        let doc = if exists { self.doc(&rel) } else { None };
        let parsed = doc.as_ref().and_then(|d| self.item::<Folder>(&rel, d));
        let synthetic = parsed.is_none();
        let mut f = parsed.unwrap_or_else(|| Folder {
            id: format!("dir-{}", hex::encode(&hash(dir.to_string_lossy().as_bytes())[..16])),
            name: dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), ..Default::default()
        });
        let mut dirty = secrets::has_plain(&f.variables) || secrets::has_token(&f.auth);
        let (mut items, found) = self.items(dir, doc.as_ref().map_or(&Value::Null, |d| &d.value), false, depth + 1);
        if synthetic && found.is_empty() { return None; }
        let inline = !f.items.is_empty() && items.is_empty();
        dirty |= !f.items.is_empty() && !items.is_empty();
        f.items.append(&mut items);
        let (disk, stamp) = match &doc {
            Some(d) if !synthetic => (Some(d.disk), d.stamp),
            _ if exists => (Some(SENTINEL), stamp(&self.root.join(&rel))),
            _ => (None, Stamp::default()),
        };
        let mut out = vec![Found { kind: Kind::Folder, id: f.id.clone(), inline, rel, disk, stamp, dirty }];
        out.extend(found);
        Some((f, out))
    }
}

fn positions(v: &Value, key: &str) -> HashMap<String, VecDeque<usize>> {
    let mut out: HashMap<String, VecDeque<usize>> = HashMap::new();
    for (i, id) in v.get(key).and_then(Value::as_array).into_iter().flatten().enumerate() {
        let text = |k| id.get(k).and_then(Value::as_str);
        let key = id.as_str().map(str::to_owned).or_else(|| Some(composite(text("id")?, text("name")?, id.get("folder")?.as_bool()?)));
        if let Some(key) = key { out.entry(key).or_default().push_back(i); }
    }
    out
}
/// Repeated ids take successive places; ids the parent does not list go last.
fn next_position(p: &mut HashMap<String, VecDeque<usize>>, id: &str) -> usize { p.get_mut(id).and_then(VecDeque::pop_front).unwrap_or(usize::MAX) }
