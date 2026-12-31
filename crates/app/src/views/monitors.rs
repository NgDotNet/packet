//! Scheduled collection runs while the app is open.
mod view;

use crate::{state::AppState, views::pagekit as kit};
use packet_core::Id;
use packet_engine::{monitor::{self, Failure, Monitor}, runner};
use eframe::egui::Ui;
use std::{collections::HashSet, hash::{Hash, Hasher}, path::PathBuf, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

const FILE: &str = "monitors.json";
const HISTORY_CAP: usize = 50;

#[derive(Default)]
pub struct State {
    root: Option<PathBuf>,
    pub monitors: Vec<Monitor>,
    pub selected: Option<Id>,
    /// Unsaved edits of the selected monitor.
    pub draft: Option<Monitor>,
    pub running: HashSet<Id>,
    scheduler: Option<(CancellationToken, u64)>,
    pub shown_run: usize,
}

impl State {
    fn sync(&mut self, app: &mut AppState) {
        if self.root.as_deref() != Some(app.store.root.as_path()) {
            if let Some((c, _)) = self.scheduler.take() { c.cancel(); }
            *self = State { root: Some(app.store.root.clone()), monitors: kit::load(app, FILE), ..Default::default() };
        }
        if let Some(t) = app.target.take() {
            match self.monitors.iter().find(|m| m.collection == t.collection) {
                Some(m) => { self.selected = Some(m.id.clone()); self.draft = None; }
                None => self.new_draft(app, Some(t.collection)),
            }
        }
    }

    pub fn save(&self, app: &mut AppState) { kit::save(app, FILE, &self.monitors); }

    pub fn new_draft(&mut self, app: &AppState, collection: Option<Id>) {
        let collection = collection.or_else(|| app.ws.collections.first().map(|c| c.id.clone())).unwrap_or_default();
        let name = app.collection(&collection).map_or_else(|| "New monitor".into(), |c| format!("{} monitor", c.name));
        let m = Monitor { id: packet_core::new_id(), name, collection, environment: app.ws.active_env.clone(), every_minutes: 15, enabled: true, retry_delay_s: 10, ..Default::default() };
        self.selected = Some(m.id.clone());
        self.draft = Some(m);
    }

    /// Validates and stores the draft.
    pub fn commit(&mut self, app: &mut AppState) -> Result<(), String> {
        let Some(mut d) = self.draft.clone() else { return Ok(()) };
        if d.name.trim().is_empty() { return Err("Give the monitor a name.".into()); }
        if app.collection(&d.collection).is_none() { return Err("Choose a collection.".into()); }
        if !d.cron.trim().is_empty() { packet_engine::cron::Cron::parse(&d.cron).map_err(|e| format!("{e:#}"))?; }
        match self.monitors.iter_mut().find(|m| m.id == d.id) {
            Some(m) => { d.history = std::mem::take(&mut m.history); *m = d; }
            None => self.monitors.push(d),
        }
        self.draft = None;
        self.save(app);
        self.reschedule(app);
        Ok(())
    }

    pub fn remove(&mut self, app: &mut AppState, id: &str) {
        self.monitors.retain(|m| m.id != id);
        self.selected = None;
        self.draft = None;
        self.save(app);
        self.reschedule(app);
    }

    /// Changes whenever something the scheduler was given changes.
    fn fingerprint(&self, app: &AppState) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let mut json = |v: serde_json::Result<String>| v.unwrap_or_default().hash(&mut h);
        for m in self.monitors.iter().filter(|m| m.enabled) {
            json(serde_json::to_string(&Monitor { history: vec![], ..m.clone() }));
            json(serde_json::to_string(&app.collection(&m.collection)));
        }
        json(serde_json::to_string(&app.ws.environments));
        json(serde_json::to_string(&app.ws.globals));
        h.finish()
    }

    pub fn reschedule(&mut self, app: &mut AppState) {
        let fingerprint = self.fingerprint(app);
        if self.scheduler.as_ref().is_some_and(|s| s.1 == fingerprint) { return; }
        if let Some((c, _)) = self.scheduler.take() { c.cancel(); }
        if !self.monitors.iter().any(|m| m.enabled) { return; }
        let cancel = CancellationToken::new();
        self.scheduler = Some((cancel.clone(), fingerprint));
        let (engine, ws, list) = (app.engine.clone(), Arc::new(app.ws.clone()), self.monitors.clone());
        let bg = app.bg.clone();
        app.bg.handle.spawn(async move {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(Id, runner::Report)>();
            let (atx, mut arx) = tokio::sync::mpsc::unbounded_channel::<Failure>();
            let schedule = monitor::schedule_with_alerts(engine, ws, list, tx, Some(atx), cancel.clone());
            let forward = async {
                loop {
                    let stop = cancel.clone();
                    tokio::select! {
                        biased;
                        Some(f) = arx.recv() => bg.apply(move |app| if !stop.is_cancelled() { alert(app, &f) }),
                        Some((id, report)) = rx.recv() => bg.apply(move |app| if !stop.is_cancelled() { record(app, &id, report) }),
                        else => break,
                    }
                }
            };
            tokio::join!(schedule, forward);
        });
    }

    pub fn run_now(&mut self, app: &mut AppState, id: &str) {
        let Some(m) = self.monitors.iter().find(|m| m.id == id).cloned() else { return };
        let Some(c) = app.collection(&m.collection).cloned() else { return app.toasts.error("The monitored collection no longer exists") };
        if !self.running.insert(m.id.clone()) { return; }
        let mut ws = app.ws.clone();
        ws.active_env = m.environment.clone();
        let engine = app.engine.clone();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let options = runner::Options { save_responses: false, persist_variables: false, ..Default::default() };
        app.bg.spawn(async move { runner::run(engine, Arc::new(ws), c, options, tx, CancellationToken::new()).await }, move |app, result| {
            app.monitors.running.remove(&m.id);
            match result {
                Ok(report) => {
                    if report.failed > 0 || report.failed_requests > 0 {
                        alert(app, &Failure { monitor: m.id.clone(), name: m.name.clone(), at_ms: report.started_ms, attempts: 1, message: first_failure(&report) });
                    }
                    record(app, &m.id, report);
                }
                Err(e) => app.toasts.error(format!("{}: {e:#}", m.name)),
            }
        });
    }
}

pub fn first_failure(r: &runner::Report) -> String {
    r.steps.iter().find_map(|s| s.error.clone().map(|e| format!("{}: {e}", s.name)).or_else(|| s.tests.iter().find(|t| !t.passed && !t.skipped).map(|t| format!("{}: test '{}' failed", s.name, t.name)))).unwrap_or_default()
}

fn record(app: &mut AppState, id: &str, mut report: runner::Report) {
    kit::redact_report(&mut report, &kit::secrets(app));
    let Some(m) = app.monitors.monitors.iter_mut().find(|m| m.id == id) else { return };
    m.history.push(report);
    let extra = m.history.len().saturating_sub(HISTORY_CAP);
    m.history.drain(..extra);
    let list = std::mem::take(&mut app.monitors.monitors);
    kit::save(app, FILE, &list);
    app.monitors.monitors = list;
}

fn alert(app: &mut AppState, f: &Failure) {
    let mut message = f.message.clone();
    kit::redact(&mut message, &kit::secrets(app));
    let text = match f.attempts {
        0 => format!("Monitor “{}” cannot be scheduled: {message}", f.name),
        1 => format!("Monitor “{}” failed: {message}", f.name),
        n => format!("Monitor “{}” failed after {n} attempts: {message}", f.name),
    };
    app.log(packet_core::ConsoleEntry::new(packet_core::Level::Error, text.clone()));
    app.toasts.error(text);
    if app.persist { kit::notify_os("Packet monitor failed", &format!("{}: {message}", f.name)); }
}

/// Keeps the scheduler in step with the workspace for as long as the app runs.
pub fn start(app: &mut AppState) {
    tick(app);
    let bg = app.bg.clone();
    app.bg.handle.spawn(async move {
        let mut every = tokio::time::interval(Duration::from_secs(3));
        loop {
            every.tick().await;
            bg.apply(tick);
        }
    });
}

fn tick(app: &mut AppState) {
    let mut s = std::mem::take(&mut app.monitors);
    // A pending `target` belongs to whichever page was asked for, not to this tick.
    let target = app.target.take();
    s.sync(app);
    app.target = target;
    s.reschedule(app);
    app.monitors = s;
    // Listeners belong to the workspace they were started in.
    crate::views::mocks::check_workspace(app);
    crate::views::capture::check_workspace(app);
}

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    let mut s = std::mem::take(&mut app.monitors);
    s.sync(app);
    view::ui(ui, app, &mut s);
    app.monitors = s;
}

pub fn demo(app: &mut AppState) { view::demo(app) }
