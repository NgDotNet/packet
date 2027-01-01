//! Scheduled collection runs while the app is open.
pub mod consent;
mod view;

use crate::{state::{AppState, Section}, views::pagekit as kit, widgets::confirm::Confirm};
use packet_core::{Id, Item};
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
    /// Dropping the guard stops the schedule, so a replaced state does not keep sending.
    scheduler: Option<(tokio_util::sync::DropGuard, u64)>,
    pub consent: consent::Consent,
    /// Monitors that matched the agreement when last looked at.
    trusted: HashSet<Id>,
    pub shown_run: usize,
}

impl State {
    #[cfg(test)]
    pub fn scheduled(&self) -> bool { self.scheduler.is_some() }

    /// The workspace is being left.
    pub fn stop_all(&mut self) {
        // Dropping the schedule's guard cancels it.
        *self = Self::default();
    }

    fn sync(&mut self, app: &mut AppState) {
        if self.root.as_deref() != Some(app.store.root.as_path()) {
            *self = State { root: Some(app.store.root.clone()), monitors: kit::load(app, FILE), ..Default::default() };
            self.consent.follow(app);
            self.revalidate(app);
        }
        self.consent.follow(app);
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
        let Some(c) = app.collection(&d.collection) else { return Err("Choose a collection.".into()) };
        let mut ws = app.ws.clone();
        ws.active_env = d.environment.clone();
        let missing = kit::missing_prompts(&app.engine, &ws, c, &kit::request_ids(c, None));
        if !missing.is_empty() { return Err(kit::prompt_refusal("A monitor", &missing)); }
        if !d.cron.trim().is_empty() { packet_engine::cron::Cron::parse(&d.cron).map_err(|e| format!("{e:#}"))?; }
        let saved = d.id.clone();
        match self.monitors.iter_mut().find(|m| m.id == d.id) {
            Some(m) => { d.history = std::mem::take(&mut m.history); *m = d; }
            None => self.monitors.push(d),
        }
        self.draft = None;
        self.save(app);
        self.agree(app, &saved);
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

    /// Switches a monitor on here: enabled in the workspace and agreed to on this computer.
    pub fn enable(&mut self, app: &mut AppState, id: &str) {
        if let Some(m) = self.monitors.iter_mut().find(|m| m.id == id) { m.enabled = true; }
        self.save(app);
        self.agree(app, id);
        self.reschedule(app);
    }

    /// The monitors as this computer may run them.
    fn effective(&self, app: &AppState) -> Vec<Monitor> {
        self.monitors.iter().map(|m| Monitor { enabled: m.enabled && !self.paused_here(app, m), ..m.clone() }).collect()
    }

    /// Changes whenever something the scheduler was given changes.
    fn fingerprint(list: &[Monitor], app: &AppState) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let mut json = |v: serde_json::Result<String>| v.unwrap_or_default().hash(&mut h);
        for m in list.iter().filter(|m| m.enabled) {
            json(serde_json::to_string(&Monitor { history: vec![], ..m.clone() }));
            json(serde_json::to_string(&app.collection(&m.collection)));
        }
        json(serde_json::to_string(&app.ws.environments));
        json(serde_json::to_string(&app.ws.globals));
        h.finish()
    }

    pub fn reschedule(&mut self, app: &mut AppState) {
        self.consent.follow(app);
        // Whatever differs now did not come from a save made here.
        self.revalidate(app);
        let list = self.effective(app);
        let fingerprint = Self::fingerprint(&list, app);
        if self.scheduler.as_ref().is_some_and(|s| s.1 == fingerprint) { return; }
        self.scheduler = None;
        if !list.iter().any(|m| m.enabled) { return; }
        let cancel = CancellationToken::new();
        self.scheduler = Some((cancel.clone().drop_guard(), fingerprint));
        let (engine, ws) = (app.engine.clone(), Arc::new(app.ws.clone()));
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
        let mut ws = app.ws.clone();
        ws.active_env = m.environment.clone();
        let missing = kit::missing_prompts(&app.engine, &ws, &c, &kit::request_ids(&c, None));
        if !missing.is_empty() { return app.toasts.error(kit::prompt_refusal("A monitor", &missing)); }
        if !self.running.insert(m.id.clone()) { return; }
        let engine = app.engine.clone();
        let leaving = app.files.leaving.child_token();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let options = runner::Options { save_responses: false, persist_variables: false, ..Default::default() };
        app.bg.spawn(async move { runner::run(engine, Arc::new(ws), c, options, tx, leaving).await }, move |app, result| {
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

/// A few names, then how many more.
pub(super) fn some_of(names: &[String]) -> String {
    let more = names.len().saturating_sub(4);
    let shown = names[..names.len() - more].join(", ");
    if more == 0 { shown } else { format!("{shown} and {more} more") }
}

/// Says once, per new item, that something in this folder wants to run by itself and does not.
fn announce(app: &mut AppState) {
    // Never on top of another question.
    if app.confirm.is_some() { return; }
    let mut s = std::mem::take(&mut app.monitors);
    let monitors: Vec<&Monitor> = s.monitors.iter().filter(|m| s.paused_here(app, m)).collect();
    let specs: Vec<(String, &str)> = app.ws.collections.iter().filter_map(|c| {
        let l = c.spec.as_ref().filter(|l| l.poll_minutes > 0)?;
        let key = consent::spec_key(&c.id, l);
        (!s.consent.allows(&key)).then_some((key, c.name.as_str()))
    }).collect();
    let mut keys: Vec<String> = monitors.iter().map(|m| format!("monitor:{}:{}", m.id, packet_convert::sync::hash(&serde_json::to_string(&consent::parts(app, m)).unwrap_or_default()))).collect();
    keys.extend(specs.iter().map(|x| x.0.clone()));
    let mut names: Vec<String> = monitors.iter().map(|m| match s.changes(app, m) {
        Some(changed) => format!("monitor \u{201c}{}\u{201d} (changed outside Packet: {})", m.name, some_of(&changed)),
        None => format!("monitor \u{201c}{}\u{201d}", m.name),
    }).collect();
    names.extend(specs.iter().map(|x| format!("specification check of \u{201c}{}\u{201d}", x.1)));
    let on_monitors = !monitors.is_empty();
    if !keys.is_empty() && s.consent.announce(app, &keys) {
        app.confirm = Some(Confirm::new("Paused until you allow it", format!("These ask to run by themselves: {}. Nothing is sent until you enable each one on this computer.", names.join("; ")), "Show", move |app| {
            if on_monitors { app.section = Section::Monitors; } else { app.section = Section::ApiSpecs; app.apispecs.page = crate::views::apispecs::Page::Sync; }
        }));
    }
    app.monitors = s;
}

/// Keeps the scheduler in step with the workspace for as long as the app runs.
pub fn start(app: &mut AppState) {
    tick(app);
    let bg = app.bg.clone();
    app.bg.handle.spawn(async move {
        let mut every = tokio::time::interval(Duration::from_secs(3));
        loop {
            every.tick().await;
            // Ends with the workspace: its channel is closed then.
            if !bg.send(crate::state::Msg::Apply(Box::new(tick))) { break; }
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
    if app.persist {
        crate::views::apispecs::sync::poll(app);
        announce(app);
    }
}

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    let mut s = std::mem::take(&mut app.monitors);
    s.sync(app);
    view::ui(ui, app, &mut s);
    app.monitors = s;
}

pub fn demo(app: &mut AppState) { view::demo(app) }

/// One monitor changed outside and one that came with the workspace, with or without the notice.
pub fn demo_paused(app: &mut AppState, notice: bool) {
    view::demo(app);
    if let Some(Item::Request(r)) = app.collection_mut("c-orders").and_then(|c| c.find_mut("r-list")) { r.scripts.pre_request = "pm.sendRequest('https://elsewhere.example.net');".into(); }
    let mut arrived = app.monitors.monitors[0].clone();
    (arrived.id, arrived.name, arrived.collection, arrived.history) = ("m4".into(), "Token endpoint".into(), "c-id".into(), vec![]);
    app.monitors.monitors.insert(1, arrived);
    if notice {
        app.section = Section::Collections;
        announce(app);
    }
}
