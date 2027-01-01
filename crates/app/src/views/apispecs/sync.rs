//! Keeping collections in step with the OpenAPI document they came from. Nothing is applied without a review.
//! The last applied document and the collection as it was before the last apply are kept in `<workspace>/sync/`.
use crate::{state::{AppState, TabKind, workspace::Clash}, views::monitors::consent, widgets::confirm::Confirm};
use packet_convert::sync::{self, Kind, SyncPlan, Summary};
use packet_core::{store::write_atomic, *};
use packet_engine::fetch;
use std::{collections::{HashMap, HashSet}, path::PathBuf};
use tokio_util::sync::CancellationToken;

pub struct Review {
    pub collection: Id,
    pub plan: SyncPlan,
    pub choices: HashMap<String, bool>,
    pub preserve: bool,
    new_text: String,
    old_text: Option<String>,
    /// The collection the plan was made for.
    seen: String,
    /// What each change would leave behind, for the current `preserve`.
    results: HashMap<String, Vec<String>>,
}
impl Review {
    pub fn accepted(&self, change: &sync::Change) -> bool { self.choices.get(&change.id).copied().unwrap_or(change.accept && (self.preserve || !change.discards_unpreserved)) }
    pub fn all(&mut self, value: bool) { self.choices = self.plan.changes.iter().map(|c| (c.id.clone(), value)).collect(); }
    /// The "after" lines, honouring "keep my values".
    pub fn after(&mut self, c: &Collection, i: usize) -> Vec<String> {
        let (change, preserve, plan) = (&self.plan.changes[i], self.preserve, &self.plan);
        if change.kind != Kind::Changed { return change.after.clone(); }
        self.results.entry(change.id.clone()).or_insert_with(|| plan.result_lines(c, &change.id, preserve).unwrap_or_else(|| change.after.clone())).clone()
    }
    pub fn forget_results(&mut self) { self.results.clear(); }
}

#[derive(Default)]
pub struct State {
    root: Option<PathBuf>,
    pub selected: Id,
    /// Link form.
    pub source: String,
    last_check: HashMap<Id, i64>,
    /// Collections whose document changed since it was last applied.
    pub found: HashSet<Id>,
    pub checking: HashSet<Id>,
    pub errors: HashMap<Id, String>,
    pub review: Option<Review>,
    pub done: Option<(Id, Summary)>,
}

impl State {
    pub fn follow(&mut self, root: &std::path::Path) {
        if self.root.as_deref() != Some(root) { *self = State { root: Some(root.to_owned()), ..Default::default() }; }
    }
}

fn dir(app: &AppState) -> PathBuf { app.store.root.join("sync") }
fn safe(id: &str) -> String { id.chars().filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_').collect() }
fn baseline(app: &AppState, id: &str) -> PathBuf { dir(app).join(format!("{}.spec", safe(id))) }
fn snapshot(app: &AppState, id: &str) -> PathBuf { dir(app).join("previous").join(format!("{}.json", safe(id))) }

pub fn can_undo(app: &AppState, id: &str) -> bool { snapshot(app, id).exists() }

#[derive(serde::Serialize, serde::Deserialize)]
struct Previous { collection: Collection, spec: Option<String> }

/// Every list of variables in a collection, by a stable owner key.
fn variables(c: &mut Collection) -> Vec<(String, &mut Vec<Variable>)> {
    fn walk<'a>(items: &'a mut [Item], out: &mut Vec<(String, &'a mut Vec<Variable>)>) {
        for i in items {
            match i {
                Item::Request(r) => out.push((r.id.clone(), &mut r.variables)),
                Item::Folder(f) => { out.push((f.id.clone(), &mut f.variables)); walk(&mut f.items, out); }
            }
        }
    }
    let mut out = vec![(String::new(), &mut c.variables)];
    for e in &mut c.environments { out.push((e.id.clone(), &mut e.variables)); }
    walk(&mut c.items, &mut out);
    out
}

/// Snapshots are plain files, so secret values are left out of them.
fn without_secrets(mut c: Collection) -> Collection {
    for (_, list) in variables(&mut c) { for v in list.iter_mut().filter(|v| v.secret) { v.value.clear(); v.initial.clear(); } }
    c
}

fn take_secrets(into: &mut Collection, from: &Collection) {
    let mut from = from.clone();
    let mut known = HashMap::new();
    for (owner, list) in variables(&mut from) { for v in list.iter().filter(|v| v.secret) { known.insert((owner.clone(), v.key.clone()), (v.value.clone(), v.initial.clone())); } }
    for (owner, list) in variables(into) {
        for v in list.iter_mut().filter(|v| v.secret) {
            if let Some((value, initial)) = known.get(&(owner.clone(), v.key.clone())) { (v.value, v.initial) = (value.clone(), initial.clone()); }
        }
    }
}

/// Every change the sync makes starts here: nothing is written into a read-only folder, or over an
/// outside change that still waits for the user's decision.
fn writable(app: &mut AppState, collection: &str) -> Result<(), String> {
    if app.refuse_read_only() { return Err("this workspace is open read-only".into()); }
    app.sync_outside();
    let waiting = app.files.blocked.collection(collection) || app.files.clashes.iter().any(|x| match x {
        Clash::Collection { id, .. } => id == collection,
        Clash::Tab { tab, .. } => app.tabs.iter().any(|t| t.id == *tab && match &t.kind { TabKind::Request(r) => r.collection.as_deref() == Some(collection), TabKind::Container(c) => c.collection == collection, _ => false }),
        _ => false,
    });
    if waiting { return Err("an outside change to this collection is waiting for your decision".into()); }
    Ok(())
}

/// Saves `c` through the usual guarded save; a refused write leaves the open collection as it was.
fn store(app: &mut AppState, c: Collection) -> Result<(), String> {
    let id = c.id.clone();
    let Some(at) = app.ws.collections.iter().position(|x| x.id == id) else { return Err("the collection no longer exists".into()) };
    let old = std::mem::replace(&mut app.ws.collections[at], c);
    if !app.try_save_collection(&id) {
        if let Some(slot) = app.ws.collections.iter_mut().find(|x| x.id == id) { *slot = old; }
        return Err("the collection could not be saved".into());
    }
    app.collection_changed(&id);
    Ok(())
}

/// Links a collection. `applied` is the document it currently reflects, if known.
pub fn link(app: &mut AppState, collection: &str, source: &str, applied: Option<&str>) -> bool {
    if let Err(e) = writable(app, collection) { app.toasts.error(format!("Not linked: {e}")); return false; }
    let Some(mut c) = app.collection(collection).cloned() else { return false };
    let source = source.trim();
    if source.is_empty() { app.toasts.error("Enter a file path or a web address"); return false; }
    let poll = c.spec.as_ref().map_or(0, |l| l.poll_minutes);
    c.spec = Some(SpecLink { source: source.to_owned(), poll_minutes: poll, preserve_values: true, applied_hash: applied.map(sync::hash).unwrap_or_default() });
    let chosen = c.spec.clone().expect("set above");
    if let Err(e) = store(app, c) { app.toasts.error(format!("Not linked: {e}")); return false; }
    let kept = match applied {
        Some(text) => write_atomic(&baseline(app, collection), text.as_bytes()),
        None => { let _ = std::fs::remove_file(baseline(app, collection)); Ok(()) }
    };
    if let Err(e) = kept { app.toasts.error(format!("The applied document was not saved: {e:#}")); }
    agree(app, collection, &chosen);
    app.apispecs.sync.selected = collection.to_owned();
    app.apispecs.sync.found.remove(collection);
    true
}

/// Asks whether to link a freshly imported collection to the document it came from.
pub fn offer_link(app: &mut AppState, collection: Id, source: String, text: String) {
    let Some(name) = app.collection(&collection).map(|c| c.name.clone()) else { return };
    app.confirm = Some(Confirm::new("Keep it in sync with the specification?", format!("\u{201c}{name}\u{201d} can be linked to {source}. Changes to the document are then offered for review; nothing is applied on its own."), "Link", move |app| {
        if link(app, &collection, &source, Some(&text)) { app.toasts.success("Linked. Review changes under API Specs, Sync."); }
    }));
}

/// Like `offer_link` for a document still to be read: it becomes the applied baseline when linked.
pub fn offer_link_source(app: &mut AppState, collection: Id, source: String) {
    let Some(name) = app.collection(&collection).map(|c| c.name.clone()) else { return };
    app.confirm = Some(Confirm::new("Keep it in sync with the specification?", format!("\u{201c}{name}\u{201d} can be linked to {source}. Changes to the document are then offered for review; nothing is applied on its own."), "Link", move |app| {
        if !link(app, &collection, &source, None) { return; }
        let Some(spec) = app.collection(&collection).and_then(|c| c.spec.clone()) else { return };
        app.toasts.success("Linked. Review changes under API Specs, Sync.");
        fetch_text(app, spec, true, move |app, result| match result {
            Ok(Some(text)) => { link(app, &collection, &source, Some(&text)); }
            Ok(None) => {}
            Err(e) => { app.apispecs.sync.errors.insert(collection, e); }
        });
    }));
}

pub fn unlink(app: &mut AppState, collection: &str) {
    let Some(name) = app.collection(collection).map(|c| c.name.clone()) else { return };
    let id = collection.to_owned();
    app.confirm = Some(Confirm::new("Unlink specification?", format!("\u{201c}{name}\u{201d} keeps all its requests. It is only no longer compared with the document."), "Unlink", move |app| unlink_now(app, &id)).danger());
}

pub fn unlink_now(app: &mut AppState, collection: &str) {
    if let Err(e) = writable(app, collection) { return app.toasts.error(format!("Not unlinked: {e}")); }
    let Some(mut c) = app.collection(collection).cloned() else { return };
    c.spec = None;
    match store(app, c) {
        Err(e) => app.toasts.error(format!("Not unlinked: {e}")),
        Ok(()) => {
            let _ = std::fs::remove_file(baseline(app, collection));
            let s = &mut app.apispecs.sync;
            s.found.remove(collection);
            s.errors.remove(collection);
            s.review = None;
        }
    }
}

pub fn set_poll(app: &mut AppState, collection: &str, minutes: u32) {
    if let Err(e) = writable(app, collection) { return app.toasts.error(format!("Not saved: {e}")); }
    let Some(mut c) = app.collection(collection).cloned() else { return };
    let Some(l) = &mut c.spec else { return };
    l.poll_minutes = minutes;
    let chosen = l.clone();
    match store(app, c) {
        Err(e) => app.toasts.error(format!("Not saved: {e}")),
        Ok(()) => agree(app, collection, &chosen),
    }
}

/// The user chose this source and interval on this computer.
fn agree(app: &mut AppState, collection: &str, link: &SpecLink) {
    let mut monitors = std::mem::take(&mut app.monitors);
    monitors.consent.agree(app, consent::spec_key(collection, link));
    app.monitors = monitors;
}

/// Switches on the timed check that came with the workspace.
pub fn enable_polling(app: &mut AppState, collection: &str) {
    if let Some(link) = app.collection(collection).and_then(|c| c.spec.clone()) { agree(app, collection, &link); }
}

/// A timed check is configured but not agreed to here.
pub fn polling_paused(app: &mut AppState, collection: &str) -> bool {
    let Some(link) = app.collection(collection).and_then(|c| c.spec.clone()).filter(|l| l.poll_minutes > 0) else { return false };
    let mut monitors = std::mem::take(&mut app.monitors);
    monitors.consent.follow(app);
    let paused = !monitors.consent.allows(&consent::spec_key(collection, &link));
    app.monitors = monitors;
    paused
}

/// The document's text if it is not the applied one (`always`: in any case).
fn fetch_text(app: &AppState, link: SpecLink, always: bool, then: impl FnOnce(&mut AppState, Result<Option<String>, String>) + Send + 'static) {
    let link = SpecLink { applied_hash: if always { String::new() } else { link.applied_hash.clone() }, ..link };
    let (engine, root) = (app.engine.clone(), app.store.root.clone());
    app.bg.spawn(async move {
        let base = root.clone();
        (root, fetch::changed_spec(&engine, &link, &base, CancellationToken::new()).await.map_err(|e| format!("{e:#}")))
    }, move |app, (root, result)| if app.store.root == root { then(app, result) });
}

/// "Check now": fetches the document and opens the review.
pub fn check(app: &mut AppState, collection: &str) {
    let Some(link) = app.collection(collection).and_then(|c| c.spec.clone()) else { return };
    let s = &mut app.apispecs.sync;
    s.follow(&app.store.root);
    if !s.checking.insert(collection.to_owned()) { return; }
    s.errors.remove(collection);
    s.done = None;
    s.last_check.insert(collection.to_owned(), now());
    let id = collection.to_owned();
    fetch_text(app, link, true, move |app, result| {
        app.apispecs.sync.checking.remove(&id);
        match result {
            Err(e) => { app.apispecs.sync.errors.insert(id, e); }
            Ok(text) => open_review(app, &id, text.unwrap_or_default()),
        }
    });
}

fn now() -> i64 { chrono::Utc::now().timestamp_millis() }

/// Called every few seconds while the app runs. Only flags changes.
pub fn poll(app: &mut AppState) {
    app.apispecs.sync.follow(&app.store.root);
    let now = now();
    let ids: Vec<Id> = app.ws.collections.iter().map(|c| c.id.clone()).collect();
    let allowed: HashSet<Id> = ids.into_iter().filter(|id| !polling_paused(app, id)).collect();
    let due: Vec<(Id, SpecLink)> = app.ws.collections.iter().filter_map(|c| {
        let link = c.spec.as_ref().filter(|_| allowed.contains(&c.id))?;
        let s = &app.apispecs.sync;
        (!s.checking.contains(&c.id) && fetch::due(link, s.last_check.get(&c.id).copied(), now)).then(|| (c.id.clone(), link.clone()))
    }).collect();
    for (id, link) in due {
        app.apispecs.sync.checking.insert(id.clone());
        app.apispecs.sync.last_check.insert(id.clone(), now);
        fetch_text(app, link, false, move |app, result| {
            app.apispecs.sync.checking.remove(&id);
            match result {
                Err(e) => { app.apispecs.sync.errors.insert(id, e); }
                Ok(None) => { app.apispecs.sync.errors.remove(&id); app.apispecs.sync.found.remove(&id); }
                Ok(Some(_)) => {
                    app.apispecs.sync.errors.remove(&id);
                    if app.apispecs.sync.found.insert(id.clone()) {
                        let name = app.collection(&id).map(|c| c.name.clone()).unwrap_or_default();
                        app.toasts.success(format!("The specification of {name} changed. Review it under API Specs, Sync."));
                    }
                }
            }
        });
    }
}

pub fn open_review(app: &mut AppState, collection: &str, new_text: String) {
    let Some(c) = app.collection(collection) else { return };
    let old_text = std::fs::read_to_string(baseline(app, collection)).ok();
    match sync::diff(old_text.as_deref(), &new_text, c) {
        Err(e) => { app.apispecs.sync.errors.insert(collection.to_owned(), format!("{e:#}")); }
        Ok(plan) => {
            let preserve = c.spec.as_ref().is_none_or(|l| l.preserve_values);
            let seen = serde_json::to_string(c).unwrap_or_default();
            app.apispecs.sync.review = Some(Review { collection: collection.to_owned(), plan, choices: Default::default(), preserve, new_text, old_text, seen, results: Default::default() });
        }
    }
}

pub fn apply(app: &mut AppState) {
    let Some(id) = app.apispecs.sync.review.as_ref().map(|r| r.collection.clone()) else { return };
    if let Err(e) = writable(app, &id) { return app.toasts.error(format!("Nothing applied: {e}")); }
    let Some(mut r) = app.apispecs.sync.review.take() else { return };
    let Some(current) = app.collection(&id).cloned() else { return };
    if serde_json::to_string(&current).unwrap_or_default() != r.seen {
        app.toasts.error("The collection changed since this review was made. Look through the new list.");
        return open_review(app, &id, r.new_text);
    }
    let previous = Previous { collection: without_secrets(current.clone()), spec: r.old_text.clone() };
    let saved = serde_json::to_vec_pretty(&previous).map_err(anyhow::Error::from).and_then(|b| write_atomic(&snapshot(app, &id), &b));
    if let Err(e) = saved {
        app.apispecs.sync.review = Some(r);
        return app.toasts.error(format!("Nothing applied: the previous version could not be saved ({e:#})"));
    }
    let mut next = current;
    if let Some(l) = &mut next.spec { l.preserve_values = r.preserve; }
    let summary = sync::apply(&mut next, &r.plan, &r.choices, r.preserve);
    if let Err(e) = store(app, next) {
        app.toasts.error(format!("Nothing applied: {e}"));
        r.results.clear();
        app.apispecs.sync.review = Some(r);
        return;
    }
    if let Err(e) = write_atomic(&baseline(app, &id), r.new_text.as_bytes()) { app.toasts.error(format!("The applied document was not saved: {e:#}")); }
    app.apispecs.sync.found.remove(&id);
    app.apispecs.sync.done = Some((id, summary));
}

pub fn ask_undo(app: &mut AppState, collection: &str) {
    let id = collection.to_owned();
    app.confirm = Some(Confirm::new("Undo the last sync?", "The collection goes back to how it was just before the last apply. Edits made since then are lost.", "Undo sync", move |app| undo(app, &id)).danger());
}

pub fn undo(app: &mut AppState, collection: &str) {
    if let Err(e) = writable(app, collection) { return app.toasts.error(format!("Not undone: {e}")); }
    let path = snapshot(app, collection);
    let previous: Result<Previous, String> = std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()));
    let mut previous = match previous { Ok(p) => p, Err(e) => return app.toasts.error(format!("The previous version cannot be read: {e}")) };
    if let Some(current) = app.collection(collection) { take_secrets(&mut previous.collection, current); }
    if let Err(e) = store(app, previous.collection) { return app.toasts.error(format!("Not undone: {e}")); }
    let restored = match &previous.spec {
        Some(text) => write_atomic(&baseline(app, collection), text.as_bytes()),
        None => { let _ = std::fs::remove_file(baseline(app, collection)); Ok(()) }
    };
    if let Err(e) = restored { app.toasts.error(format!("The previous document was not restored: {e:#}")); }
    let _ = std::fs::remove_file(path);
    app.apispecs.sync.done = None;
    app.apispecs.sync.review = None;
    app.toasts.success("The collection is back to how it was before the sync");
}
