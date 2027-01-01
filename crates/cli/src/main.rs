//! `packet-cli`.
mod load;
mod run;

use anyhow::{Context, Result};
use packet_core::{store::{Store, write_atomic}, *};
use packet_engine::{mcp_http, mcp_server, mock, webhook};
use clap::{Parser, Subcommand};
use std::{io::Write, sync::Arc};

#[derive(Parser)]
#[command(name = "packet-cli", version, about = "Run, test, mock and convert API collections")]
struct Cli {
    /// Workspace name or directory
    #[arg(short, long, global = true)]
    workspace: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run a collection
    Run(run::RunArgs),
    /// Load test a collection
    Perf(run::PerfArgs),
    /// Serve saved examples of a collection or OpenAPI file, or a saved mock, on 127.0.0.1
    Mock {
        /// Collection or OpenAPI/Swagger file, or workspace collection name/id
        #[arg(required_unless_present = "saved")]
        collection: Option<String>,
        /// A mock of the workspace (mock-servers.json), by name or id; its own options apply
        #[arg(long, conflicts_with = "collection")]
        saved: Option<String>,
        /// Print why each response was chosen or rejected
        #[arg(long)]
        trace: bool,
        #[command(flatten)]
        vars: load::Vars,
        #[arg(short, long, default_value_t = 4010)]
        port: u16,
        #[arg(long, default_value_t = 0)]
        delay: u64,
        #[arg(long, default_value_t = 0)]
        jitter: u64,
        /// Percentage of requests that fail
        #[arg(long, default_value_t = 0.0)]
        error_rate: f32,
        #[arg(long, default_value_t = 503)]
        error_status: u16,
        #[arg(long)]
        match_body: bool,
        #[arg(long = "match-header")]
        match_headers: Vec<String>,
        #[arg(long)]
        no_cors: bool,
        /// JSON array of named scenarios
        #[arg(long)]
        scenarios: Option<String>,
        /// Scenario applied when a request names none
        #[arg(long)]
        scenario: Option<String>,
        /// In-memory CRUD per resource path
        #[arg(long)]
        stateful: bool,
        /// JavaScript handler file
        #[arg(long)]
        handler: Option<String>,
    },
    /// Record incoming requests on 127.0.0.1
    Webhook {
        #[arg(short, long, default_value_t = 5010)]
        port: u16,
        #[arg(long, default_value_t = 200)]
        status: u16,
        #[arg(long, default_value = "")]
        body: String,
    },
    /// Query a dataset with SQL
    Query {
        /// Name or id from datasets.json, or a CSV/JSON/XLSX/SQLite file
        dataset: String,
        sql: String,
        #[arg(long = "param")]
        params: Vec<String>,
        /// table, json, csv
        #[arg(short, long, default_value = "table")]
        format: String,
        #[arg(long, default_value_t = 1000)]
        limit: usize,
        #[arg(long)]
        allow_mutations: bool,
    },
    /// Convert a file, ZIP or folder (Postman, Bruno, Insomnia, OpenAPI, HAR, cURL, ...) into the workspace or a directory
    Import {
        file: String,
        /// Write JSON files here instead of into the workspace
        #[arg(short, long)]
        out: Option<std::path::PathBuf>,
    },
    /// Export a collection or environment
    Export {
        item: String,
        /// v21 (Postman), bruno, bruno-zip, opencollection, openapi, environment, native
        #[arg(short, long, default_value = "v21")]
        format: String,
        #[arg(short, long)]
        out: Option<String>,
        /// Bruno formats: also write the workspace environments
        #[arg(long)]
        with_environments: bool,
    },
    /// Convert a workspace of an older Packet to one file per request, or undo that
    Convert {
        /// Put the original files back; the converted ones are moved into the backup folder
        #[arg(long)]
        undo: bool,
    },
    /// Write the workspace to a ZIP archive
    Backup {
        #[arg(short, long)]
        out: std::path::PathBuf,
        /// Also `.env`, cookies, history and secret values, in plain text
        #[arg(long)]
        include_secrets: bool,
    },
    /// Unpack a backup into an empty or new directory
    Restore {
        file: String,
        /// Defaults to the directory of --workspace
        #[arg(long)]
        into: Option<std::path::PathBuf>,
    },
    /// Generate a code snippet for one request
    Codegen {
        /// Collection file/name, or a cURL command with --curl
        source: String,
        #[arg(short, long)]
        request: Option<String>,
        #[arg(short, long)]
        target: Option<String>,
        #[arg(long)]
        curl: bool,
        #[command(flatten)]
        vars: load::Vars,
    },
    /// Lint an OpenAPI file or a collection
    Lint {
        source: String,
        #[arg(long)]
        ruleset: Option<String>,
    },
    /// Generate documentation
    Docs {
        collection: String,
        /// md or html
        #[arg(short, long, default_value = "md")]
        format: String,
        #[arg(short, long)]
        out: Option<String>,
    },
    /// MCP server: over stdio for the workspace, or over HTTP with one tool per request of --collection
    Mcp {
        #[arg(long)]
        collection: Option<String>,
        #[arg(long, default_value_t = 0)]
        port: u16,
        #[command(flatten)]
        vars: load::Vars,
    },
    /// Send one request: a URL, or a request name/id from the workspace
    Send {
        target: String,
        #[arg(short = 'X', long)]
        method: Option<String>,
        #[arg(short = 'H', long = "header")]
        headers: Vec<String>,
        #[arg(short, long)]
        data: Option<String>,
        /// Include status and headers
        #[arg(short, long)]
        include: bool,
        #[arg(short = 'k', long)]
        insecure: bool,
        /// Answer for {{?Label}}; repeatable
        #[arg(long = "prompt", value_name = "LABEL=VALUE")]
        prompts: Vec<String>,
        #[command(flatten)]
        vars: load::Vars,
    },
}

/// Writes to a file or stdout; a closed pipe is not an error.
fn emit(out: Option<&str>, text: &[u8]) -> Result<()> {
    match out {
        Some(path) => std::fs::write(path, text).with_context(|| format!("cannot write '{path}'")),
        None => match std::io::stdout().write_all(text) {
            Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => Err(e.into()),
            _ => Ok(()),
        },
    }
}

fn file_safe(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ') { c } else { '_' }).collect();
    if s.trim().is_empty() { "unnamed".into() } else { s.trim().chars().take(80).collect() }
}

fn import(workspace: Option<&str>, file: &str, out: Option<std::path::PathBuf>) -> Result<()> {
    let imported = load::import_file(file)?;
    for w in &imported.warnings { eprintln!("warning: {w}"); }
    anyhow::ensure!(!imported.collections.is_empty() || !imported.environments.is_empty() || !imported.globals.is_empty(), "nothing in '{file}' could be imported");
    match out {
        Some(dir) => {
            std::fs::create_dir_all(&dir)?;
            let write = |name: String, value: serde_json::Value| -> Result<()> {
                let path = dir.join(name);
                anyhow::ensure!(!path.exists(), "{} already exists", path.display());
                std::fs::write(&path, serde_json::to_vec_pretty(&value)?)?;
                println!("{}", path.display());
                Ok(())
            };
            for c in &imported.collections { write(format!("{}.collection.json", file_safe(&c.name)), serde_json::to_value(c)?)?; }
            for e in &imported.environments { write(format!("{}.environment.json", file_safe(&e.name)), serde_json::to_value(e)?)?; }
            if !imported.globals.is_empty() { write("globals.json".into(), serde_json::to_value(&imported.globals)?)?; }
        }
        None => {
            let dir = load::workspace_dir(workspace);
            load::ask_to_convert(&dir)?;
            std::fs::create_dir_all(&dir)?;
            let (store, mut ws) = Store::open(&dir)?;
            for c in &imported.collections { store.save_collection(c)?; }
            for e in &imported.environments { store.save_environment(e)?; }
            if !imported.globals.is_empty() {
                ws.globals.retain(|v| !imported.globals.iter().any(|n| n.key == v.key));
                ws.globals.extend(imported.globals.clone());
                store.save_misc(&ws)?;
            }
            println!("imported {} ({} collections, {} environments, {} globals) into {}", imported.format, imported.collections.len(), imported.environments.len(), imported.globals.len(), dir.display());
        }
    }
    Ok(())
}

fn export_bruno(c: &Collection, ws: &packet_core::store::Workspace, format: &str, out: Option<&str>, with_environments: bool) -> Result<()> {
    use packet_convert::export as bruno;
    let mut environments = c.environments.clone();
    if with_environments {
        environments.extend(ws.environments.iter().filter(|e| !c.environments.iter().any(|x| x.name == e.name)).cloned());
    }
    let (bytes, warnings) = match format {
        "bruno-zip" => {
            anyhow::ensure!(out.is_some(), "bruno-zip needs --out <file.zip>");
            bruno::bruno_zip(c, &environments)?
        }
        "bruno" => { let (t, w) = bruno::bruno_json(c, &environments); (t.into_bytes(), w) }
        _ => { let (t, w) = bruno::opencollection(c, &environments); (t.into_bytes(), w) }
    };
    for w in warnings { eprintln!("warning: {w}"); }
    emit(out, &bytes)
}

fn backup(workspace: Option<&str>, out: &std::path::Path, include_secrets: bool) -> Result<()> {
    let (store, ws) = load::workspace(workspace)?;
    anyhow::ensure!(store.root.is_dir(), "no workspace at {}", store.root.display());
    anyhow::ensure!(!out.exists(), "{} already exists", out.display());
    write_atomic(out, &store.backup_zip(include_secrets)?)?;
    println!("wrote {}", out.display());
    let typed = packet_core::store::typed_credentials(&ws.collections);
    if !include_secrets && !typed.is_empty() {
        eprintln!("warning: credentials typed straight into {} item(s) are still in the backup:", typed.len());
        for name in typed { eprintln!("  {name}"); }
    }
    Ok(())
}

fn codegen(workspace: Option<&str>, source: &str, request: Option<String>, target: Option<String>, curl: bool, vars: load::Vars) -> Result<()> {
    let targets = packet_convert::codegen::TARGETS;
    let Some(target) = target else {
        for t in targets { println!("{}\t{}", t.id, t.label); }
        return Ok(());
    };
    let (_, mut ws) = load::workspace(workspace)?;
    vars.apply(&mut ws)?;
    let (located, scopes) = if curl {
        let request = packet_convert::import::curl(source)?;
        (Located { auth: request.auth.clone(), request, ..Default::default() }, packet_engine::scopes_for(&ws, None))
    } else {
        let c = load::collection(source, &ws)?;
        let key = request.context("--request is required")?;
        let mut id = c.find(&key).map(|i| i.id().to_owned());
        c.walk(&mut |_, i| if matches!(i, Item::Request(_)) && i.name() == key { id.get_or_insert(i.id().to_owned()); });
        let located = id.and_then(|id| c.locate(&id)).with_context(|| format!("no request '{key}'"))?;
        (located, packet_engine::scopes_for(&ws, Some(&c)))
    };
    let request = load::engine(Store::load_settings(), &ws)?.prepare(&located, &scopes)?;
    println!("{}", packet_convert::codegen::generate(&target, &request)?);
    Ok(())
}

fn lint(workspace: Option<&str>, source: &str, ruleset: Option<String>) -> Result<i32> {
    use packet_convert::lint::Severity;
    let ruleset = ruleset.map(|p| load::read(&p)).transpose()?;
    let text = if std::path::Path::new(source).is_file() { Some(load::read(source)?) } else { None };
    let is_spec = text.as_ref().is_some_and(|t| {
        let head: String = t.lines().filter(|l| { let l = l.trim_start(); l.starts_with("openapi") || l.starts_with("swagger") || l.starts_with("\"openapi\"") || l.starts_with("\"swagger\"") || l.starts_with('{') }).take(5).collect();
        head.contains("openapi") || head.contains("swagger")
    });
    let findings = match (&text, is_spec) {
        (Some(t), true) => packet_convert::lint::openapi(t, ruleset.as_deref())?,
        _ => {
            anyhow::ensure!(ruleset.is_none(), "--ruleset applies to OpenAPI files");
            packet_convert::lint::collection(&load::collection(source, &load::workspace(workspace)?.1)?)
        }
    };
    for f in &findings {
        println!("{:?}\t{}\t{}{}\t{}", f.severity, f.rule, f.path, f.line.map(|l| format!(":{l}")).unwrap_or_default(), f.message);
    }
    println!("{} findings", findings.len());
    Ok(i32::from(findings.iter().any(|f| f.severity == Severity::Error)))
}

async fn query(workspace: Option<&str>, dataset: String, sql: String, params: Vec<String>, format: &str, limit: usize, allow_mutations: bool) -> Result<()> {
    use packet_data::{Kind, Source};
    let (store, ws) = load::workspace(workspace)?;
    let mut engine = load::engine_for(Store::load_settings(), &ws, &store)?;
    let path = std::path::Path::new(&dataset);
    if path.is_file() && !engine.datasets.iter().any(|s| s.id == dataset || s.name == dataset) {
        let kind = match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
            Some("csv" | "tsv") => Kind::Csv,
            Some("json") => Kind::Json,
            Some("xlsx") => Kind::Xlsx,
            Some("db" | "sqlite" | "sqlite3") => Kind::Sqlite,
            _ => anyhow::bail!("cannot tell the dataset kind of '{dataset}'"),
        };
        let delimiter = if dataset.to_ascii_lowercase().ends_with(".tsv") { "\t".into() } else { String::new() };
        engine.datasets = Arc::new(vec![Source { id: dataset.clone(), name: dataset.clone(), kind, url: dataset.clone(), table: "data".into(), delimiter, ..Default::default() }]);
    }
    // Numbers and booleans are passed typed; anything else is text.
    let params = params.iter().map(|p| serde_json::from_str(p).unwrap_or_else(|_| serde_json::Value::from(p.as_str()))).collect();
    let table = engine.query_dataset(&dataset, &packet_data::Query { sql, params, row_limit: limit, allow_mutations, ..Default::default() }).await?;
    match format {
        "json" | "csv" => emit(None, packet_data::export(&table, format)?.as_bytes())?,
        "table" => {
            let cell = |v: &serde_json::Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
            let mut out = format!("{}\n", table.columns.join("\t"));
            for row in &table.rows { out.push_str(&format!("{}\n", row.iter().map(cell).collect::<Vec<_>>().join("\t"))); }
            emit(None, out.as_bytes())?;
        }
        f => anyhow::bail!("unknown format '{f}'"),
    }
    if table.truncated { eprintln!("result truncated at {limit} rows"); }
    Ok(())
}

struct SendArgs { target: String, method: Option<String>, headers: Vec<String>, data: Option<String>, include: bool, insecure: bool, prompts: Vec<String>, vars: load::Vars }

async fn send(workspace: Option<&str>, a: SendArgs) -> Result<i32> {
    let (store, mut ws) = load::workspace(workspace)?;
    a.vars.apply(&mut ws)?;
    let mut found = None;
    for c in &ws.collections {
        let mut id = c.find(&a.target).map(|i| i.id().to_owned());
        c.walk(&mut |_, i| if matches!(i, Item::Request(_)) && i.name() == a.target { id.get_or_insert(i.id().to_owned()); });
        if let Some(l) = id.and_then(|id| c.locate(&id)) { found = Some((l, Some(c.clone()))); break; }
    }
    let (mut located, collection) = match found {
        Some(x) => x,
        None => {
            anyhow::ensure!(a.target.contains("://") || a.target.contains('.') || a.target.starts_with("localhost") || a.target.contains("{{"), "no request '{}' in the workspace", a.target);
            let (url, query) = a.target.split_once('?').unwrap_or((&a.target, ""));
            let params = url::form_urlencoded::parse(query.as_bytes()).map(|(k, v)| KeyValue::new(k, v)).collect();
            let url = if url.contains("://") || url.starts_with("{{") { url.to_owned() } else { format!("http://{url}") };
            let request = Request { url, params, method: if a.data.is_some() { "POST".into() } else { "GET".into() }, ..Default::default() };
            (Located { auth: Auth::None, request, ..Default::default() }, None)
        }
    };
    if let Some(m) = a.method { located.request.method = m.to_ascii_uppercase(); }
    for h in &a.headers {
        let (k, v) = h.split_once(':').with_context(|| format!("expected 'Name: value', got '{h}'"))?;
        located.request.headers.retain(|x| !x.key.eq_ignore_ascii_case(k.trim()));
        located.request.headers.push(KeyValue::new(k.trim(), v.trim()));
    }
    if let Some(d) = a.data {
        let text = match d.strip_prefix('@') { Some(path) => load::read(path)?, None => d };
        let lang = if text.trim_start().starts_with(['{', '[']) { RawLang::Json } else { RawLang::Text };
        located.request.body = Body::Raw { lang, text };
    }
    if let Some(c) = &collection { a.vars.for_collection(&mut ws, c, "")?; } else { a.vars.for_collection(&mut ws, &Collection::default(), "")?; }
    let mut settings = a.vars.settings();
    if a.insecure { settings.request.verify_tls = Some(false); }
    let engine = load::engine_for(settings, &ws, &store)?;
    let mut scopes = packet_engine::scopes_for(&ws, collection.as_ref());
    scopes.prompts = load::prompts(&a.prompts)?;
    let info = packet_script::Info { request_name: located.request.name.clone(), request_id: located.request.id.clone(), iteration_count: 1, location: located.path.clone(), ..Default::default() };
    let result = engine.send(located, scopes, info, Arc::new(ws), run::interrupt()).await;
    if let Some(e) = &result.error { eprintln!("error: {e}"); }
    for t in &result.tests { eprintln!("{} {}", if t.skipped { "SKIP" } else if t.passed { "PASS" } else { "FAIL" }, t.name); }
    let Some(r) = &result.response else { return Ok(1) };
    if a.include {
        let mut head = format!("{} {} {}\n", r.net.http_version, r.status, r.reason);
        for h in &r.headers { head.push_str(&format!("{}: {}\n", h.key, h.value)); }
        head.push('\n');
        emit(None, head.as_bytes())?;
    }
    emit(None, &r.body)?;
    Ok(i32::from(result.error.is_some() || result.tests.iter().any(|t| !t.passed && !t.skipped)))
}

async fn serve_log(rx: &mut tokio::sync::mpsc::UnboundedReceiver<mock::Hit>, trace: bool, cancel: tokio_util::sync::CancellationToken) {
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            Some(h) = rx.recv() => {
                println!("{} {} -> {} {}", h.method, h.path, h.status, h.matched.unwrap_or_default());
                if trace { for line in &h.trace { println!("    {line}"); } }
            }
        }
    }
}

async fn dispatch(cli: Cli) -> Result<i32> {
    let workspace = cli.workspace.as_deref();
    match cli.command {
        Command::Run(a) => return run::run(workspace, a).await,
        Command::Perf(a) => return run::perf(workspace, a).await,
        Command::Mock { collection, saved, trace, vars, port, delay, jitter, error_rate, error_status, match_body, match_headers, no_cors, scenarios, scenario, stateful, handler } => {
            let (_, mut ws) = load::workspace(workspace)?;
            vars.apply(&mut ws)?;
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let cancel = run::interrupt();
            if let Some(wanted) = saved {
                let dir = load::workspace_dir(workspace);
                let d = mock::load(&dir)?.into_iter().find(|d| d.name == wanted || d.id == wanted).with_context(|| format!("no mock '{wanted}' in {}", dir.display()))?;
                let addr = mock::start_definition(&d, &dir, &ws, tx, cancel.clone()).await?;
                eprintln!("mock '{}' listening on http://{addr}", d.name);
                serve_log(&mut rx, trace, cancel).await;
                return Ok(0);
            }
            let spec = collection.context("a collection is required")?;
            let c = load::collection(&spec, &ws)?;
            vars.for_collection(&mut ws, &c, &spec)?;
            let scenarios = match scenarios { Some(p) => serde_json::from_str(&load::read(&p)?).with_context(|| format!("'{p}' is not a list of scenarios"))?, None => vec![] };
            let options = mock::Options { port, delay_ms: delay, jitter_ms: jitter, error_rate_pct: error_rate, error_status, match_body, match_headers, cors: !no_cors,
                scenarios, default_scenario: scenario.unwrap_or_default(), stateful, handler: handler.map(|p| load::read(&p)).transpose()?.unwrap_or_default(), ..Default::default() };
            let addr = mock::start(c.clone(), packet_engine::scopes_for(&ws, Some(&c)), options, tx, cancel.clone()).await?;
            eprintln!("mock of '{}' listening on http://{addr}", c.name);
            serve_log(&mut rx, trace, cancel).await;
        }
        Command::Webhook { port, status, body } => {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let cancel = run::interrupt();
            let addr = webhook::start(webhook::Options { port, status, body, headers: vec![] }, tx, cancel.clone()).await?;
            eprintln!("webhook listening on http://{addr}");
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    Some(entry) = rx.recv() => emit(None, format!("{}\n", serde_json::to_string(&entry.request)?).as_bytes())?,
                }
            }
        }
        Command::Query { dataset, sql, params, format, limit, allow_mutations } => query(workspace, dataset, sql, params, &format, limit, allow_mutations).await?,
        Command::Import { file, out } => import(workspace, &file, out)?,
        Command::Export { item, format, out, with_environments } => {
            let (_, ws) = load::workspace(workspace)?;
            if matches!(format.as_str(), "bruno" | "bruno-zip" | "opencollection") {
                export_bruno(&load::collection(&item, &ws)?, &ws, &format, out.as_deref(), with_environments)?;
                return Ok(0);
            }
            anyhow::ensure!(!with_environments, "--with-environments applies to the Bruno formats");
            let warned = |(text, warnings): (String, Vec<String>)| { for w in warnings { eprintln!("warning: {w}"); } text };
            let text = match format.as_str() {
                "v21" => warned(packet_convert::export::collection_v21_with_warnings(&load::collection(&item, &ws)?)),
                "openapi" => packet_convert::export::openapi(&load::collection(&item, &ws)?),
                "environment" => packet_convert::export::environment(&load::environment(&item, &ws)?),
                "native" => serde_json::to_string_pretty(&load::collection(&item, &ws)?)?,
                f => anyhow::bail!("unknown export format '{f}'"),
            };
            emit(out.as_deref(), text.as_bytes())?;
        }
        Command::Convert { undo } => {
            let dir = load::workspace_dir(workspace);
            anyhow::ensure!(dir.is_dir(), "no workspace at {}", dir.display());
            if undo {
                let done = Store::undo_migration(&dir)?;
                println!("put back {} original files; {} converted ones are in the backup folder", done.restored.len(), done.moved_aside.len());
            } else if !Store::needs_conversion(&dir) {
                println!("{} is already in the current format", dir.display());
            } else {
                let (store, ws) = Store::open(&dir)?;
                for p in store.problems() { eprintln!("warning: {}: {}", p.path.display(), p.message); }
                println!("converted {} collections and {} environments; the originals are in {}", ws.collections.len(), ws.environments.len(), dir.join("backup").display());
                println!("older Packet versions cannot read the new files. The backup keeps secret values in plain text: delete it once you no longer need it");
            }
        }
        Command::Backup { out, include_secrets } => backup(workspace, &out, include_secrets)?,
        Command::Restore { file, into } => {
            let dir = match into {
                Some(d) => d,
                None => load::workspace_dir(Some(workspace.context("say where to restore: --into <directory> or -w <workspace>")?)),
            };
            let bytes = std::fs::read(&file).with_context(|| format!("cannot read '{file}'"))?;
            Store::restore_zip(&bytes, &dir)?;
            println!("restored into {}", dir.display());
        }
        Command::Codegen { source, request, target, curl, vars } => codegen(workspace, &source, request, target, curl, vars)?,
        Command::Lint { source, ruleset } => return lint(workspace, &source, ruleset),
        Command::Docs { collection, format, out } => {
            let c = load::collection(&collection, &load::workspace(workspace)?.1)?;
            let text = match format.as_str() {
                "md" | "markdown" => packet_convert::docs::markdown(&c),
                "html" => packet_convert::docs::html(&c),
                f => anyhow::bail!("unknown documentation format '{f}'"),
            };
            emit(out.as_deref(), text.as_bytes())?;
        }
        Command::Mcp { collection, port, vars } => {
            // Without --collection the tools edit the workspace.
            let (store, mut ws) = if collection.is_some() { load::workspace(workspace)? } else { load::workspace_for_write(workspace)? };
            match collection {
                Some(spec) => {
                    let c = load::collection(&spec, &ws)?;
                    vars.apply(&mut ws)?;
                    let engine = load::engine(Store::load_settings(), &ws)?;
                    if !ws.collections.iter().any(|x| x.id == c.id) { ws.collections.push(c.clone()); }
                    let cancel = run::interrupt();
                    let source = mcp_http::Source::Collection { collection: Box::new(c), exclude: vec![], names: Default::default() };
                    let (addr, _log) = mcp_http::serve(engine, Arc::new(ws), source, mcp_http::Options { port, ..Default::default() }, cancel.clone()).await?;
                    eprintln!("MCP server listening on http://{addr}/mcp");
                    cancel.cancelled().await;
                }
                None => {
                    // Variable overrides would be written back to the workspace by edits, so they are refused here.
                    anyhow::ensure!(vars.environment.is_none() && vars.globals.is_none() && vars.env_var.is_empty() && vars.global_var.is_empty(), "variable options need --collection");
                    std::fs::create_dir_all(&store.root)?;
                    mcp_server::serve_stdio(load::engine(Store::load_settings(), &ws)?, store, ws).await?;
                }
            }
        }
        Command::Send { target, method, headers, data, include, insecure, prompts, vars } => {
            return send(workspace, SendArgs { target, method, headers, data, include, insecure, prompts, vars }).await;
        }
    }
    Ok(0)
}

#[tokio::main]
async fn main() {
    let code = match dispatch(Cli::parse()).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            2
        }
    };
    let _ = std::io::stdout().flush();
    // Stdin reads cannot be cancelled and would otherwise keep the process alive.
    std::process::exit(code);
}
