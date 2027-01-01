//! Collection runner. There is no run quota.
use super::*;
use tokio::sync::watch;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Options { pub iterations: u32, pub delay_ms: u64, /** CSV or JSON */ pub data_file: Option<String>, /** request ids in run order; empty = all */ pub requests: Vec<Id>, pub stop_on_failure: bool, pub persist_variables: bool, pub save_responses: bool, pub use_cookies: bool, /** `true` pauses between requests */ pub pause: Option<watch::Receiver<bool>>,
    /** any one is enough; empty = no restriction. Folder and collection tags count */ pub tags_include: Vec<String>, /** wins over include */ pub tags_exclude: Vec<String>,
    /** keep headers and bodies in the report, with known secrets masked */ pub report_details: bool,
    /** answers for `{{?Label}}` */ pub prompts: vars::Map }
impl Default for Options { fn default() -> Self { Self { iterations: 1, delay_ms: 0, data_file: None, requests: vec![], stop_on_failure: false, persist_variables: true, save_responses: true, use_cookies: true, pause: None, tags_include: vec![], tags_exclude: vec![], report_details: false, prompts: Default::default() } } }
#[derive(Clone, Debug)]
pub enum Event { Started { total: usize }, Step { iteration: u32, request_id: Id, name: String, result: Box<SendResult> }, Finished(Report) }
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Report { pub collection: String, pub started_ms: i64, pub duration_ms: f64, pub requests: u32, pub failed_requests: u32, pub passed: u32, pub failed: u32, pub skipped: u32, pub avg_ms: f64, pub steps: Vec<Step>, /** request whose script ended the run early */ pub stopped_by: Option<String> }
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Step { pub iteration: u32, pub name: String, pub method: String, pub url: String, pub status: u16, pub ms: f64, pub bytes: u64, pub tests: Vec<TestResult>, pub error: Option<String>, #[serde(skip_serializing_if = "Option::is_none")] pub detail: Option<Detail> }
/// What was exchanged, already masked and cut to size.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Detail { pub request_headers: Vec<KeyValue>, pub request_body: String, pub response_headers: Vec<KeyValue>, pub response_body: String }

/// Blocks while the pause flag is set. A dropped sender counts as resumed.
pub(crate) async fn wait_while_paused(pause: &mut Option<watch::Receiver<bool>>, cancel: &CancellationToken) {
    if let Some(rx) = pause {
        tokio::select! { _ = rx.wait_for(|paused| !*paused) => {}, _ = cancel.cancelled() => {} }
    }
}

/// Request ids in run order. Folder ids in `wanted` expand to their requests.
pub(crate) fn select(c: &Collection, wanted: &[Id]) -> anyhow::Result<Vec<Id>> {
    fn leaves(items: &[Item], out: &mut Vec<Id>) {
        for i in items { match i { Item::Request(r) => out.push(r.id.clone()), Item::Folder(f) => leaves(&f.items, out) } }
    }
    let mut out = vec![];
    if wanted.is_empty() {
        leaves(&c.items, &mut out);
    } else {
        for id in wanted {
            match c.find(id) {
                Some(Item::Request(_)) => out.push(id.clone()),
                Some(Item::Folder(f)) => leaves(&f.items, &mut out),
                None => anyhow::bail!("request '{id}' is not in collection '{}'", c.name),
            }
        }
    }
    Ok(out)
}

/// Keeps the requests the tag lists allow. An error when nothing is left.
pub fn filter_tags(c: &Collection, ids: Vec<Id>, include: &[String], exclude: &[String]) -> anyhow::Result<Vec<Id>> {
    if include.is_empty() && exclude.is_empty() { return Ok(ids); }
    let out: Vec<Id> = ids.into_iter().filter(|id| c.locate(id).is_some_and(|l| {
        (include.is_empty() || include.iter().any(|t| l.tags.contains(t))) && !exclude.iter().any(|t| l.tags.contains(t))
    })).collect();
    anyhow::ensure!(!out.is_empty(), "no request of '{}' matches the tags (include: {}; exclude: {})", c.name, list(include), list(exclude));
    Ok(out)
}
fn list(v: &[String]) -> String { if v.is_empty() { "none".into() } else { v.join(", ") } }

/// A refreshed token is written back to every auth config of the same client so later steps reuse it.
fn apply_token(c: &mut Collection, used: &OAuth2, token: &OAuth2Token) {
    fn set(a: &mut Auth, used: &OAuth2, token: &OAuth2Token) {
        if let Auth::OAuth2 { config } = a {
            if config.client_id == used.client_id && config.token_url == used.token_url && config.scope == used.scope { config.token = token.clone(); }
        }
    }
    fn walk(items: &mut [Item], used: &OAuth2, token: &OAuth2Token) {
        for i in items { match i { Item::Request(r) => set(&mut r.auth, used, token), Item::Folder(f) => { set(&mut f.auth, used, token); walk(&mut f.items, used, token) } } }
    }
    set(&mut c.auth, used, token);
    walk(&mut c.items, used, token);
}

pub async fn run(e: Engine, ws: Arc<Workspace>, mut c: Collection, o: Options, tx: Events<Event>, cancel: CancellationToken) -> anyhow::Result<Report> {
    let ids = filter_tags(&c, select(&c, &o.requests)?, &o.tags_include, &o.tags_exclude)?;
    let reachable = filter_tags(&c, select(&c, &[])?, &o.tags_include, &o.tags_exclude)?;
    let data = match &o.data_file { Some(p) => load_data(p)?, None => vec![] };
    let iterations = if !data.is_empty() && o.iterations <= 1 { data.len() as u32 } else { o.iterations };
    let engine = if o.use_cookies { e } else { e.with_fresh_jar() };
    let mut pause = o.pause.clone();
    let started = Instant::now();
    let mut report = Report { collection: c.name.clone(), started_ms: chrono::Utc::now().timestamp_millis(), ..Default::default() };
    let _ = tx.send(Event::Started { total: ids.len() * iterations as usize });
    let mut scopes = scopes_for(&ws, Some(&c));
    let mut total_ms = 0.0;
    let mut responses = 0u32;
    let mut first = true;
    scopes.prompts = o.prompts.clone();
    // Nothing is sent when a prompt of any selected request has no answer.
    let mut missing: Vec<String> = ids.iter().filter_map(|id| c.locate(id)).flat_map(|l| engine.missing_prompts(&l, &scopes)).collect();
    missing.sort();
    missing.dedup();
    anyhow::ensure!(missing.is_empty(), "no value for prompt '{}'", missing.join("', '"));
    let mut mask = Mask::new(&engine, &ws, &c);

    'run: for iteration in 0..iterations {
        scopes.data = data.get(iteration as usize).or(data.last()).cloned().unwrap_or_default();
        let mut queue = ids.clone();
        let mut at = 0;
        while at < queue.len() {
            wait_while_paused(&mut pause, &cancel).await;
            if cancel.is_cancelled() { break 'run; }
            if !first && o.delay_ms > 0 {
                tokio::select! { _ = tokio::time::sleep(Duration::from_millis(o.delay_ms)) => {}, _ = cancel.cancelled() => break 'run }
            }
            first = false;
            let id = queue[at].clone();
            let Some(located) = c.locate(&id) else { at += 1; continue };
            let name = located.request.name.clone();
            let info = packet_script::Info { request_name: name.clone(), request_id: id.clone(), iteration, iteration_count: iterations, location: located.path.clone(), ..Default::default() };
            let used_auth = match &located.auth { Auth::OAuth2 { config } => Some(config.clone()), _ => None };
            let mut result = engine.send(located, scopes.clone(), info, ws.clone(), cancel.clone()).await;
            if cancel.is_cancelled() { break 'run; }
            scopes = result.scopes.clone();
            // A send strips the answers from what it hands back.
            scopes.prompts = o.prompts.clone();
            if let (Some(used), Some(token)) = (used_auth, &result.token) { apply_token(&mut c, &used, token); }

            mask.learn(&engine, &result);
            let response = result.response.as_ref();
            let step = Step {
                iteration, name: name.clone(),
                method: response.map_or_else(|| result.request.method.clone(), |r| r.sent.method.clone()),
                url: mask.known(&response.map(|r| r.sent.url.clone()).filter(|u| !u.is_empty()).unwrap_or_else(|| result.request.url.clone())),
                status: response.map_or(0, |r| r.status),
                ms: response.map_or(0.0, |r| r.timings.total_ms),
                bytes: response.map_or(0, |r| r.body.len() as u64),
                tests: result.tests.iter().map(|t| TestResult { name: mask.known(&t.name), error: t.error.as_deref().map(|e| mask.known(e)), ..t.clone() }).collect(),
                error: result.error.as_deref().map(|e| mask.known(e)),
                detail: (o.report_details && !result.skipped).then(|| mask.detail(&result)),
            };
            if result.skipped {
                report.skipped += 1;
            } else {
                report.requests += 1;
                if step.error.is_some() { report.failed_requests += 1; }
                if response.is_some() { total_ms += step.ms; responses += 1; }
            }
            for t in &step.tests {
                if t.skipped { report.skipped += 1 } else if t.passed { report.passed += 1 } else { report.failed += 1 }
            }
            let failed = step.error.is_some() || step.tests.iter().any(|t| !t.passed && !t.skipped);
            report.steps.push(step);
            let next = result.next_request.clone();
            let stop = result.stop_run;
            if stop { report.stopped_by = Some(name.clone()); }
            if !o.save_responses {
                if let Some(r) = &mut result.response { r.body.clear(); }
            }
            let _ = tx.send(Event::Step { iteration, request_id: id.clone(), name, result: Box::new(result) });
            if stop || (failed && o.stop_on_failure) { break 'run; }
            match next {
                None => at += 1,
                Some(None) => break,
                Some(Some(target)) => {
                    let matches = |x: &Id| *x == target || c.find(x).is_some_and(|i| i.name() == target);
                    match queue.iter().position(matches) {
                        Some(p) => at = p,
                        None => match reachable.iter().find(|x| matches(x)).cloned() {
                            // A jump outside the selection runs that request, then ends the iteration.
                            Some(x) => { queue = vec![x]; at = 0; }
                            None => {
                                let _ = tx.send(Event::Step { iteration, request_id: id, name: target.clone(), result: Box::new(SendResult { error: Some(format!("setNextRequest: no request named '{target}' among those this run may use")), skipped: true, ..Default::default() }) });
                                break;
                            }
                        },
                    }
                }
            }
            // Script-driven loops must not starve the runtime.
            tokio::task::yield_now().await;
        }
    }
    report.avg_ms = if responses == 0 { 0.0 } else { total_ms / responses as f64 };
    report.duration_ms = started.elapsed().as_secs_f64() * 1000.0;
    let _ = tx.send(Event::Finished(report.clone()));
    Ok(report)
}

const MAX_BODY: usize = 64 << 10;
/// Work limit for masking; anything past `MAX_BODY` is dropped anyway.
const MAX_SCAN: usize = 1 << 20;

/// The engine's scrubber plus the secrets that only a run knows about.
struct Mask { scrubber: crate::scrub::Scrubber, extra: Vec<String> }

impl Mask {
    fn new(e: &Engine, ws: &Workspace, c: &Collection) -> Self {
        let mut extra: Vec<String> = ws.dotenv.values().cloned().chain(ws.collection_dotenv.get(&c.id).into_iter().flat_map(|m| m.values().cloned())).collect();
        let secret = |v: &[Variable]| v.iter().filter(|v| v.secret || crate::scrub::sensitive(&v.key)).flat_map(|v| [v.value.clone(), v.initial.clone()]).collect::<Vec<_>>();
        for env in &c.environments { extra.extend(secret(&env.variables)); }
        c.walk(&mut |_, i| extra.extend(secret(match i { Item::Folder(f) => &f.variables, Item::Request(r) => &r.variables })));
        let mut m = Self { scrubber: crate::scrub::Scrubber::new(e, ws), extra: vec![] };
        m.add(extra);
        m
    }
    fn add(&mut self, values: impl IntoIterator<Item = String>) {
        // Short values ("1", "true") would shred ordinary text.
        self.extra.extend(values.into_iter().filter(|v| v.len() >= 6 && !v.contains("{{")));
        self.extra.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        self.extra.dedup();
    }
    fn learn(&mut self, e: &Engine, r: &SendResult) {
        self.scrubber.add_result(r);
        // `.env`, secret-manager and prompt values the sends actually used.
        self.add(e.state.seen());
    }
    fn hide(&self, s: String) -> String { self.extra.iter().fold(s, |s, v| if s.contains(v.as_str()) { s.replace(v.as_str(), "***") } else { s }) }
    /// Stored secrets only, for lines that must stay readable.
    fn known(&self, s: &str) -> String { self.hide(self.scrubber.known(s)) }
    fn text(&self, s: &str) -> String { self.hide(self.scrubber.text(s)) }
    fn headers(&self, h: &[KeyValue]) -> Vec<KeyValue> {
        h.iter().filter(|h| h.enabled).map(|h| KeyValue::new(&h.key, if crate::scrub::sensitive(&h.key) { "***".into() } else { self.text(&h.value) })).collect()
    }
    fn body(&self, bytes: &[u8]) -> String {
        if bytes.contains(&0) || std::str::from_utf8(bytes).is_err() { return format!("<binary, {} bytes>", bytes.len()); }
        let all = String::from_utf8_lossy(bytes);
        let mut out = self.text(&all[..all.floor_char_boundary(MAX_SCAN)]);
        if out.len() > MAX_BODY || all.len() > MAX_SCAN {
            out.truncate(out.floor_char_boundary(MAX_BODY));
            out.push_str(&format!("\n<cut; {} bytes in total>", bytes.len()));
        }
        out
    }
    fn detail(&self, r: &SendResult) -> Detail {
        let Some(response) = &r.response else { return Detail { request_headers: self.headers(&r.request.headers), ..Default::default() } };
        Detail {
            request_headers: self.headers(&response.sent.headers), request_body: self.body(response.sent.body_preview.as_bytes()),
            response_headers: self.headers(&response.headers), response_body: self.body(&response.body),
        }
    }
}

/// Rows of a data file, for preview and runs.
pub fn load_data(path: &str) -> anyhow::Result<Vec<vars::Map>> {
    let text = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("cannot read data file '{path}': {e}"))?;
    let text = text.trim_start_matches('\u{feff}');
    let lower = path.to_ascii_lowercase();
    let json = lower.ends_with(".json") || (!lower.ends_with(".csv") && text.trim_start().starts_with('['));
    let rows: Vec<vars::Map> = if json {
        let rows: Vec<serde_json::Map<String, serde_json::Value>> = serde_json::from_str(text).map_err(|e| anyhow::anyhow!("data file must be a JSON array of objects: {e}"))?;
        rows.into_iter().map(|r| r.into_iter().map(|(k, v)| (k, match v { serde_json::Value::String(s) => s, v => v.to_string() })).collect()).collect()
    } else {
        let mut reader = csv::ReaderBuilder::new().flexible(true).trim(csv::Trim::All).from_reader(text.as_bytes());
        let headers = reader.headers()?.clone();
        reader.records().map(|r| Ok(headers.iter().zip(r?.iter()).map(|(k, v)| (k.to_owned(), v.to_owned())).collect())).collect::<anyhow::Result<_>>()?
    };
    anyhow::ensure!(!rows.is_empty(), "data file '{path}' has no rows");
    Ok(rows)
}

/// format: json | junit | html | csv
pub fn export(r: &Report, format: &str) -> anyhow::Result<String> { report::export(r, format) }
