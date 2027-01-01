//! Operations JavaScript may invoke. This is the whole boundary of the sandbox.
use std::sync::{Arc, atomic::{AtomicUsize, AtomicU64, Ordering}};
use anyhow::{anyhow, bail};
use futures_util::{FutureExt, future::BoxFuture};
use parking_lot::Mutex;
use serde_json::{Value as Json, json};
use packet_core::*;
use crate::{Host, Output, ScriptError};

mod crypto;
mod data;

pub(crate) type Calls = tokio::sync::mpsc::UnboundedSender<(u64, BoxFuture<'static, anyhow::Result<Json>>)>;

const MAX_CONSOLE: usize = 5_000;
const MAX_LINE: usize = 100_000;
const MAX_CALLS: u64 = 1_000;

pub(crate) struct Native {
    host: Arc<dyn Host>,
    calls: Calls,
    next_id: AtomicU64,
    inflight: AtomicUsize,
    console: Mutex<Vec<ConsoleEntry>>,
    /// `None` while the test has not finished.
    tests: Mutex<Vec<(String, Option<TestResult>)>>,
    errors: Mutex<Vec<ScriptError>>,
}

pub(crate) fn cookie_json(c: &Cookie) -> Json {
    json!({
        "domain": c.domain, "path": c.path, "name": c.name, "value": c.value, "expires": c.expires,
        "secure": c.secure, "httpOnly": c.http_only, "hostOnly": c.host_only, "sameSite": c.same_site,
    })
}

pub(crate) fn text<'a>(v: &'a Json, key: &str) -> anyhow::Result<&'a str> {
    v.get(key).and_then(Json::as_str).ok_or_else(|| anyhow!("missing argument {key}"))
}

impl Native {
    pub fn new(host: Arc<dyn Host>, calls: Calls) -> Self {
        Native { host, calls, next_id: AtomicU64::new(1), inflight: AtomicUsize::new(0), console: Default::default(), tests: Default::default(), errors: Default::default() }
    }
    pub fn inflight(&self) -> usize { self.inflight.load(Ordering::Relaxed) }
    pub fn finished(&self) { self.inflight.fetch_sub(1, Ordering::Relaxed); }

    pub fn collect(&self, output: &mut Output, timed_out: bool) {
        output.console = std::mem::take(&mut *self.console.lock());
        output.errors.append(&mut self.errors.lock());
        let tests = std::mem::take(&mut *self.tests.lock());
        let unfinished = if timed_out { "Error: test timed out" } else { "Error: done() was never called" };
        let mut all: Vec<TestResult> = tests.into_iter()
            .map(|(name, r)| r.unwrap_or_else(|| TestResult { name, passed: false, skipped: false, error: Some(unfinished.into()) }))
            .collect();
        all.append(&mut output.tests);
        output.tests = all;
    }

    fn start(&self, call: BoxFuture<'static, anyhow::Result<Json>>) -> anyhow::Result<Json> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.inflight.fetch_add(1, Ordering::Relaxed);
        self.calls.send((id, call)).map_err(|_| anyhow!("script run was cancelled"))?;
        Ok(json!({ "id": id }))
    }

    fn start_response(&self, call: BoxFuture<'static, anyhow::Result<Response>>) -> anyhow::Result<Json> {
        self.start(call.map(|r| r.map(|r| crate::sandbox::response_json(&r))).boxed())
    }

    fn check_call_budget(&self) -> anyhow::Result<()> {
        if self.next_id.load(Ordering::Relaxed) > MAX_CALLS { bail!("too many requests from one script (limit {MAX_CALLS})"); }
        Ok(())
    }

    /// Returns JSON, or an empty string for operations without a result.
    pub fn call(&self, op: &str, arg: &str) -> anyhow::Result<String> {
        let a: Json = serde_json::from_str(arg)?;
        let out = match op {
            "log" => {
                let mut console = self.console.lock();
                if console.len() < MAX_CONSOLE {
                    let level = serde_json::from_value(a["level"].clone()).unwrap_or_default();
                    let mut line = text(&a, "text")?.to_owned();
                    if line.len() > MAX_LINE {
                        line.truncate((0..=MAX_LINE).rev().find(|i| line.is_char_boundary(*i)).unwrap_or(0));
                        line.push_str("...");
                    }
                    console.push(ConsoleEntry::new(level, line));
                }
                return Ok(String::new());
            }
            "clearConsole" => { self.console.lock().clear(); return Ok(String::new()) }
            "testStart" => {
                let mut tests = self.tests.lock();
                anyhow::ensure!(tests.len() < 10_000, "too many tests");
                tests.push((text(&a, "name")?.to_owned(), None));
                json!({ "index": tests.len() - 1 })
            }
            "testEnd" => {
                let index = a["index"].as_u64().ok_or_else(|| anyhow!("bad index"))? as usize;
                if let Some((name, result)) = self.tests.lock().get_mut(index) {
                    let at = |k: &str| a["at"][k].as_u64().and_then(|n| u32::try_from(n).ok());
                    if let (Some(line), Some(column)) = (at("line"), at("column")) {
                        self.errors.lock().push(ScriptError { line, column, message: a["message"].as_str().unwrap_or_default().to_owned(), test: Some(name.clone()), ..Default::default() });
                    }
                    *result = Some(TestResult {
                        name: name.clone(), passed: a["passed"] == true, skipped: a["skipped"] == true,
                        error: a["error"].as_str().map(str::to_owned),
                    });
                }
                return Ok(String::new());
            }
            "send" => {
                self.check_call_budget()?;
                let request: Request = serde_json::from_value(a["request"].clone()).map_err(|e| anyhow!("invalid request: {e}"))?;
                self.start_response(self.host.send_request(request))?
            }
            "runRequest" => {
                self.check_call_budget()?;
                self.start_response(self.host.run_request(text(&a, "target")?.to_owned()))?
            }
            "datasetQuery" => {
                self.check_call_budget()?;
                let params = a["params"].as_array().cloned().unwrap_or_default();
                let query = self.host.dataset_query(text(&a, "dataset")?.to_owned(), text(&a, "sql")?.to_owned(), params);
                self.start(query.map(|r| r.map(|(columns, rows)| json!({ "columns": columns, "rows": rows }))).boxed())?
            }
            "cookies" => Json::Array(self.host.cookies(text(&a, "url")?)?.iter().map(cookie_json).collect()),
            "setCookie" => { self.host.set_cookie(text(&a, "url")?, text(&a, "header")?)?; return Ok(String::new()) }
            "deleteCookie" => { self.host.delete_cookie(text(&a, "url")?, a["name"].as_str())?; return Ok(String::new()) }
            "processEnv" => json!({ "value": self.host.process_env(text(&a, "key")?) }),
            "vaultGet" => json!({ "value": self.host.vault_get(text(&a, "key")?)? }),
            "vaultSet" => { self.host.vault_set(text(&a, "key")?, a["value"].as_str())?; return Ok(String::new()) }
            "dynamic" => json!({ "value": dynvars::generate(text(&a, "name")?) }),
            "uuid" => Json::String(if a["v"] == 7 { new_id() } else { uuid::Uuid::new_v4().to_string() }),
            "random" | "hash" | "hmac" | "pbkdf2" | "aes" => crypto::call(op, &a)?,
            "url" | "schema" | "xml" | "csv" => data::call(op, &a)?,
            _ => bail!("unknown operation {op}"),
        };
        Ok(out.to_string())
    }
}
