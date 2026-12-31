use super::*;
use crate::cron::Cron;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Monitor { pub id: Id, pub name: String, pub collection: Id, pub environment: Option<Id>, pub every_minutes: u32, pub enabled: bool, pub history: Vec<runner::Report>,
    /// Five fields (minute hour day month weekday), local time; overrides `every_minutes`.
    pub cron: String,
    /** extra attempts after a failing run */ pub retries: u32, pub retry_delay_s: u32 }
/// Sent when a run still fails after its retries, or the schedule is unusable.
#[derive(Clone, Debug)]
pub struct Failure { pub monitor: Id, pub name: String, pub at_ms: i64, pub attempts: u32, pub message: String }

async fn execute(e: Engine, ws: Arc<Workspace>, m: Monitor) -> runner::Report {
    let failed = |error: String| runner::Report {
        collection: m.name.clone(), started_ms: chrono::Utc::now().timestamp_millis(), failed_requests: 1,
        steps: vec![runner::Step { name: m.name.clone(), error: Some(error), ..Default::default() }], ..Default::default()
    };
    let Some(c) = ws.collections.iter().find(|c| c.id == m.collection).cloned() else { return failed("the monitored collection no longer exists".into()) };
    let mut ws = (*ws).clone();
    ws.active_env = m.environment.clone();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let options = runner::Options { save_responses: false, persist_variables: false, ..Default::default() };
    runner::run(e, Arc::new(ws), c, options, tx, CancellationToken::new()).await.unwrap_or_else(|e| failed(format!("{e:#}")))
}

fn failed(r: &runner::Report) -> bool { r.failed > 0 || r.failed_requests > 0 }

async fn with_retries(e: Engine, ws: Arc<Workspace>, m: Monitor) -> (runner::Report, u32) {
    let mut attempt = 1;
    loop {
        let report = execute(e.clone(), ws.clone(), m.clone()).await;
        if !failed(&report) || attempt > m.retries { return (report, attempt); }
        attempt += 1;
        tokio::time::sleep(Duration::from_secs(m.retry_delay_s.into())).await;
    }
}

/// Runs due monitors while the app is open.
pub async fn schedule(e: Engine, ws: Arc<Workspace>, m: Vec<Monitor>, tx: Events<(Id, runner::Report)>, cancel: CancellationToken) {
    schedule_with_alerts(e, ws, m, tx, None, cancel).await
}

/// `schedule` that also reports failures on `alerts`.
pub async fn schedule_with_alerts(e: Engine, ws: Arc<Workspace>, m: Vec<Monitor>, tx: Events<(Id, runner::Report)>, alerts: Option<Events<Failure>>, cancel: CancellationToken) {
    let alert = |m: &Monitor, attempts: u32, message: String| {
        if let Some(a) = &alerts { let _ = a.send(Failure { monitor: m.id.clone(), name: m.name.clone(), at_ms: chrono::Utc::now().timestamp_millis(), attempts, message }); }
    };
    // `i64::MAX` parks a monitor whose expression cannot be used.
    let crons: HashMap<Id, Cron> = m.iter().filter(|m| m.enabled && !m.cron.trim().is_empty()).filter_map(|m| match Cron::parse(&m.cron) {
        Ok(c) => Some((m.id.clone(), c)),
        Err(e) => { alert(m, 0, format!("{e:#}")); None }
    }).collect();
    let next_cron = |m: &Monitor| crons.get(&m.id).and_then(|c| c.next_after(chrono::Local::now())).map_or(i64::MAX, |t| t.timestamp_millis());
    let period = |m: &Monitor| i64::from(m.every_minutes.max(1)) * 60_000;
    // A monitor with no history is due at once; otherwise the interval counts from its last run.
    let mut due: HashMap<Id, i64> = m.iter().map(|m| (m.id.clone(), if m.cron.trim().is_empty() { m.history.iter().map(|r| r.started_ms).max().map_or(0, |last| last + period(m)) } else { next_cron(m) })).collect();
    let mut running = HashSet::new();
    let mut tasks = tokio::task::JoinSet::new();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            Some(done) = tasks.join_next() => {
                if let Ok((id, report, attempts)) = done {
                    running.remove(&id);
                    if failed(&report) {
                        if let Some(mon) = m.iter().find(|x| x.id == id) {
                            let why = report.steps.iter().find_map(|s| s.error.clone().or_else(|| s.tests.iter().find(|t| !t.passed && !t.skipped).map(|t| format!("{}: test '{}' failed", s.name, t.name)))).unwrap_or_default();
                            alert(mon, attempts, why);
                        }
                    }
                    if tx.send((id, report)).is_err() { break; }
                }
            }
            _ = tick.tick() => {
                let now = chrono::Utc::now().timestamp_millis();
                for m in m.iter().filter(|m| m.enabled) {
                    if due.get(&m.id).is_some_and(|d| *d <= now) && running.insert(m.id.clone()) {
                        due.insert(m.id.clone(), if m.cron.trim().is_empty() { now + period(m) } else { next_cron(m) });
                        let (e, ws, m) = (e.clone(), ws.clone(), m.clone());
                        tasks.spawn(async move {
                            let id = m.id.clone();
                            let (report, attempts) = with_retries(e, ws, m).await;
                            (id, report, attempts)
                        });
                    }
                }
            }
        }
    }
    tasks.abort_all();
}
