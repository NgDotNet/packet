//! Load testing with virtual users.
use super::*;
use indexmap::IndexMap;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)] pub enum Profile { #[default] Fixed, RampUp, Spike, Peak }
#[derive(Clone, Debug)]
pub struct Options { pub profile: Profile, pub users: u32, pub base_users: u32, pub duration_s: u64, pub data_file: Option<String>, pub requests: Vec<Id>, /** e.g. ("p95_ms", 500.0), ("error_pct", 1.0) */ pub thresholds: Vec<(String, f64)>, pub distribution: Distribution, /** `true` pauses the test; paused time does not count */ pub pause: Option<watch::Receiver<bool>> }
/// How data rows are handed to virtual users.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Distribution {
    /** user i keeps row i mod n */ #[default] Sequential,
    /** user i keeps row i; users past the last row get none */ Ordered,
    /** a random row every iteration */ Random,
    /** rows rotate with every iteration */ RoundRobin,
}
impl Distribution {
    pub fn row(self, user: usize, iteration: usize, rows: usize) -> Option<usize> {
        if rows == 0 { return None; }
        match self {
            Self::Sequential => Some(user % rows),
            Self::Ordered => (user < rows).then_some(user),
            Self::Random => Some(rand::random_range(0..rows)),
            Self::RoundRobin => Some((user + iteration) % rows),
        }
    }
}
impl Default for Options { fn default() -> Self { Self { profile: Profile::Fixed, users: 20, base_users: 5, duration_s: 60, data_file: None, requests: vec![], thresholds: vec![], distribution: Distribution::Sequential, pause: None } } }
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Sample { pub t_s: f64, pub users: u32, pub rps: f64, pub avg_ms: f64, pub p90_ms: f64, pub p95_ms: f64, pub p99_ms: f64, pub error_pct: f64 }
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct PerRequest { pub name: String, pub count: u64, pub errors: u64, pub min_ms: f64, pub avg_ms: f64, pub p90_ms: f64, pub p95_ms: f64, pub p99_ms: f64, pub max_ms: f64, pub error_kinds: indexmap::IndexMap<String, u64> }
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Report { pub samples: Vec<Sample>, pub requests: Vec<PerRequest>, pub total: u64, pub errors: u64, pub duration_s: f64, pub breaches: Vec<String> }

/// Virtual users wanted at `frac` (0..1) of the run; phase fractions follow the CLI defaults.
pub fn target_users(o: &Options, frac: f64) -> u32 {
    let (base, peak) = (o.base_users.min(o.users) as f64, o.users as f64);
    let lerp = |from: f64, to: f64, a: f64, b: f64| from + (to - from) * ((frac - a) / (b - a)).clamp(0.0, 1.0);
    let v = match o.profile {
        Profile::Fixed => peak,
        Profile::RampUp => lerp(base, peak, 0.25, 0.5),
        Profile::Spike => if frac < 0.5 { lerp(base, peak, 0.4, 0.5) } else { lerp(peak, base, 0.5, 0.6) },
        Profile::Peak => if frac < 0.6 { lerp(base, peak, 0.2, 0.4) } else { lerp(peak, base, 0.6, 0.8) },
    };
    v.round() as u32
}

/// Nearest-rank percentile of a sorted slice.
pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() { return 0.0; }
    let rank = (p / 100.0 * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}
fn mean(v: &[f64]) -> f64 { if v.is_empty() { 0.0 } else { v.iter().sum::<f64>() / v.len() as f64 } }
fn sorted(mut v: Vec<f64>) -> Vec<f64> { v.sort_by(f64::total_cmp); v }

#[derive(Default)]
struct Stats { window: Vec<f64>, window_count: u64, window_errors: u64, per: IndexMap<Id, (String, Vec<f64>, u64, u64, IndexMap<String, u64>)> }

impl Stats {
    fn record(&mut self, id: &str, name: &str, r: &SendResult) {
        let ms = r.response.as_ref().map(|x| x.timings.total_ms);
        let kind = if r.response.is_none() {
            Some(format!("transport: {}", r.error.as_deref().unwrap_or("no response")))
        } else if r.response.as_ref().is_some_and(|x| x.status >= 400) {
            Some(format!("HTTP {}", r.response.as_ref().map_or(0, |x| x.status)))
        } else if let Some(e) = &r.error {
            Some(format!("script: {e}"))
        } else {
            r.tests.iter().find(|t| !t.passed && !t.skipped).map(|t| format!("test: {}", t.name))
        };
        let entry = self.per.entry(id.to_owned()).or_insert_with(|| (name.to_owned(), vec![], 0, 0, IndexMap::new()));
        entry.2 += 1;
        self.window_count += 1;
        if let Some(ms) = ms { entry.1.push(ms); self.window.push(ms); }
        if let Some(kind) = kind {
            entry.3 += 1;
            self.window_errors += 1;
            // Cap distinct messages so unique error texts cannot grow without bound.
            let kind = if entry.4.len() >= 50 && !entry.4.contains_key(&kind) { "other".to_owned() } else { kind };
            *entry.4.entry(kind).or_default() += 1;
        }
    }
    fn sample(&mut self, t_s: f64, users: u32, span: f64) -> Sample {
        let ms = sorted(std::mem::take(&mut self.window));
        let count = std::mem::take(&mut self.window_count);
        let errors = std::mem::take(&mut self.window_errors);
        Sample {
            t_s, users, rps: count as f64 / span.max(0.001), avg_ms: mean(&ms),
            p90_ms: percentile(&ms, 90.0), p95_ms: percentile(&ms, 95.0), p99_ms: percentile(&ms, 99.0),
            error_pct: if count == 0 { 0.0 } else { errors as f64 * 100.0 / count as f64 },
        }
    }
}

/// `rps` is a floor; every other metric is a ceiling.
fn breaches(o: &Options, report: &Report, all: &[f64]) -> Vec<String> {
    let rps = report.total as f64 / report.duration_s.max(0.001);
    let error_pct = if report.total == 0 { 0.0 } else { report.errors as f64 * 100.0 / report.total as f64 };
    o.thresholds.iter().filter_map(|(metric, limit)| {
        let (value, floor) = match metric.trim_end_matches("_ms") {
            "avg" => (mean(all), false), "p90" => (percentile(all, 90.0), false), "p95" => (percentile(all, 95.0), false), "p99" => (percentile(all, 99.0), false),
            "error_pct" | "error_rate" => (error_pct, false), "rps" => (rps, true),
            _ => return Some(format!("unknown threshold metric '{metric}'")),
        };
        let breached = if floor { value < *limit } else { value > *limit };
        breached.then(|| format!("{metric} = {value:.1} {} {limit}", if floor { "below" } else { "above" }))
    }).collect()
}

/// One `Sample` per second on `tx`.
pub async fn run(e: Engine, ws: Arc<Workspace>, c: Collection, o: Options, tx: Events<Sample>, cancel: CancellationToken) -> anyhow::Result<Report> {
    anyhow::ensure!(o.users > 0 && o.duration_s > 0, "users and duration must be greater than zero");
    let ids = runner::select(&c, &o.requests)?;
    anyhow::ensure!(!ids.is_empty(), "there are no requests to run");
    let steps: Arc<Vec<Located>> = Arc::new(ids.iter().filter_map(|id| c.locate(id)).collect());
    let data = Arc::new(match &o.data_file { Some(p) => runner::load_data(p)?, None => vec![] });
    let scopes = scopes_for(&ws, Some(&c));
    let stats = Arc::new(Mutex::new(Stats::default()));
    let target = Arc::new(AtomicU32::new(0));
    let stop = cancel.child_token();
    let mut users: Vec<Option<tokio::task::JoinHandle<()>>> = vec![];
    let start = Instant::now();
    let duration = Duration::from_secs(o.duration_s);
    let mut report = Report::default();
    let mut all = vec![];
    let mut last_sample = 0.0;
    let mut paused = Duration::ZERO;
    let mut previous = Duration::ZERO;
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        tokio::select! { _ = tick.tick() => {}, _ = stop.cancelled() => {} }
        let now = start.elapsed();
        if o.pause.as_ref().is_some_and(|p| *p.borrow() && p.has_changed().is_ok()) { paused += now - previous; }
        previous = now;
        let elapsed = now.saturating_sub(paused);
        if o.pause.as_ref().is_some_and(|p| *p.borrow() && p.has_changed().is_ok()) && !stop.is_cancelled() { continue; }
        let done = elapsed >= duration || stop.is_cancelled();
        let want = target_users(&o, elapsed.as_secs_f64() / duration.as_secs_f64());
        if !done {
            target.store(want, Ordering::Relaxed);
            if users.len() < want as usize { users.resize_with(want as usize, || None); }
            for (i, slot) in users.iter_mut().enumerate().take(want as usize) {
                if slot.as_ref().is_none_or(|h| h.is_finished()) {
                    let vu = User { index: i as u32, engine: e.with_fresh_jar(), ws: ws.clone(), steps: steps.clone(), data: data.clone(), scopes: scopes.clone(), stats: stats.clone(), target: target.clone(), stop: stop.clone(), distribution: o.distribution, pause: o.pause.clone() };
                    *slot = Some(tokio::spawn(vu.run()));
                }
            }
        }
        let t = elapsed.as_secs_f64();
        if t - last_sample >= 1.0 || done {
            let mut s = stats.lock();
            if !done || s.window_count > 0 || report.samples.is_empty() {
                all.extend_from_slice(&s.window);
                let sample = s.sample(t, want, t - last_sample);
                let _ = tx.send(sample.clone());
                report.samples.push(sample);
            }
            last_sample = t;
        }
        if done { break; }
    }
    stop.cancel();
    for h in users.into_iter().flatten() { let _ = h.await; }
    report.duration_s = start.elapsed().saturating_sub(paused).as_secs_f64().min(duration.as_secs_f64());
    let all = sorted(all);
    for (name, ms, count, errors, kinds) in std::mem::take(&mut stats.lock().per).into_values() {
        let ms = sorted(ms);
        report.total += count;
        report.errors += errors;
        report.requests.push(PerRequest {
            name, count, errors, error_kinds: kinds, avg_ms: mean(&ms), min_ms: ms.first().copied().unwrap_or(0.0), max_ms: ms.last().copied().unwrap_or(0.0),
            p90_ms: percentile(&ms, 90.0), p95_ms: percentile(&ms, 95.0), p99_ms: percentile(&ms, 99.0),
        });
    }
    report.breaches = breaches(&o, &report, &all);
    Ok(report)
}

struct User {
    index: u32, engine: Engine, ws: Arc<Workspace>, steps: Arc<Vec<Located>>, data: Arc<Vec<vars::Map>>, scopes: Scopes,
    stats: Arc<Mutex<Stats>>, target: Arc<AtomicU32>, stop: CancellationToken, distribution: Distribution, pause: Option<watch::Receiver<bool>>,
}

impl User {
    async fn run(mut self) {
        let mut scopes = self.scopes.clone();
        for iteration in 0.. {
            scopes.data = self.distribution.row(self.index as usize, iteration as usize, self.data.len()).map(|i| self.data[i].clone()).unwrap_or_default();
            for located in self.steps.iter() {
                runner::wait_while_paused(&mut self.pause, &self.stop).await;
                // Users above the target retire between requests.
                if self.stop.is_cancelled() || self.index >= self.target.load(Ordering::Relaxed) { return; }
                let info = packet_script::Info { request_name: located.request.name.clone(), request_id: located.request.id.clone(), iteration, iteration_count: 0, location: located.path.clone(), ..Default::default() };
                let r = self.engine.send(located.clone(), scopes.clone(), info, self.ws.clone(), self.stop.clone()).await;
                if self.stop.is_cancelled() { return; }
                if !r.skipped { self.stats.lock().record(&located.request.id, &located.request.name, &r); }
                scopes = r.scopes;
                // A request that fails instantly must not spin a core.
                if r.response.is_none() { tokio::time::sleep(Duration::from_millis(20)).await; }
                tokio::task::yield_now().await;
            }
        }
    }
}
