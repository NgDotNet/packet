//! `run` and `perf`.
use crate::load::{self, Vars};
use anyhow::{Context, Result};
use packet_core::{vars::{Map, Scopes}, *};
use packet_engine::{perf, runner};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Cancels on Ctrl-C so partial results are still reported.
pub fn interrupt() -> CancellationToken {
    let token = CancellationToken::new();
    let t = token.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() { t.cancel(); }
        // A second interrupt gives up waiting.
        if tokio::signal::ctrl_c().await.is_ok() { std::process::exit(130); }
    });
    token
}

#[derive(clap::Args)]
pub struct RunArgs {
    /// Collection file, or workspace collection name/id
    collection: String,
    #[command(flatten)]
    vars: Vars,
    /// CSV or JSON iteration data
    #[arg(short = 'd', long)]
    iteration_data: Option<String>,
    #[arg(short = 'n', long, default_value_t = 1)]
    iteration_count: u32,
    /// Folder or request (name or id); repeatable
    #[arg(short = 'i', long = "item")]
    items: Vec<String>,
    /// Stop at the first failure
    #[arg(long)]
    bail: bool,
    /// cli, json, junit, html, csv
    #[arg(short, long, value_delimiter = ',', default_value = "cli")]
    reporters: Vec<String>,
    #[arg(long)]
    reporter_json_export: Option<String>,
    #[arg(long)]
    reporter_junit_export: Option<String>,
    #[arg(long)]
    reporter_html_export: Option<String>,
    #[arg(long)]
    reporter_csv_export: Option<String>,
    #[arg(long, default_value_t = 0)]
    delay_request: u64,
    #[arg(long)]
    timeout_request: Option<u64>,
    #[arg(long)]
    timeout_script: Option<u64>,
    #[arg(long)]
    ignore_redirects: bool,
    /// Disable TLS certificate verification
    #[arg(short = 'k', long)]
    insecure: bool,
    #[arg(long)]
    working_dir: Option<String>,
    /// Exit 0 even when tests fail
    #[arg(short = 'x', long)]
    suppress_exit_code: bool,
    #[arg(long)]
    silent: bool,
    /// Write variables changed by scripts back to the workspace
    #[arg(long)]
    persist: bool,
    /// Run requests carrying any of these tags
    #[arg(long, value_delimiter = ',')]
    tags: Vec<String>,
    /// Leave out requests carrying any of these tags
    #[arg(long, value_delimiter = ',')]
    exclude_tags: Vec<String>,
    /// Answer for {{?Label}}; repeatable
    #[arg(long = "prompt", value_name = "LABEL=VALUE")]
    prompts: Vec<String>,
    /// Put headers and bodies into the JSON and HTML reports (known secrets are masked)
    #[arg(long)]
    report_details: bool,
}

/// Applies only what the run changed, so command-line overrides are never saved.
fn changed(stored: &mut Vec<Variable>, before: &Map, after: &Map) -> bool {
    let mut any = false;
    for (k, v) in after {
        if before.get(k) != Some(v) {
            match stored.iter_mut().find(|x| x.enabled && &x.key == k) { Some(x) => x.value = v.clone(), None => stored.push(Variable { key: k.clone(), value: v.clone(), ..Default::default() }) }
            any = true;
        }
    }
    for k in before.keys().filter(|k| !after.contains_key(*k)) {
        stored.retain(|x| !(x.enabled && &x.key == k));
        any = true;
    }
    any
}

fn persist_to(workspace: Option<&str>, env_id: Option<Id>, collection_env: Option<Id>, collection_id: &str, before: &Scopes, after: &Scopes) -> Result<()> {
    let (store, mut ws) = load::workspace_for_write(workspace)?;
    anyhow::ensure!(store.root.is_dir(), "--persist needs an existing workspace");
    if changed(&mut ws.globals, &before.globals, &after.globals) { store.save_misc(&ws)?; }
    ws.active_env = env_id;
    if let Some(e) = collection_env { ws.collection_envs.insert(collection_id.to_owned(), e); }
    let written = packet_engine::write_environment(&mut ws, Some(collection_id), &before.environment, &after.environment);
    if let Some(e) = written.workspace.and_then(|id| ws.environments.iter().find(|e| e.id == id)) { store.save_environment(e)?; }
    else if written.collection.is_none() && before.environment != after.environment { eprintln!("warning: no workspace environment was selected; environment changes were not saved"); }
    if let Some(c) = ws.collections.iter_mut().find(|c| c.id == collection_id) {
        let variables = changed(&mut c.variables, &before.collection, &after.collection);
        if variables || written.collection.is_some() { store.save_collection(c)?; }
    }
    Ok(())
}

fn item_ids(c: &Collection, keys: &[String]) -> Result<Vec<Id>> {
    keys.iter().map(|k| {
        if c.find(k).is_some() { return Ok(k.clone()); }
        let mut found = None;
        c.walk(&mut |_, i| if i.name() == k { found.get_or_insert(i.id().to_owned()); });
        found.with_context(|| format!("no folder or request '{k}' in '{}'", c.name))
    }).collect()
}

pub async fn run(workspace: Option<&str>, a: RunArgs) -> Result<i32> {
    for r in &a.reporters { anyhow::ensure!(["cli", "json", "junit", "html", "csv"].contains(&r.as_str()), "unknown reporter '{r}'"); }
    if a.persist { load::ask_to_convert(&load::workspace_dir(workspace))?; }
    let (store, mut ws) = load::workspace(workspace)?;
    let collection = load::collection(&a.collection, &ws)?;
    a.vars.apply(&mut ws)?;
    a.vars.for_collection(&mut ws, &collection, &a.collection)?;
    let mut settings = a.vars.settings();
    if let Some(t) = a.timeout_request { settings.request.timeout_ms = Some(t); }
    if let Some(t) = a.timeout_script { settings.script_timeout_ms = t; }
    if a.ignore_redirects { settings.request.follow_redirects = Some(false); }
    if a.insecure { settings.request.verify_tls = Some(false); }
    if let Some(d) = a.working_dir { settings.working_dir = d; }
    let engine = load::engine_for(settings, &ws, &store)?;
    let before = packet_engine::scopes_for(&ws, Some(&collection));
    let collection_id = collection.id.clone();
    let env_id = ws.active_env.clone();
    let collection_env = ws.collection_envs.get(&collection_id).cloned();
    let options = runner::Options {
        iterations: a.iteration_count, delay_ms: a.delay_request, data_file: a.iteration_data, requests: item_ids(&collection, &a.items)?,
        stop_on_failure: a.bail, save_responses: false, persist_variables: a.persist,
        tags_include: a.tags, tags_exclude: a.exclude_tags, prompts: load::prompts(&a.prompts)?, report_details: a.report_details, ..Default::default()
    };
    let cli = !a.silent && a.reporters.iter().any(|r| r == "cli");
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let printer = tokio::spawn(async move {
        let mut last = None;
        while let Some(event) = rx.recv().await {
            let runner::Event::Step { name, result, .. } = event else { continue };
            if !result.skipped || result.error.is_none() { last = Some(result.scopes.clone()); }
            if !cli { continue; }
            match &result.response {
                Some(r) => println!("{name}\n  {} {} [{} {}, {:.0} ms]", r.sent.method, r.sent.url, r.status, r.reason, r.timings.total_ms),
                None => println!("{name}{}", if result.skipped { " (skipped)" } else { "" }),
            }
            for t in &result.tests {
                match (&t.error, t.skipped, t.passed) {
                    (_, true, _) => println!("  SKIP {}", t.name),
                    (_, _, true) => println!("  PASS {}", t.name),
                    (e, ..) => println!("  FAIL {} {}", t.name, e.as_deref().unwrap_or_default()),
                }
            }
            if let Some(e) = &result.error { println!("  ERROR {e}"); }
        }
        last
    });
    let report = runner::run(engine, Arc::new(ws), collection, options, tx, interrupt()).await.map_err(|e| {
        let hint = if e.to_string().starts_with("no value for prompt") { " (pass --prompt \"Label=value\")" } else { "" };
        anyhow::anyhow!("{e:#}{hint}")
    })?;
    let last = printer.await?;
    if let (true, Some(after)) = (a.persist, last) {
        let mut before = before;
        // An environment given as a file has no workspace entry to write to.
        let from_file = env_id.is_some() && load::workspace(workspace)?.1.environments.iter().all(|e| Some(&e.id) != env_id.as_ref());
        if from_file && collection_env.is_none() { before.environment = after.environment.clone(); }
        persist_to(workspace, env_id, collection_env, &collection_id, &before, &after)?;
    }
    if cli {
        if let Some(by) = &report.stopped_by { println!("\nThe run was stopped by a script in {by}."); }
        println!("\n{}: {} requests ({} failed), {} tests passed, {} failed, {} skipped, {:.0} ms", report.collection, report.requests, report.failed_requests, report.passed, report.failed, report.skipped, report.duration_ms);
    }
    for format in a.reporters.iter().filter(|r| *r != "cli") {
        let (path, extension) = match format.as_str() {
            "json" => (&a.reporter_json_export, "json"),
            "junit" => (&a.reporter_junit_export, "xml"),
            "html" => (&a.reporter_html_export, "html"),
            _ => (&a.reporter_csv_export, "csv"),
        };
        let path = path.clone().unwrap_or_else(|| format!("packet-report-{}.{extension}", report.started_ms));
        std::fs::write(&path, runner::export(&report, format)?).with_context(|| format!("cannot write '{path}'"))?;
        if !a.silent { eprintln!("wrote {path}"); }
    }
    Ok(i32::from(!a.suppress_exit_code && (report.failed > 0 || report.failed_requests > 0)))
}

#[derive(clap::Args)]
pub struct PerfArgs {
    collection: String,
    #[command(flatten)]
    vars: Vars,
    #[arg(long, alias = "vu-count", default_value_t = 20)]
    peak_vu: u32,
    /// Defaults to the profile's share of the peak
    #[arg(long)]
    base_vu: Option<u32>,
    /// Minutes, or with a suffix: 30s, 2m
    #[arg(short, long, default_value = "1")]
    duration: String,
    /// fixed, ramp-up, spike, peak
    #[arg(short, long, default_value = "ramp-up")]
    profile: String,
    #[arg(long)]
    data_file: Option<String>,
    /// sequential, ordered, random, round-robin
    #[arg(long, default_value = "sequential")]
    data_distribution: String,
    #[arg(short = 'i', long = "item")]
    items: Vec<String>,
    /// e.g. "less_than(p95,500)"; repeatable
    #[arg(long)]
    pass_if: Vec<String>,
    /// Print the report as JSON
    #[arg(long)]
    json: bool,
}

fn seconds(s: &str) -> Result<u64> {
    let (number, unit) = match s.strip_suffix('s') { Some(n) => (n, 1), None => (s.strip_suffix('m').unwrap_or(s), 60) };
    Ok(number.parse::<u64>().with_context(|| format!("bad duration '{s}'"))? * unit)
}

struct Criterion { text: String, function: String, metric: String, limit: f64 }
fn criterion(s: &str) -> Result<Criterion> {
    let bad = || format!("bad --pass-if '{s}'; expected fn(metric,value)");
    let (function, rest) = s.trim().split_once('(').with_context(bad)?;
    let (metric, value) = rest.strip_suffix(')').and_then(|r| r.split_once(',')).with_context(bad)?;
    let (function, metric) = (function.trim(), metric.trim());
    anyhow::ensure!(["less_than", "greater_than", "less_than_eq", "greater_than_eq"].contains(&function), "unknown function '{function}'");
    anyhow::ensure!(["avg", "p90", "p95", "p99", "error_rate", "rps"].contains(&metric), "unknown metric '{metric}'");
    Ok(Criterion { text: s.into(), function: function.into(), metric: metric.into(), limit: value.trim().parse().with_context(bad)? })
}

pub async fn perf(workspace: Option<&str>, a: PerfArgs) -> Result<i32> {
    let criteria: Vec<Criterion> = a.pass_if.iter().map(|s| criterion(s)).collect::<Result<_>>()?;
    let (profile, base_share) = match a.profile.as_str() {
        "fixed" => (perf::Profile::Fixed, 1.0),
        "ramp-up" => (perf::Profile::RampUp, 0.25),
        "spike" => (perf::Profile::Spike, 0.1),
        "peak" => (perf::Profile::Peak, 0.2),
        p => anyhow::bail!("unknown load profile '{p}'"),
    };
    let distribution = match a.data_distribution.as_str() {
        "sequential" => perf::Distribution::Sequential,
        "ordered" => perf::Distribution::Ordered,
        "random" => perf::Distribution::Random,
        "round-robin" => perf::Distribution::RoundRobin,
        d => anyhow::bail!("unknown data distribution '{d}'"),
    };
    let (store, mut ws) = load::workspace(workspace)?;
    let collection = load::collection(&a.collection, &ws)?;
    a.vars.apply(&mut ws)?;
    a.vars.for_collection(&mut ws, &collection, &a.collection)?;
    let engine = load::engine_for(a.vars.settings(), &ws, &store)?;
    let options = perf::Options {
        profile, users: a.peak_vu, base_users: a.base_vu.unwrap_or_else(|| (f64::from(a.peak_vu) * base_share).round().max(1.0) as u32),
        duration_s: seconds(&a.duration)?, data_file: a.data_file, requests: item_ids(&collection, &a.items)?, thresholds: vec![], distribution, pause: None,
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let json = a.json;
    let printer = tokio::spawn(async move {
        while let Some(s) = rx.recv().await {
            let s: perf::Sample = s;
            if !json { println!("{:6.1}s  vu {:4}  {:8.1} req/s  avg {:6.0} ms  p95 {:6.0} ms  errors {:.1}%", s.t_s, s.users, s.rps, s.avg_ms, s.p95_ms, s.error_pct); }
        }
    });
    let report = perf::run(engine, Arc::new(ws), collection, options, tx, interrupt()).await?;
    printer.await?;

    // Overall percentiles come from the samples weighted by their traffic.
    let count: u64 = report.requests.iter().map(|r| r.count).sum();
    let weighted = |f: fn(&perf::PerRequest) -> f64| if count == 0 { 0.0 } else { report.requests.iter().map(|r| f(r) * r.count as f64).sum::<f64>() / count as f64 };
    let value = |metric: &str| match metric {
        "avg" => weighted(|r| r.avg_ms),
        "p90" => weighted(|r| r.p90_ms),
        "p95" => weighted(|r| r.p95_ms),
        "p99" => weighted(|r| r.p99_ms),
        "rps" => report.total as f64 / report.duration_s.max(0.001),
        _ => if report.total == 0 { 0.0 } else { report.errors as f64 * 100.0 / report.total as f64 },
    };
    let failures: Vec<String> = criteria.iter().filter_map(|c| {
        let v = value(&c.metric);
        let ok = match c.function.as_str() { "less_than" => v < c.limit, "greater_than" => v > c.limit, "less_than_eq" => v <= c.limit, _ => v >= c.limit };
        (!ok || report.total == 0).then(|| format!("{} failed: {} = {v:.1}", c.text, c.metric))
    }).collect();
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("\n{} requests, {} errors in {:.0}s", report.total, report.errors, report.duration_s);
        for r in &report.requests {
            println!("  {}: {} calls, avg {:.0} / p90 {:.0} / p95 {:.0} / p99 {:.0} / max {:.0} ms, {} errors", r.name, r.count, r.avg_ms, r.p90_ms, r.p95_ms, r.p99_ms, r.max_ms, r.errors);
            for (kind, n) in &r.error_kinds { println!("    {n} x {kind}"); }
        }
    }
    for f in &failures { eprintln!("{f}"); }
    Ok(i32::from(!failures.is_empty()))
}
