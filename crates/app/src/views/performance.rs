//! Load testing: load profile, live charts, per-request statistics and saved runs.
mod charts;
mod config;
mod export;
mod report;

use crate::{state::AppState, views::pagekit as kit, widgets::{self, Icon}};
use packet_core::{Id, Item};
use packet_engine::perf;
use eframe::egui::Ui;
use std::{path::PathBuf, sync::Arc};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

const CONFIG: &str = "performance.json";
const HISTORY: &str = "performance_history.json";
const HISTORY_CAP: usize = 30;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Config {
    pub collection: Id, pub folder: Option<Id>, pub env: String, pub profile: perf::Profile, pub users: u32, pub base_users: u32, pub duration_s: u64,
    pub data_file: String, pub distribution: perf::Distribution, pub thresholds: Vec<(String, f64)>,
}
impl Default for Config {
    fn default() -> Self { Self { collection: String::new(), folder: None, env: "@active".into(), profile: perf::Profile::RampUp, users: 20, base_users: 5, duration_s: 60, data_file: String::new(), distribution: Default::default(), thresholds: vec![("p95_ms".into(), 500.0), ("error_pct".into(), 1.0)] } }
}
impl Config {
    pub fn options(&self) -> perf::Options {
        perf::Options {
            profile: self.profile, users: self.users.max(1), base_users: self.base_users, duration_s: self.duration_s.max(1), data_file: Some(self.data_file.clone()).filter(|p| !p.is_empty()),
            requests: self.folder.clone().into_iter().collect(), thresholds: self.thresholds.clone(), distribution: self.distribution, pause: None,
        }
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Saved { pub id: Id, pub name: String, pub at_ms: i64, pub profile: perf::Profile, pub users: u32, pub report: perf::Report }

#[derive(Default)]
pub struct Live {
    pub generation: u64,
    pub name: String,
    pub samples: Vec<perf::Sample>,
    pub report: Option<perf::Report>,
    pub error: Option<String>,
    pub cancel: CancellationToken,
    pub pause: Option<watch::Sender<bool>>,
    pub running: bool,
    pub duration_s: u64,
    pub profile: perf::Profile,
    pub users: u32,
}
impl Live { pub fn paused(&self) -> bool { self.pause.as_ref().is_some_and(|p| *p.borrow()) } }

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Tab { #[default] Charts, Requests, Errors, Saved }

#[derive(Default)]
pub struct State {
    root: Option<PathBuf>,
    pub cfg: Config,
    pub live: Option<Live>,
    pub history: Vec<Saved>,
    pub tab: Tab,
    /// Up to two saved runs picked for side-by-side comparison, oldest pick first.
    pub compare: Vec<Id>,
}

impl State {
    fn sync(&mut self, app: &mut AppState) {
        if self.root.as_deref() != Some(app.store.root.as_path()) {
            if let Some(r) = &self.live { r.cancel.cancel(); }
            *self = State { root: Some(app.store.root.clone()), cfg: kit::load(app, CONFIG), history: kit::load(app, HISTORY), ..Default::default() };
        }
        if let Some(t) = app.target.take() {
            self.cfg.collection = t.collection;
            self.cfg.folder = t.folder.filter(|f| app.collection(&self.cfg.collection).is_some_and(|c| matches!(c.find(f), Some(Item::Folder(_)))));
        }
        if app.collection(&self.cfg.collection).is_none() {
            self.cfg.collection = app.ws.collections.first().map(|c| c.id.clone()).unwrap_or_default();
            self.cfg.folder = None;
        }
    }

    pub fn start(&mut self, app: &mut AppState) {
        if self.live.as_ref().is_some_and(|l| l.running) { return; }
        let Some(c) = app.collection(&self.cfg.collection).cloned() else { return app.toasts.error("Choose a collection to test") };
        let ids = kit::request_ids(&c, self.cfg.folder.as_deref());
        let missing = kit::missing_prompts(&app.engine, &kit::workspace_for(app, &self.cfg.env), &c, &ids);
        if !missing.is_empty() {
            let text = kit::prompt_refusal("A load test", &missing);
            self.live = Some(Live { generation: kit::generation(), name: c.name.clone(), error: Some(text.clone()), ..Default::default() });
            return app.toasts.error(text);
        }
        kit::save(app, CONFIG, &self.cfg);
        let generation = kit::generation();
        let cancel = CancellationToken::new();
        let (pause, paused) = watch::channel(false);
        let mut options = self.cfg.options();
        options.pause = Some(paused);
        self.live = Some(Live { generation, name: c.name.clone(), cancel: cancel.clone(), pause: Some(pause), running: true, duration_s: options.duration_s, profile: options.profile, users: options.users, ..Default::default() });
        self.tab = Tab::Charts;
        let engine = app.engine.clone();
        let ws = Arc::new(kit::workspace_for(app, &self.cfg.env));
        let bg = app.bg.clone();
        app.bg.handle.spawn(async move {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let forward = async {
                while let Some(sample) = rx.recv().await {
                    bg.apply(move |app| if let Some(l) = app.performance.live.as_mut().filter(|l| l.generation == generation) { l.samples.push(sample); });
                }
            };
            let (result, ()) = tokio::join!(perf::run(engine, ws, c, options, tx, cancel), forward);
            bg.apply(move |app| finished(app, generation, result.map_err(|e| format!("{e:#}"))));
        });
    }

    pub fn toggle_pause(&mut self) { if let Some(p) = self.live.as_ref().and_then(|l| l.pause.as_ref()) { p.send_modify(|v| *v = !*v); } }
    pub fn stop(&mut self) { if let Some(l) = &self.live { l.cancel.cancel(); } }

    pub fn save_history(&self, app: &mut AppState) { kit::save(app, HISTORY, &self.history); }
}

fn finished(app: &mut AppState, generation: u64, result: Result<perf::Report, String>) {
    let secrets = kit::secrets(app);
    let Some(l) = app.performance.live.as_mut().filter(|l| l.generation == generation) else { return };
    l.running = false;
    match result {
        Err(e) => l.error = Some(e),
        Ok(mut report) => {
            for r in &mut report.requests {
                r.error_kinds = std::mem::take(&mut r.error_kinds).into_iter().map(|(mut k, v)| { kit::redact(&mut k, &secrets); (k, v) }).collect();
            }
            l.report = Some(report.clone());
            let saved = Saved { id: packet_core::new_id(), name: l.name.clone(), at_ms: chrono::Utc::now().timestamp_millis(), profile: l.profile, users: l.users, report };
            app.performance.history.insert(0, saved);
            app.performance.history.truncate(HISTORY_CAP);
            let history = std::mem::take(&mut app.performance.history);
            kit::save(app, HISTORY, &history);
            app.performance.history = history;
        }
    }
}

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    let mut s = std::mem::take(&mut app.performance);
    s.sync(app);
    kit::header(ui, "Performance", "Load test a collection with virtual users on this machine", |ui| config::actions(ui, app, &mut s));
    if app.ws.collections.is_empty() {
        if kit::empty_action(ui, Icon::Perf, "Nothing to test yet", "Create or import a collection, then load it with virtual users.", "Import a collection") { app.actions.push(crate::state::Action::Import); }
    } else {
        let width = if ui.available_width() > 1000.0 { 320.0 } else { 292.0 };
        kit::split(ui, &mut (&mut s, &mut *app), width, |ui, (s, app)| config::ui(ui, app, s), |ui, (s, app)| {
            widgets::tabs(ui, &mut s.tab, &[(Tab::Charts, "Charts", String::new()), (Tab::Requests, "Requests", String::new()), (Tab::Errors, "Errors", String::new()), (Tab::Saved, "Saved runs", if s.history.is_empty() { String::new() } else { s.history.len().to_string() })]);
            report::ui(ui, app, s);
        });
    }
    app.performance = s;
}

pub fn demo(app: &mut AppState) { config::demo(app) }
