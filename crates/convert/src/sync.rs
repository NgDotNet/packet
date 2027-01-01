//! Keeping a collection in step with the OpenAPI document it came from.
//!
//! [`diff`] compares the new document with the collection (and with the last applied document, when
//! known, to tell spec changes from the user's own edits). [`apply`] carries out the accepted changes.
//! Scripts, captures, asserts, written docs, the user's examples and requests that are not from the
//! document are never touched. Save the applied document and pass it as `old_spec` next time.
mod merge;

use crate::import::{OpenApiOptions, openapi_with, templated};
use crate::util::insert_at;
use anyhow::{Result, anyhow};
use indexmap::IndexMap;
use merge::{Ctx, Field, lines};
use packet_core::*;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

const OPERATION: &str = "openapi.operation";
const OPERATION_ID: &str = "openapi.operationId";
const FIELDS: &str = "openapi.fields";

/// sha256 of a document, as kept in `SpecLink::applied_hash`.
pub fn hash(text: &str) -> String { Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect() }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Added,
    Removed,
    /// The document changed.
    Changed,
    /// The collection differs from an unchanged document; accepting resets it to the document.
    Drift,
}

#[derive(Clone, Debug)]
pub struct Change {
    /// Stable for the same collection and documents; the key for [`apply`]'s choices.
    pub id: String,
    pub kind: Kind,
    /// `GET /pets/{petId}`, or empty for collection-level changes.
    pub operation: String,
    pub request_id: Option<Id>,
    /// Request or collection name.
    pub title: String,
    /// `request`, `name`, `url`, `params`, `path_vars`, `headers`, `body`, `auth`, `docs`, `examples`, `variable`.
    pub field: String,
    /// What the collection has now, and what the document says.
    pub before: Vec<String>,
    pub after: Vec<String>,
    /// The default when no choice is given. Removals, drift and anything that would lose the user's
    /// data default to skip.
    pub accept: bool,
    /// Accepting without `preserve_values` would lose the user's data. [`apply`] then skips it unless
    /// it is chosen explicitly; a view should not show it as preselected in that mode.
    pub discards_unpreserved: bool,
    /// The user had edited what the document also changed.
    pub conflict: bool,
}

#[derive(Clone, Debug)]
enum Data {
    Add { request: Box<Request>, folders: Vec<String>, siblings: Vec<Id> },
    Remove,
    Field { field: Field, old: Option<Value>, new: Value },
    Auth { old: Option<Value>, new: Value },
    Variable { old: Option<String>, new: Box<Variable> },
}

#[derive(Clone, Debug, Default)]
pub struct SyncPlan {
    /// One entry per request and field; group by `operation` for display.
    pub changes: Vec<Change>,
    pub warnings: Vec<String>,
    pub new_hash: String,
    data: Vec<Data>,
    /// Markers to (re)write on requests recognised as coming from the document.
    marks: Vec<(Id, IndexMap<String, String>)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary { pub added: usize, pub updated: usize, pub removed: usize, pub skipped: usize }

struct Generated { collection: Collection, requests: Vec<(Vec<String>, Request)>, has_security: bool }

fn generate(spec: &str, options: &OpenApiOptions) -> Result<(Generated, Vec<String>)> {
    let doc = crate::util::parse_doc(spec)?;
    let mut imported = openapi_with("spec", spec, options)?;
    let collection = imported.collections.pop().ok_or_else(|| anyhow!("not an OpenAPI document"))?;
    let mut requests = vec![];
    collection.walk(&mut |path, item| {
        if let Item::Request(r) = item { requests.push((path.iter().map(|s| s.to_string()).collect(), (**r).clone())); }
    });
    let has_security = doc.get("security").is_some();
    Ok((Generated { collection, requests, has_security }, imported.warnings))
}

fn key(r: &Request) -> &str { r.options.get(OPERATION).map_or("", String::as_str) }

/// `GET /a/{}` for any spelling of a path parameter.
fn shape(method: &str, url: &str) -> String {
    let url = url.split(['?', '#']).next().unwrap_or_default();
    let path = if let Some((_, rest)) = url.split_once("://") { rest.find('/').map_or("", |i| &rest[i..]) }
        else if let Some(rest) = url.strip_prefix("{{") { rest.split_once("}}").map_or(url, |x| x.1) }
        else { url };
    let path = path.split('/').filter(|s| !s.is_empty()).map(|s| if s.starts_with(':') || (s.starts_with('{') && s.ends_with('}')) { "{}" } else { s }).collect::<Vec<_>>().join("/");
    format!("{} /{path}", method.to_ascii_uppercase())
}

/// Which local request stands for which operation.
struct Matching<'a> { pairs: Vec<(&'a Request, usize)>, gone: Vec<&'a Request>, unmatched: Vec<usize> }

fn matching<'a>(locals: &[&'a Request], new: &Generated, old: Option<&Generated>) -> Matching<'a> {
    let ops = &new.requests;
    let mut pairs: Vec<(&Request, usize)> = vec![];
    let mut used: HashSet<&str> = HashSet::new();
    let mut taken = vec![false; ops.len()];
    let mut pass = |fits: &dyn Fn(&Request, &Request) -> bool| {
        for (i, (_, op)) in ops.iter().enumerate() {
            if taken[i] { continue; }
            let candidates = || locals.iter().copied().filter(|l| !used.contains(l.id.as_str()) && fits(l, op));
            // Among duplicates, the one that still looks like the operation.
            let found = candidates().find(|l| shape(&l.method, &l.url) == shape(&op.method, &op.url)).or_else(|| candidates().next());
            if let Some(l) = found {
                used.insert(&l.id);
                taken[i] = true;
                pairs.push((l, i));
            }
        }
    };
    pass(&|l, op| key(l) == key(op));
    let unique = |id: &str| ops.iter().filter(|(_, o)| o.options.get(OPERATION_ID).is_some_and(|x| x == id)).count() == 1;
    pass(&|l, op| l.options.get(OPERATION_ID).is_some_and(|id| op.options.get(OPERATION_ID) == Some(id) && unique(id)));
    // Requests imported before markers existed, or written by hand against the same base URL.
    let bases: Vec<&str> = new.collection.variables.iter().filter(|v| v.key == "baseUrl" && !v.value.is_empty()).map(|v| v.value.as_str()).collect();
    let on_base = |url: &str| url.starts_with("{{baseUrl}}") || bases.iter().any(|b| url.starts_with(b));
    pass(&|l, op| key(l).is_empty() && on_base(&l.url) && shape(&l.method, &l.url) == shape(&op.method, &op.url));

    let known: HashSet<&str> = ops.iter().map(|(_, o)| key(o)).collect();
    let gone = locals.iter().copied().filter(|l| !used.contains(l.id.as_str())).filter(|l| {
        if key(l).is_empty() {
            old.is_some_and(|old| on_base(&l.url) && old.requests.iter().any(|(_, o)| !known.contains(key(o)) && shape(&o.method, &o.url) == shape(&l.method, &l.url)))
        } else {
            !known.contains(key(l))
        }
    }).collect();
    let unmatched = (0..ops.len()).filter(|i| !taken[*i]).collect();
    Matching { pairs, gone, unmatched }
}

/// [`diff_with`] using default import options.
pub fn diff(old_spec: Option<&str>, new_spec: &str, collection: &Collection) -> Result<SyncPlan> {
    diff_with(old_spec, new_spec, collection, &OpenApiOptions::default())
}

/// `options` should be those used for the original import.
pub fn diff_with(old_spec: Option<&str>, new_spec: &str, collection: &Collection, options: &OpenApiOptions) -> Result<SyncPlan> {
    let mut locals: Vec<&Request> = vec![];
    collection.walk(&mut |_, item| {
        if let Item::Request(r) = item && matches!(r.protocol, Protocol::Http) { locals.push(r); }
    });
    let mut options = options.clone();
    options.include_webhooks |= locals.iter().any(|r| key(r).starts_with("webhook:"));
    let (new, mut warnings) = generate(new_spec, &options)?;
    let old = match old_spec.map(|s| generate(s, &options)) {
        Some(Ok((g, _))) => Some(g),
        Some(Err(e)) => { warnings.push(format!("the previously applied document could not be read: {e}")); None }
        None => None,
    };
    let old = old.as_ref();
    let old_ops: HashMap<&str, &Request> = old.map(|o| o.requests.iter().map(|(_, r)| (key(r), r)).collect()).unwrap_or_default();
    let m = matching(&locals, &new, old);
    let mut plan = SyncPlan { warnings, new_hash: hash(new_spec), ..Default::default() };

    collection_changes(&mut plan, collection, &new, old);

    for &(local, i) in &m.pairs {
        let (_, op) = &new.requests[i];
        let previous = old_ops.get(key(op)).or_else(|| old_ops.get(key(local))).copied();
        let mut marks = IndexMap::new();
        for k in [OPERATION, OPERATION_ID, FIELDS] {
            if let Some(v) = op.options.get(k) { marks.insert(k.to_owned(), v.clone()); }
        }
        plan.marks.push((local.id.clone(), marks));
        for field in Field::ALL {
            let (l, n) = (field.get(local), field.get(op));
            if l == n { continue; }
            let o = previous.map(|p| field.get(p));
            let ctx = Ctx::new(local, key(op));
            let merged = merge::merge(field, &ctx, &l, o.as_ref(), &n, true);
            // Names and docs are the user's once edited; examples only ever change where the document made them.
            let offered = match field {
                Field::Name => o.as_ref().is_some_and(|o| *o == l && *o != n),
                Field::Docs => o.as_ref().map_or(local.docs.is_empty(), |o| *o != n && (*o == l || local.docs.is_empty())),
                Field::Examples => merged != l,
                _ => true,
            };
            if !offered { continue; }
            let changed = match &o {
                _ if matches!(field, Field::Examples | Field::Name | Field::Docs) => true,
                Some(o) => *o != n,
                None => merged != l,
            };
            let user_edited = o.as_ref().is_some_and(|o| *o != l) && !matches!(field, Field::Examples | Field::Docs);
            plan.changes.push(Change {
                id: format!("{}:{}", local.id, field.name()), kind: if changed { Kind::Changed } else { Kind::Drift },
                operation: key(op).to_owned(), request_id: Some(local.id.clone()), title: local.name.clone(), field: field.name().into(),
                before: lines(field, &l), after: lines(field, &n), accept: changed && !merge::discards(field, &ctx, &l, o.as_ref(), &merged), conflict: changed && user_edited,
                discards_unpreserved: merge::discards(field, &ctx, &l, o.as_ref(), &merge::merge(field, &ctx, &l, o.as_ref(), &n, false)),
            });
            plan.data.push(Data::Field { field, old: o, new: n });
        }
    }
    for i in m.unmatched {
        let (folders, op) = &new.requests[i];
        let siblings = m.pairs.iter().filter(|(_, j)| new.requests[*j].0 == *folders).map(|(l, _)| l.id.clone()).collect();
        plan.changes.push(Change {
            id: format!("add:{}", key(op)), kind: Kind::Added, operation: key(op).to_owned(), request_id: None, title: op.name.clone(), field: "request".into(),
            before: vec![], after: vec![format!("{} {}", op.method, op.url)],
            // The user deleted it if the document already had it.
            accept: !old_ops.contains_key(key(op)), conflict: false, discards_unpreserved: false,
        });
        plan.data.push(Data::Add { request: Box::new(op.clone()), folders: folders.clone(), siblings });
    }
    for local in m.gone {
        plan.changes.push(Change {
            id: format!("remove:{}", local.id), kind: Kind::Removed, operation: key(local).to_owned(), request_id: Some(local.id.clone()), title: local.name.clone(), field: "request".into(),
            before: vec![format!("{} {}", local.method, local.url)], after: vec![], accept: false, conflict: false, discards_unpreserved: false,
        });
        plan.data.push(Data::Remove);
    }
    Ok(plan)
}

fn collection_changes(plan: &mut SyncPlan, c: &Collection, new: &Generated, old: Option<&Generated>) {
    let auth = |a: &Auth| serde_json::to_value(a).unwrap_or_default();
    let (l, n) = (auth(&c.auth), auth(&new.collection.auth));
    let o = old.map(|o| auth(&o.collection.auth));
    let declared = new.has_security || old.is_some_and(|o| o.has_security);
    let changed = match &o { Some(o) => *o != n, None => l["type"] != n["type"] };
    if l != n && declared {
        let merged = merge::auth(&l, o.as_ref(), &n);
        let lost = |next: &Value| merge::discards(Field::Auth, &Ctx::none(), &l, o.as_ref(), next);
        plan.changes.push(Change {
            id: "collection:auth".into(), kind: if changed { Kind::Changed } else { Kind::Drift }, operation: String::new(), request_id: None, title: c.name.clone(), field: "auth".into(),
            before: lines(Field::Auth, &l), after: lines(Field::Auth, &n), accept: changed && !lost(&merged), conflict: changed && o.as_ref().is_some_and(|o| *o != l), discards_unpreserved: lost(&n),
        });
        plan.data.push(Data::Auth { old: o, new: n });
    }
    for v in &new.collection.variables {
        let previous = old.and_then(|o| o.collection.variables.iter().find(|x| x.key == v.key));
        let (kind, before, old_value, conflict) = match c.variables.iter().find(|x| x.key == v.key) {
            None if previous.is_some() => continue,
            None => (Kind::Changed, vec![], None, false),
            Some(local) => {
                if local.secret || v.value.is_empty() || local.value == v.value { continue; }
                let changed = previous.is_some_and(|p| p.value != v.value);
                (if changed { Kind::Changed } else { Kind::Drift }, vec![format!("{} = {}", v.key, local.value)], previous.map(|p| p.value.clone()), changed && previous.is_some_and(|p| p.value != local.value))
            }
        };
        plan.changes.push(Change {
            id: format!("collection:var:{}", v.key), kind, operation: String::new(), request_id: None, title: c.name.clone(), field: "variable".into(),
            before, after: vec![format!("{} = {}", v.key, v.value)], accept: kind == Kind::Changed, conflict,
            // only an edited value is the user's; preserving keeps it
            discards_unpreserved: conflict,
        });
        plan.data.push(Data::Variable { old: old_value, new: Box::new(v.clone()) });
    }
}

fn request_mut<'a>(c: &'a mut Collection, id: &str) -> Option<&'a mut Request> {
    match c.find_mut(id) { Some(Item::Request(r)) => Some(r), _ => None }
}

/// The folder that directly holds the request `id`.
fn folder_of<'a>(items: &'a mut [Item], id: &str) -> Option<&'a mut Folder> {
    for item in items {
        if let Item::Folder(f) = item {
            if f.items.iter().any(|i| i.id() == id) { return Some(f); }
            if let Some(found) = folder_of(&mut f.items, id) { return Some(found); }
        }
    }
    None
}

/// Carries out the chosen changes. `choices` maps change ids to accept/skip; others use `Change::accept`.
/// With `preserve_values`, edited parameter, header, body and auth values survive the update.
pub fn apply(c: &mut Collection, plan: &SyncPlan, choices: &HashMap<String, bool>, preserve_values: bool) -> Summary {
    let mut summary = Summary::default();
    let mut updated: HashSet<&str> = HashSet::new();
    for (change, data) in plan.changes.iter().zip(&plan.data) {
        let explicit = choices.get(&change.id).copied();
        if !explicit.unwrap_or(change.accept) {
            if change.kind != Kind::Drift { summary.skipped += 1; }
            continue;
        }
        match data {
            Data::Add { request, folders, siblings } => {
                let mut exists = false;
                c.walk(&mut |_, i| if let Item::Request(r) = i { exists |= key(r) == key(request); });
                if exists { continue; }
                let item = Item::Request(request.clone());
                match siblings.iter().find(|s| folder_of(&mut c.items, s).is_some()) {
                    Some(s) => { if let Some(f) = folder_of(&mut c.items, s) { f.items.push(item); } }
                    None => insert_at(&mut c.items, folders, item),
                }
                summary.added += 1;
            }
            Data::Remove => {
                if change.request_id.as_deref().is_some_and(|id| c.remove(id).is_some()) { summary.removed += 1; }
            }
            Data::Field { field, old, new } => {
                let Some(r) = change.request_id.as_deref().and_then(|id| request_mut(c, id)) else { continue };
                let current = field.get(r);
                let operation = change.operation.as_str();
                // Accepting drift means taking the document's version.
                let next = merge::merge(*field, &Ctx::new(r, operation), &current, old.as_ref(), new, preserve_values && change.kind == Kind::Changed);
                // A default never loses data, including what was edited after the plan was made.
                if explicit.is_none() && change.kind != Kind::Drift && merge::discards(*field, &Ctx::new(r, operation), &current, old.as_ref(), &next) {
                    summary.skipped += 1;
                    continue;
                }
                if next != current {
                    field.set(r, next);
                    updated.insert(change.request_id.as_deref().unwrap_or_default());
                }
            }
            Data::Auth { old, new } => {
                let current = serde_json::to_value(&c.auth).unwrap_or_default();
                let next = if preserve_values && change.kind == Kind::Changed { merge::auth(&current, old.as_ref(), new) } else { new.clone() };
                if explicit.is_none() && merge::discards(Field::Auth, &Ctx::none(), &current, old.as_ref(), &next) {
                    summary.skipped += 1;
                    continue;
                }
                if let Ok(a) = serde_json::from_value(next) { c.auth = a; }
            }
            Data::Variable { old, new } => match c.variables.iter_mut().find(|v| v.key == new.key) {
                None => c.variables.push((**new).clone()),
                Some(v) => {
                    let edited = old.as_ref().is_some_and(|o| *o != v.value);
                    if !(edited && change.kind == Kind::Changed && (preserve_values || explicit.is_none())) {
                        v.value = new.value.clone();
                        v.initial = new.initial.clone();
                    }
                }
            },
        }
    }
    // After the merges, which read the previous markers.
    for (id, marks) in &plan.marks {
        if let Some(r) = request_mut(c, id) { r.options.extend(marks.clone()); }
    }
    summary.updated = updated.len();
    if let Some(link) = &mut c.spec { link.applied_hash = plan.new_hash.clone(); }
    summary
}

impl SyncPlan {
    /// What a change would leave behind, for a preview that honours `preserve_values`.
    pub fn result_lines(&self, c: &Collection, id: &str, preserve_values: bool) -> Option<Vec<String>> {
        let at = self.changes.iter().position(|x| x.id == id)?;
        let mut only = HashMap::new();
        for x in &self.changes { only.insert(x.id.clone(), x.id == id); }
        let mut copy = c.clone();
        apply(&mut copy, self, &only, preserve_values);
        let change = &self.changes[at];
        Some(match &self.data[at] {
            Data::Field { field, .. } => lines(*field, &field.get(match copy.find(change.request_id.as_deref()?)? { Item::Request(r) => r, Item::Folder(_) => return None })),
            Data::Auth { .. } => lines(Field::Auth, &serde_json::to_value(&copy.auth).ok()?),
            Data::Variable { new, .. } => copy.variables.iter().filter(|v| v.key == new.key).map(|v| format!("{} = {}", v.key, v.value)).collect(),
            Data::Add { .. } => change.after.clone(),
            Data::Remove => vec![],
        })
    }
}

/// `{{baseUrl}}` + the templated path of an operation key such as `GET /a/{id}`.
fn path_of_key(operation: &str) -> Option<String> { operation.split_once(' ').map(|(_, p)| templated(p)) }
