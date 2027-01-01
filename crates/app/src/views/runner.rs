//! Collection runner: pick and order requests, run them with data, inspect and compare results.
mod config;
mod detail;
mod options;
mod results;

use crate::{state::AppState, views::{pagekit as kit, prompts::Pending}, widgets::{self, Icon}};
use packet_core::{Id, Item, vars::Map};
use packet_engine::{SendResult, runner};
use eframe::egui::Ui;
use indexmap::IndexMap;
use std::{path::PathBuf, sync::Arc};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

const CONFIG: &str = "runner.json";
const HISTORY: &str = "runner_history.json";
const HISTORY_CAP: usize = 40;
/// Steps beyond this keep their status but drop the response body.
const BODIES: usize = 1000;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Config {
    pub collection: Id, pub folder: Option<Id>, pub env: String, pub iterations: u32, pub delay_ms: u64, pub data_file: String,
    pub stop_on_failure: bool, pub persist_variables: bool, pub save_responses: bool, pub use_cookies: bool, pub save_cookies: bool,
    pub tags_include: Vec<String>, pub tags_exclude: Vec<String>, pub report_details: bool,
    /// Of the collection's own environments: `@active`, empty for none, or an id.
    pub collection_env: String,
    /// Per collection/folder: request order and ticks.
    pub order: IndexMap<String, Vec<(Id, bool)>>,
}
impl Default for Config {
    fn default() -> Self { Self { collection: String::new(), folder: None, env: "@active".into(), iterations: 1, delay_ms: 0, data_file: String::new(), stop_on_failure: false, persist_variables: true, save_responses: true, use_cookies: true, save_cookies: true, tags_include: vec![], tags_exclude: vec![], report_details: false, collection_env: "@active".into(), order: Default::default() } }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Saved { pub id: Id, pub collection: Id, pub report: runner::Report }

pub struct StepView { pub iteration: u32, pub name: String, pub result: Box<SendResult> }

#[derive(Default)]
pub struct Run {
    pub generation: u64,
    pub collection: Id,
    pub total: usize,
    pub steps: Vec<StepView>,
    pub report: Option<runner::Report>,
    pub error: Option<String>,
    pub cancel: CancellationToken,
    pub pause: Option<watch::Sender<bool>>,
    pub running: bool,
    /// Environments the run used, to write changed variables back to them.
    pub env_id: Option<Id>, pub collection_env: Option<Id>, pub env_before: Map,
}
impl Run { pub fn paused(&self) -> bool { self.pause.as_ref().is_some_and(|p| *p.borrow()) } }

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Tab { #[default] Results, History }
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Filter { #[default] All, Failed, Passed, Skipped }
#[derive(Clone, Copy, PartialEq, Default)]
pub enum View { #[default] Body, Request, Response }

#[derive(Default)]
pub struct State {
    root: Option<PathBuf>,
    pub cfg: Config,
    pub history: Vec<Saved>,
    pub run: Option<Run>,
    pub preview: Option<(String, Result<Arc<Vec<Map>>, String>)>,
    pub tab: Tab,
    pub filter: Filter,
    pub selected: Option<usize>,
    pub shown_history: Option<Id>,
    pub body: Option<(usize, Arc<String>)>,
    pub view: View,
}

impl State {
    fn sync(&mut self, app: &mut AppState) {
        if self.root.as_deref() != Some(app.store.root.as_path()) {
            if let Some(r) = &self.run { r.cancel.cancel(); }
            *self = State { root: Some(app.store.root.clone()), cfg: kit::load(app, CONFIG), history: kit::load(app, HISTORY), ..Default::default() };
        }
        if let Some(t) = app.target.take() {
            self.cfg.collection = t.collection;
            self.cfg.folder = t.folder.filter(|f| app.collection(&self.cfg.collection).is_some_and(|c| matches!(c.find(f), Some(Item::Folder(_)))));
            self.tab = Tab::Results;
        }
        if app.collection(&self.cfg.collection).is_none() {
            self.cfg.collection = app.ws.collections.first().map(|c| c.id.clone()).unwrap_or_default();
            self.cfg.folder = None;
        }
    }

    fn order_key(&self) -> String { format!("{}/{}", self.cfg.collection, self.cfg.folder.as_deref().unwrap_or("")) }

    /// Requests in scope with the saved order and ticks applied; new ones go last.
    pub fn picks(&self, app: &AppState) -> Vec<(Id, bool)> {
        let Some(c) = app.collection(&self.cfg.collection) else { return vec![] };
        fn leaves(items: &[Item], out: &mut Vec<Id>) {
            for i in items { match i { Item::Request(r) => out.push(r.id.clone()), Item::Folder(f) => leaves(&f.items, out) } }
        }
        let mut all = vec![];
        match self.cfg.folder.as_deref().and_then(|f| c.find(f)) {
            Some(Item::Folder(f)) => leaves(&f.items, &mut all),
            _ => leaves(&c.items, &mut all),
        }
        let mut out: Vec<(Id, bool)> = self.cfg.order.get(&self.order_key()).into_iter().flatten().filter(|(id, _)| all.contains(id)).cloned().collect();
        let new: Vec<(Id, bool)> = all.into_iter().filter(|id| !out.iter().any(|(x, _)| x == id)).map(|id| (id, true)).collect();
        out.extend(new);
        out
    }
    pub fn set_picks(&mut self, picks: Vec<(Id, bool)>) { let k = self.order_key(); self.cfg.order.insert(k, picks); }

    /// Reloads the data preview when the path changes.
    pub fn refresh_preview(&mut self, app: &mut AppState) {
        let path = self.cfg.data_file.clone();
        if path.is_empty() { self.preview = None; return; }
        if self.preview.as_ref().is_some_and(|p| p.0 == path) { return; }
        self.preview = Some((path.clone(), Err("Reading…".into())));
        app.bg.blocking(move || { let r = runner::load_data(&path).map(Arc::new).map_err(|e| format!("{e:#}")); (path, r) }, |app, (path, r)| {
            if app.runner.preview.as_ref().is_some_and(|p| p.0 == path) { app.runner.preview = Some((path, r)); }
        });
    }

    pub fn start(&mut self, app: &mut AppState) { self.start_with(app, Default::default()) }

    /// Starts the run, first asking for any `{{?Label}}` that `prompts` does not answer.
    pub fn start_with(&mut self, app: &mut AppState, prompts: Map) {
        let Some(c) = app.collection(&self.cfg.collection).cloned() else { return app.toasts.error("Choose a collection to run") };
        if !self.picks(app).iter().any(|p| p.1) { return app.toasts.error("Tick at least one request"); }
        let requests = self.planned(app);
        if requests.is_empty() { return app.toasts.error("No ticked request matches the chosen tags"); }
        if let Some(r) = &self.run { if r.running { return; } }
        let ws = self.run_workspace(app);
        let missing: Vec<String> = kit::missing_prompts(&app.engine, &ws, &c, &requests).into_iter().filter(|l| !prompts.contains_key(l)).collect();
        if !missing.is_empty() {
            app.ask_for(Pending::Run, missing);
            return;
        }
        kit::save(app, CONFIG, &self.cfg);
        let generation = kit::generation();
        let cancel = CancellationToken::new();
        let (pause, paused) = watch::channel(false);
        let options = runner::Options {
            iterations: self.cfg.iterations.max(1), delay_ms: self.cfg.delay_ms, data_file: Some(self.cfg.data_file.clone()).filter(|p| !p.is_empty()), requests,
            stop_on_failure: self.cfg.stop_on_failure, persist_variables: self.cfg.persist_variables, save_responses: self.cfg.save_responses, use_cookies: self.cfg.use_cookies, pause: Some(paused), report_details: self.cfg.report_details, prompts,
            ..Default::default()
        };
        let env_before = packet_engine::scopes_for(&ws, Some(&c)).environment;
        self.run = Some(Run { generation, collection: c.id.clone(), cancel: cancel.clone(), pause: Some(pause), running: true, env_id: ws.active_env.clone(), collection_env: ws.collection_envs.get(&c.id).cloned(), env_before, ..Default::default() });
        self.tab = Tab::Results;
        self.selected = None;
        self.body = None;
        let engine = app.engine.clone();
        let ws = Arc::new(ws);
        let bg = app.bg.clone();
        app.bg.handle.spawn(async move {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let forward = async {
                while let Some(ev) = rx.recv().await { bg.apply(move |app| on_event(app, generation, ev)); }
            };
            let (result, ()) = tokio::join!(runner::run(engine, ws, c, options, tx, cancel), forward);
            if let Err(e) = result {
                let e = format!("{e:#}");
                bg.apply(move |app| if let Some(r) = app.runner.run.as_mut().filter(|r| r.generation == generation) { r.running = false; r.error = Some(e); });
            }
        });
    }

    pub fn toggle_pause(&mut self) { if let Some(p) = self.run.as_ref().and_then(|r| r.pause.as_ref()) { p.send_modify(|v| *v = !*v); } }
    pub fn stop(&mut self) { if let Some(r) = &self.run { r.cancel.cancel(); } }
}

fn on_event(app: &mut AppState, generation: u64, event: runner::Event) {
    if app.runner.run.as_ref().is_none_or(|r| r.generation != generation) { return; }
    match event {
        runner::Event::Started { total } => if let Some(r) = &mut app.runner.run { r.total = total; },
        runner::Event::Step { iteration, name, mut result, .. } => {
            for e in std::mem::take(&mut result.console) { app.log(e); }
            if let Some(r) = &mut app.runner.run {
                if r.steps.len() >= BODIES && let Some(resp) = &mut result.response { resp.body = Vec::new(); }
                r.steps.push(StepView { iteration, name, result });
            }
        }
        runner::Event::Finished(report) => finished(app, report),
    }
}

fn finished(app: &mut AppState, report: runner::Report) {
    let secrets = kit::secrets(app);
    let persist = app.runner.cfg.persist_variables;
    let save_cookies = app.runner.cfg.save_cookies && app.runner.cfg.use_cookies;
    let Some(run) = &mut app.runner.run else { return };
    run.running = false;
    run.report = Some(report.clone());
    let collection = run.collection.clone();
    let last = run.steps.iter().rev().find(|s| !s.result.skipped).map(|s| s.result.scopes.clone());
    let used = (run.env_id.clone(), run.collection_env.clone(), std::mem::take(&mut run.env_before));
    if persist && let Some(scopes) = last { keep_variables(app, used, &collection, &scopes); }
    if save_cookies && app.persist { app.save_cookies(); }
    let mut stored = report;
    kit::redact_report(&mut stored, &secrets);
    app.runner.history.insert(0, Saved { id: packet_core::new_id(), collection, report: stored });
    app.runner.history.truncate(HISTORY_CAP);
    let history = std::mem::take(&mut app.runner.history);
    kit::save(app, HISTORY, &history);
    app.runner.history = history;
}

/// Writes variables that the run changed back to the workspace, into the environments the run used.
fn keep_variables(app: &mut AppState, (env_id, collection_env, before): (Option<Id>, Option<Id>, Map), collection: &str, scopes: &packet_core::vars::Scopes) {
    let changed = |vars: &[packet_core::Variable], new: &Map| -> Vec<(String, String)> {
        new.iter().filter(|(k, v)| vars.iter().find(|x| &&x.key == k).map(|x| &x.value) != Some(*v)).map(|(k, v)| (k.clone(), v.clone())).collect()
    };
    let chosen = (app.ws.active_env.clone(), app.ws.collection_envs.clone());
    app.ws.active_env = env_id;
    match collection_env { Some(id) => { app.ws.collection_envs.insert(collection.to_owned(), id); } None => { app.ws.collection_envs.shift_remove(collection); } }
    let wrote = packet_engine::write_environment(&mut app.ws, Some(collection), &before, &scopes.environment);
    (app.ws.active_env, app.ws.collection_envs) = chosen;
    if let Some(id) = &wrote.workspace { app.save_environment(id); }
    if wrote.collection.is_some() { app.save_collection(collection); }
    for (k, v) in changed(&app.ws.globals, &scopes.globals) { app.set_variable(None, &k, &v); }
    let Some(c) = app.collection_mut(collection) else { return };
    let diff = changed(&c.variables, &scopes.collection);
    if diff.is_empty() { return; }
    for (k, v) in diff {
        match c.variables.iter_mut().find(|x| x.key == k) {
            Some(x) => x.value = v,
            None => c.variables.push(packet_core::Variable { key: k, value: v, ..Default::default() }),
        }
    }
    app.save_collection(collection);
}

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    let mut s = std::mem::take(&mut app.runner);
    s.sync(app);
    s.refresh_preview(app);
    kit::header(ui, "Runner", "Run requests in order, with data files, tests and reports", |ui| config::actions(ui, app, &mut s));
    if app.ws.collections.is_empty() {
        if kit::empty_action(ui, Icon::Runner, "Nothing to run yet", "Create or import a collection, then run all of its requests here.", "Import a collection") { app.actions.push(crate::state::Action::Import); }
    } else {
        let width = if ui.available_width() > 1000.0 { 340.0 } else { 300.0 };
        kit::split(ui, &mut (&mut s, &mut *app), width, |ui, (s, app)| config::ui(ui, app, s), |ui, (s, app)| {
            widgets::tabs(ui, &mut s.tab, &[(Tab::Results, "Results", String::new()), (Tab::History, "History", if s.history.is_empty() { String::new() } else { s.history.len().to_string() })]);
            match s.tab { Tab::Results => results::ui(ui, app, s), Tab::History => results::history(ui, app, s) }
        });
    }
    app.runner = s;
}

pub fn demo(app: &mut AppState) { config::demo(app) }

/// Tags, report details and a run stopped by a script.
pub fn demo_tags(app: &mut AppState) {
    for (id, tags) in [("r-list", &["smoke"][..]), ("r-create", &["smoke", "write"]), ("r-pay", &["write", "payments"])] {
        if let Some(Item::Request(r)) = app.collection_mut("c-orders").and_then(|c| c.find_mut(id)) { r.tags = tags.iter().map(|t| t.to_string()).collect(); }
    }
    config::demo(app);
    let s = &mut app.runner;
    s.cfg.tags_include = vec!["smoke".into(), "write".into()];
    s.cfg.tags_exclude = vec!["payments".into()];
    s.cfg.report_details = true;
    if let Some(report) = s.run.as_mut().and_then(|r| r.report.as_mut()) {
        report.stopped_by = Some("Get order".into());
        if let Some(step) = report.steps.get_mut(11) {
            let header = |k: &str, v: &str| packet_core::KeyValue::new(k, v);
            step.detail = Some(runner::Detail { request_headers: vec![header("Accept", "application/json"), header("Authorization", "Bearer ***")], request_body: "{\"express\": true}".into(), response_headers: vec![header("content-type", "application/json")], response_body: "{\"error\": \"locked\"}".into() });
        }
    }
    s.view = View::Request;
}
