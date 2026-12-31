//! Collection runner: pick and order requests, run them with data, inspect and compare results.
mod config;
mod results;

use crate::{state::AppState, views::pagekit as kit, widgets::{self, Icon}};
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
    /// Per collection/folder: request order and ticks.
    pub order: IndexMap<String, Vec<(Id, bool)>>,
}
impl Default for Config {
    fn default() -> Self { Self { collection: String::new(), folder: None, env: "@active".into(), iterations: 1, delay_ms: 0, data_file: String::new(), stop_on_failure: false, persist_variables: true, save_responses: true, use_cookies: true, save_cookies: true, order: Default::default() } }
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
}
impl Run { pub fn paused(&self) -> bool { self.pause.as_ref().is_some_and(|p| *p.borrow()) } }

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Tab { #[default] Results, History }
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Filter { #[default] All, Failed, Passed, Skipped }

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

    pub fn start(&mut self, app: &mut AppState) {
        let Some(c) = app.collection(&self.cfg.collection).cloned() else { return app.toasts.error("Choose a collection to run") };
        let picks = self.picks(app);
        let requests: Vec<Id> = picks.iter().filter(|p| p.1).map(|p| p.0.clone()).collect();
        if requests.is_empty() { return app.toasts.error("Tick at least one request"); }
        if let Some(r) = &self.run { if r.running { return; } }
        kit::save(app, CONFIG, &self.cfg);
        let generation = kit::generation();
        let cancel = CancellationToken::new();
        let (pause, paused) = watch::channel(false);
        let options = runner::Options {
            iterations: self.cfg.iterations.max(1), delay_ms: self.cfg.delay_ms, data_file: Some(self.cfg.data_file.clone()).filter(|p| !p.is_empty()), requests,
            stop_on_failure: self.cfg.stop_on_failure, persist_variables: self.cfg.persist_variables, save_responses: self.cfg.save_responses, use_cookies: self.cfg.use_cookies, pause: Some(paused),
        };
        self.run = Some(Run { generation, collection: c.id.clone(), cancel: cancel.clone(), pause: Some(pause), running: true, ..Default::default() });
        self.tab = Tab::Results;
        self.selected = None;
        self.body = None;
        let engine = app.engine.clone();
        let ws = Arc::new(kit::workspace_for(app, &self.cfg.env));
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
    let env = app.runner.cfg.env.clone();
    let save_cookies = app.runner.cfg.save_cookies && app.runner.cfg.use_cookies;
    let Some(run) = &mut app.runner.run else { return };
    run.running = false;
    run.report = Some(report.clone());
    let collection = run.collection.clone();
    let last = run.steps.iter().rev().find(|s| !s.result.skipped).map(|s| s.result.scopes.clone());
    if persist && let Some(scopes) = last { keep_variables(app, &env, &collection, &scopes); }
    if save_cookies && app.persist { app.save_cookies(); }
    let mut stored = report;
    kit::redact_report(&mut stored, &secrets);
    app.runner.history.insert(0, Saved { id: packet_core::new_id(), collection, report: stored });
    app.runner.history.truncate(HISTORY_CAP);
    let history = std::mem::take(&mut app.runner.history);
    kit::save(app, HISTORY, &history);
    app.runner.history = history;
}

/// Writes variables that the run changed back to the workspace.
fn keep_variables(app: &mut AppState, env: &str, collection: &str, scopes: &packet_core::vars::Scopes) {
    let env_id = match env { "@active" => app.ws.active_env.clone(), "" => None, x => Some(x.to_owned()) };
    let changed = |vars: &[packet_core::Variable], new: &Map| -> Vec<(String, String)> {
        new.iter().filter(|(k, v)| vars.iter().find(|x| &&x.key == k).map(|x| &x.value) != Some(*v)).map(|(k, v)| (k.clone(), v.clone())).collect()
    };
    if let Some(id) = env_id && let Some(e) = app.ws.environments.iter().find(|e| e.id == id) {
        for (k, v) in changed(&e.variables, &scopes.environment) { app.set_variable(Some(&id), &k, &v); }
    }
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
