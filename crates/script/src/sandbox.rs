//! The script thread: builds a fresh QuickJS context, runs the code and drives timers and replies.
use std::sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc::{Receiver, RecvTimeoutError}};
use std::time::{Duration, Instant};
use anyhow::{Context as _, anyhow};
use parking_lot::Mutex;
use rquickjs::{Context, Ctx, Function, Object, Runtime, Value, context::EvalOptions};
use serde_json::{Value as Json, json};
use packet_core::{vars::Map, *};
use crate::{Host, Input, Output, Phase, ScriptError, native::{Calls, Native}};

const SOURCES: &[(&str, &str)] = &[
    ("core.js", include_str!("js/core.js")),
    ("assert.js", include_str!("js/assert.js")),
    ("pm.js", include_str!("js/pm.js")),
    ("lodash.js", include_str!("js/lodash.js")),
    ("cryptojs.js", include_str!("js/cryptojs.js")),
    ("moment.js", include_str!("js/moment.js")),
    ("libs.js", include_str!("js/libs.js")),
    ("cheerio.js", include_str!("js/cheerio.js")),
];
const MEMORY_LIMIT: usize = 256 << 20;
const TIMEOUT_MESSAGE: &str = "sandbox: script execution timeout";

struct Limits { deadline: Mutex<Instant>, cancel: Arc<AtomicBool>, interrupted: AtomicBool }
impl Limits {
    fn remaining(&self) -> Duration { self.deadline.lock().saturating_duration_since(Instant::now()) }
    fn expired(&self) -> bool { self.cancel.load(Ordering::Relaxed) || self.remaining().is_zero() }
}

pub(crate) fn execute(input: Input, host: Arc<dyn Host>, calls: Calls, replies: Receiver<(u64, anyhow::Result<Json>)>, cancel: Arc<AtomicBool>) -> Output {
    let timeout = if input.timeout_ms == 0 { 600_000 } else { input.timeout_ms };
    let limits = Arc::new(Limits { deadline: Mutex::new(Instant::now() + Duration::from_millis(timeout)), cancel, interrupted: AtomicBool::new(false) });
    let native = Arc::new(Native::new(host, calls));
    let mut output = Output { scopes: input.scopes.clone(), request: input.request.clone(), ..Default::default() };
    if let Err(e) = drive(&input, &limits, &native, &replies, &mut output) {
        output.error.get_or_insert_with(|| if limits.interrupted.load(Ordering::Relaxed) { TIMEOUT_MESSAGE.into() } else { format!("{e:#}") });
    }
    native.collect(&mut output, limits.interrupted.load(Ordering::Relaxed));
    output
}

fn drive(input: &Input, limits: &Arc<Limits>, native: &Arc<Native>, replies: &Receiver<(u64, anyhow::Result<Json>)>, output: &mut Output) -> anyhow::Result<()> {
    let runtime = Runtime::new()?;
    runtime.set_memory_limit(MEMORY_LIMIT);
    runtime.set_max_stack_size(4 << 20);
    let guard = limits.clone();
    runtime.set_interrupt_handler(Some(Box::new(move || {
        let stop = guard.expired();
        if stop { guard.interrupted.store(true, Ordering::Relaxed); }
        stop
    })));
    runtime.set_host_promise_rejection_tracker(Some(Box::new(|ctx: Ctx, promise: Value, reason: Value, handled: bool| {
        if let Ok(f) = bm_function(&ctx, "rejection") {
            if f.call::<_, ()>((promise, reason, handled)).is_err() { ctx.catch(); }
        }
    })));
    let context = Context::full(&runtime)?;

    let ran = context.with(|ctx| -> anyhow::Result<anyhow::Result<()>> {
        let native = native.clone();
        let call = Function::new(ctx.clone(), move |ctx: Ctx<'_>, op: String, arg: String| -> rquickjs::Result<String> {
            native.call(&op, &arg).map_err(|e| rquickjs::Exception::throw_message(&ctx, &format!("{e:#}")))
        })?;
        ctx.globals().set("__native", call)?;
        for (name, source) in SOURCES {
            eval(&ctx, source).with_context(|| format!("loading {name}"))?;
        }
        bm_function(&ctx, "init")?.call::<_, ()>((ctx.json_parse(init_payload(input).to_string())?,)).map_err(|e| js_error(&ctx, e))?;
        // Sloppy mode, like the scripts were written for; the first line keeps user line numbers off by one only.
        let wrapped = format!("__bm.run(async function () {{\n{}\n}});", input.code);
        // A failure here (syntax error, interrupt) must not lose what already happened.
        Ok(eval_as(&ctx, &wrapped, Some(USER_FILE)))
    })?;

    let result = ran.and_then(|()| event_loop(&context, limits, native, replies));
    if limits.interrupted.load(Ordering::Relaxed) || limits.remaining().is_zero() {
        output.error = Some(TIMEOUT_MESSAGE.into());
    } else if let Err(e) = &result {
        output.error = Some(format!("{e:#}"));
        if let Some(at) = e.downcast_ref::<Located>() {
            output.errors.push(ScriptError { line: at.line, column: at.column, message: at.message.clone(), test: None, ..Default::default() });
        }
    }

    // Results are still wanted after a failure, so give the collection step its own budget.
    *limits.deadline.lock() = Instant::now() + Duration::from_secs(5);
    runtime.set_memory_limit(MEMORY_LIMIT * 2);
    let finished = context.with(|ctx| -> anyhow::Result<String> {
        bm_function(&ctx, "flushRejections")?.call::<_, ()>(()).map_err(|e| js_error(&ctx, e))?;
        bm_function(&ctx, "finish")?.call::<_, String>(()).map_err(|e| js_error(&ctx, e))
    })?;
    apply(input, serde_json::from_str(&finished)?, output)
}

fn event_loop(context: &Context, limits: &Limits, native: &Native, replies: &Receiver<(u64, anyhow::Result<Json>)>) -> anyhow::Result<()> {
    loop {
        // A throwing job leaves the rest queued, so carry on until the queue is empty or time is up.
        context.with(|ctx| while ctx.drain_jobs().is_err() && !limits.expired() {});
        if limits.expired() { return Ok(()); }
        if let Ok((id, result)) = replies.try_recv() {
            settle(context, native, id, result)?;
            continue;
        }
        let delay = context.with(|ctx| bm_function(&ctx, "nextDelay").and_then(|f| f.call::<_, f64>(()).map_err(|e| js_error(&ctx, e))))?;
        if delay == 0.0 {
            context.with(|ctx| bm_function(&ctx, "fireTimer").and_then(|f| f.call::<_, ()>(()).map_err(|e| js_error(&ctx, e))))?;
            continue;
        }
        if delay < 0.0 && native.inflight() == 0 { return Ok(()); }
        let remaining = limits.remaining();
        let wait = if delay < 0.0 { remaining } else { remaining.min(Duration::from_millis(delay.ceil().min(1e12) as u64)) };
        match replies.recv_timeout(wait.min(Duration::from_millis(100))) {
            Ok((id, result)) => settle(context, native, id, result)?,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err(anyhow!("script run was cancelled")),
        }
    }
}

fn settle(context: &Context, native: &Native, id: u64, result: anyhow::Result<Json>) -> anyhow::Result<()> {
    native.finished();
    let payload = match result {
        Ok(value) => json!({ "ok": true, "value": value }),
        Err(e) => json!({ "ok": false, "error": format!("{e:#}") }),
    };
    context.with(|ctx| bm_function(&ctx, "settle")?.call::<_, ()>((id as f64, payload.to_string())).map_err(|e| js_error(&ctx, e)))
}

fn bm_function<'js>(ctx: &Ctx<'js>, name: &str) -> anyhow::Result<Function<'js>> {
    let bm: Object = ctx.globals().get("__bm")?;
    Ok(bm.get(name)?)
}

const USER_FILE: &str = "user_script";

/// An error with a position in the user's code.
#[derive(Debug)]
struct Located { line: u32, column: u32, message: String }
impl std::fmt::Display for Located {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{} (line {}:{})", self.message, self.line, self.column) }
}
impl std::error::Error for Located {}

fn eval(ctx: &Ctx<'_>, source: &str) -> anyhow::Result<()> { eval_as(ctx, source, None) }

fn eval_as(ctx: &Ctx<'_>, source: &str, filename: Option<&str>) -> anyhow::Result<()> {
    let mut options = EvalOptions::default();
    options.strict = false;
    options.filename = filename.map(str::to_owned);
    ctx.eval_with_options::<(), _>(source, options).map_err(|e| js_error(ctx, e))
}

fn js_error(ctx: &Ctx<'_>, error: rquickjs::Error) -> anyhow::Error {
    if !matches!(error, rquickjs::Error::Exception) { return error.into(); }
    let value = ctx.catch();
    let Some(object) = value.as_object() else { return anyhow!("Error: {:?}", value.as_string().and_then(|s| s.to_string().ok()).unwrap_or_default()) };
    let text = |k: &str| object.get::<_, Option<String>>(k).ok().flatten().unwrap_or_default();
    let (name, message, stack) = (text("name"), text("message"), text("stack"));
    let message = format!("{}: {message}", if name.is_empty() { "Error" } else { &name });
    // The wrapper adds one line in front of the user's code.
    let at = stack.split("user_script:").nth(1).and_then(|s| {
        let mut parts = s.split([':', ')', '\n']).map(|p| p.parse::<u32>().ok());
        Some((parts.next()??.checked_sub(1).filter(|n| *n > 0)?, parts.next().flatten().unwrap_or(1)))
    });
    match at { Some((line, column)) => Located { line, column, message }.into(), None => anyhow!(message) }
}

fn pairs(m: &Map) -> Json { m.iter().map(|(k, v)| json!([k, v])).collect() }

pub(crate) fn response_json(r: &Response) -> Json {
    let (body, binary) = match std::str::from_utf8(&r.body) {
        Ok(s) => (s.to_owned(), None),
        Err(_) => (r.text(), Some(base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &r.body))),
    };
    json!({
        "code": r.status, "reason": r.reason,
        "headers": r.headers.iter().map(|h| json!({ "key": h.key, "value": h.value })).collect::<Vec<_>>(),
        "body": body, "bodyBase64": binary, "size": r.body.len(), "responseTime": r.timings.total_ms.round() as i64,
        "cookies": r.cookies.iter().map(crate::native::cookie_json).collect::<Vec<_>>(),
    })
}

fn init_payload(input: &Input) -> Json {
    let s = &input.scopes;
    json!({
        "phase": match input.phase { Phase::PreRequest => "prerequest", Phase::PostResponse => "test" },
        "request": input.request,
        "response": input.response.as_ref().map(response_json),
        "info": {
            "requestName": input.info.request_name, "requestId": input.info.request_id,
            "environmentName": input.info.environment_name, "iteration": input.info.iteration, "iterationCount": input.info.iteration_count, "location": input.info.location,
        },
        "scopes": { "request": pairs(&s.request), "folder": pairs(&s.folder), "local": pairs(&s.local), "data": pairs(&s.data), "environment": pairs(&s.environment), "collection": pairs(&s.collection), "globals": pairs(&s.globals) },
        "packages": input.packages,
    })
}

#[derive(serde::Deserialize)]
struct Finished {
    scopes: std::collections::HashMap<String, Vec<(String, String)>>,
    request: Option<Json>,
    #[serde(rename = "legacyTests")]
    legacy_tests: Vec<(String, bool)>,
    next: Option<Next>,
    skip: bool,
    stop: bool,
    visualizer: Option<Visualizer>,
    error: Option<String>,
    #[serde(rename = "errorAt")]
    error_at: Option<ErrorAt>,
}
#[derive(serde::Deserialize)]
struct ErrorAt { line: u32, column: u32, message: String }
#[derive(serde::Deserialize)]
struct Next { value: Option<String> }
#[derive(serde::Deserialize)]
struct Visualizer { template: String, data: Json, options: Json }

fn apply(input: &Input, mut finished: Finished, output: &mut Output) -> anyhow::Result<()> {
    for (name, target) in [("local", &mut output.scopes.local), ("data", &mut output.scopes.data), ("environment", &mut output.scopes.environment),
        ("collection", &mut output.scopes.collection), ("globals", &mut output.scopes.globals)] {
        if let Some(v) = finished.scopes.remove(name) { *target = v.into_iter().collect(); }
    }
    output.next_request = finished.next.map(|n| n.value);
    output.skip_request = finished.skip;
    output.stop_run = finished.stop;
    if output.error.is_none() {
        output.error = finished.error;
        if let Some(at) = finished.error_at { output.errors.push(ScriptError { line: at.line, column: at.column, message: at.message, ..Default::default() }); }
    }
    output.tests.extend(finished.legacy_tests.into_iter().map(|(name, passed)| TestResult {
        name, passed, skipped: false, error: (!passed).then(|| "AssertionError: expected false to be truthy".into()),
    }));
    if let Some(request) = finished.request {
        match serde_json::from_value::<Request>(request) {
            Ok(r) => output.request = r,
            Err(e) => { output.error.get_or_insert(format!("invalid pm.request: {e}")); }
        }
    }
    if let Some(v) = finished.visualizer {
        match crate::visualizer::render(&v.template, &v.data, &v.options, input.response.as_ref()) {
            Ok(html) => output.visualizer = Some(html),
            Err(e) => { output.error.get_or_insert(format!("visualizer: {e:#}")); }
        }
    }
    Ok(())
}
