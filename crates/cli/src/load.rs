//! Finding collections, environments and the engine for a command.
use anyhow::{Context, Result};
use packet_core::{store::{Store, Workspace}, vault::Vault, *};
use packet_engine::Engine;
use std::{path::Path, sync::Arc};

pub fn workspace_dir(name: Option<&str>) -> std::path::PathBuf {
    match name {
        Some(n) if Path::new(n).is_dir() || n.contains(std::path::MAIN_SEPARATOR) => n.into(),
        Some(n) => Store::app_dir().join("workspaces").join(n),
        None => Store::app_dir().join("workspaces").join(Store::list_workspaces().first().map_or("default", String::as_str)),
    }
}

/// The named workspace, read without writing or migrating anything. An unnamed one that does not exist is just
/// empty, so file-only commands work anywhere.
pub fn workspace(name: Option<&str>) -> Result<(Store, Workspace)> { open(name, Store::open_read_only) }

/// Only for commands that save. Converting an old workspace is the user's decision, so it is refused here.
pub fn workspace_for_write(name: Option<&str>) -> Result<(Store, Workspace)> {
    ask_to_convert(&workspace_dir(name))?;
    open(name, Store::open)
}
pub fn ask_to_convert(dir: &Path) -> Result<()> {
    anyhow::ensure!(!Store::needs_conversion(dir), "{} was made by an older Packet and nothing was saved. Convert it first with `packet-cli convert`; the originals are kept in its backup folder", dir.display());
    Ok(())
}

fn open(name: Option<&str>, how: fn(std::path::PathBuf) -> Result<(Store, Workspace)>) -> Result<(Store, Workspace)> {
    let dir = workspace_dir(name);
    if !dir.is_dir() {
        anyhow::ensure!(name.is_none(), "no workspace at {}", dir.display());
        return Ok((Store { root: dir }, Workspace::default()));
    }
    how(dir.clone()).with_context(|| format!("cannot open workspace {}", dir.display()))
}

pub fn read(path: &str) -> Result<String> { std::fs::read_to_string(path).with_context(|| format!("cannot read '{path}'")) }

fn file_name(path: &str) -> String { Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() }

/// A file, a ZIP archive or a collection folder in any importable format.
pub fn import_file(path: &str) -> Result<packet_convert::import::Imported> {
    if Path::new(path).is_dir() { return packet_convert::import::import_dir(Path::new(path)); }
    packet_convert::import::import_bytes(&file_name(path), &std::fs::read(path).with_context(|| format!("cannot read '{path}'"))?)
}

/// A folder that is a Bruno or OpenCollection collection.
fn collection_folder(spec: &str) -> bool { ["bruno.json", "opencollection.yml", "opencollection.yaml"].iter().any(|f| Path::new(spec).join(f).is_file()) }

fn native<T: serde::de::DeserializeOwned>(text: &str, key: &str) -> Option<T> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    // Other formats also parse with all-default fields, so require the native shape.
    let ok = v.get("id").is_some_and(|x| x.is_string()) && v.get(key).is_some_and(|x| x.is_array());
    if ok { serde_json::from_value(v).ok() } else { None }
}

/// A collection file (native or any importable format), or a workspace collection by id or name.
pub fn collection(spec: &str, ws: &Workspace) -> Result<Collection> {
    if Path::new(spec).is_file() || collection_folder(spec) {
        if let Some(c) = read(spec).ok().and_then(|t| native::<Collection>(&t, "items")) { return Ok(c); }
        let imported = import_file(spec)?;
        for w in &imported.warnings { eprintln!("warning: {w}"); }
        return imported.collections.into_iter().next().with_context(|| format!("'{spec}' contains no collection"));
    }
    ws.collections.iter().find(|c| c.id == spec || c.name == spec).cloned().with_context(|| format!("'{spec}' is neither a file nor a collection in this workspace"))
}

pub fn environment(spec: &str, ws: &Workspace) -> Result<Environment> {
    if Path::new(spec).is_file() {
        if let Some(e) = native::<Environment>(&read(spec)?, "variables") { return Ok(e); }
        let imported = import_file(spec)?;
        return imported.environments.into_iter().next().or_else(|| (!imported.globals.is_empty()).then(|| Environment { variables: imported.globals, ..Default::default() }))
            .with_context(|| format!("'{spec}' contains no environment"));
    }
    ws.environments.iter().find(|e| e.id == spec || e.name == spec).cloned().with_context(|| format!("no environment '{spec}'"))
}

fn pairs(into: &mut Vec<Variable>, pairs: &[String]) -> Result<()> {
    for p in pairs {
        let (k, v) = p.split_once('=').with_context(|| format!("expected key=value, got '{p}'"))?;
        into.retain(|x| x.key != k);
        into.push(Variable { key: k.into(), value: v.into(), ..Default::default() });
    }
    Ok(())
}

#[derive(clap::Args, Clone, Default)]
pub struct Vars {
    /// Environment file or name
    #[arg(short, long)]
    pub environment: Option<String>,
    /// Globals file
    #[arg(short, long)]
    pub globals: Option<String>,
    #[arg(long = "env-var", value_name = "KEY=VALUE")]
    pub env_var: Vec<String>,
    #[arg(long = "global-var", value_name = "KEY=VALUE")]
    pub global_var: Vec<String>,
    /// Environment of the collection (name or id)
    #[arg(long)]
    pub collection_env: Option<String>,
    /// .env file behind {{process.env.NAME}}; repeatable, after the one next to a collection file
    #[arg(long = "env-file", value_name = "FILE")]
    pub env_file: Vec<String>,
    /// Let {{process.env.NAME}} read operating system variables
    #[arg(long)]
    pub os_env: bool,
}

impl Vars {
    pub fn apply(&self, ws: &mut Workspace) -> Result<()> {
        if let Some(g) = &self.globals { ws.globals = environment(g, ws)?.variables; }
        let mut env = match &self.environment {
            Some(e) => Some(environment(e, ws)?),
            None => ws.active_env.as_ref().and_then(|id| ws.environments.iter().find(|e| &e.id == id)).cloned(),
        };
        if !self.env_var.is_empty() { pairs(&mut env.get_or_insert_with(Environment::default).variables, &self.env_var)?; }
        pairs(&mut ws.globals, &self.global_var)?;
        ws.active_env = env.map(|env| {
            let id = env.id.clone();
            ws.environments.retain(|e| e.id != id);
            ws.environments.push(env);
            id
        });
        Ok(())
    }

    pub fn settings(&self) -> AppSettings {
        let mut s = Store::load_settings();
        s.use_os_env |= self.os_env;
        s
    }

    /// What depends on the collection: its environment and `.env` files. The collection joins `ws` if it came from a file.
    pub fn for_collection(&self, ws: &mut Workspace, c: &Collection, spec: &str) -> Result<()> {
        if !ws.collections.iter().any(|x| x.id == c.id) { ws.collections.push(c.clone()); }
        if let Some(wanted) = &self.collection_env {
            let env = c.environments.iter().find(|e| &e.id == wanted || &e.name == wanted).with_context(|| format!("collection '{}' has no environment '{wanted}'", c.name))?;
            ws.collection_envs.insert(c.id.clone(), env.id.clone());
        }
        let beside = if Path::new(spec).is_file() { Some(Path::new(spec).with_file_name(".env")) } else { collection_folder(spec).then(|| Path::new(spec).join(".env")) };
        let beside = beside.filter(|p| p.is_file());
        for path in beside.into_iter().chain(self.env_file.iter().map(Into::into)) {
            let text = std::fs::read_to_string(&path).with_context(|| format!("cannot read '{}'", path.display()))?;
            ws.dotenv.extend(dotenv(&text));
        }
        Ok(())
    }
}

/// `KEY=value` lines; `#` comments, `export` and quotes are understood.
fn dotenv(text: &str) -> impl Iterator<Item = (String, String)> {
    text.trim_start_matches('\u{feff}').lines().filter_map(|line| {
        let line = line.trim();
        let (k, v) = line.strip_prefix("export ").unwrap_or(line).split_once('=')?;
        let (k, v) = (k.trim(), v.trim());
        if k.is_empty() || k.starts_with('#') { return None; }
        let value = match v.chars().next() {
            Some(q @ ('"' | '\'')) if v.len() > 1 && v.ends_with(q) => {
                let inner = &v[1..v.len() - 1];
                if q == '"' { inner.replace("\\n", "\n") } else { inner.to_owned() }
            }
            _ => v.split(" #").next().unwrap_or_default().trim_end().to_owned(),
        };
        Some((k.to_owned(), value))
    })
}

/// `Label=value` answers for `{{?Label}}`.
pub fn prompts(list: &[String]) -> Result<packet_core::vars::Map> {
    list.iter().map(|p| {
        let (k, v) = p.split_once('=').with_context(|| "expected --prompt \"Label=value\"".to_owned())?;
        Ok((k.trim().to_owned(), v.to_owned()))
    }).collect()
}

/// Data sources live in `<workspace>/datasets.json`.
pub fn datasets(dir: &Path) -> Result<Vec<packet_data::Source>> {
    let path = dir.join("datasets.json");
    if !path.is_file() { return Ok(vec![]); }
    serde_json::from_str(&std::fs::read_to_string(&path)?).with_context(|| format!("{} is not a list of data sources", path.display()))
}

/// The vault is opened only when `PACKET_VAULT_PASSPHRASE` is set.
pub fn engine(settings: AppSettings, ws: &Workspace) -> Result<Engine> {
    let jar = packet_net::cookies::Jar::default();
    *jar.0.write() = ws.cookies.clone();
    let vault = match std::env::var("PACKET_VAULT_PASSPHRASE") {
        Ok(p) => {
            let path = Store::app_dir().join("vault.json");
            anyhow::ensure!(Vault::exists(&path), "no vault at {}", path.display());
            Some(Vault::unlock(&path, &p)?)
        }
        Err(_) => None,
    };
    Ok(Engine::new(settings, jar, Arc::new(parking_lot::Mutex::new(vault))))
}

/// `engine` plus the workspace's data sources.
pub fn engine_for(settings: AppSettings, ws: &Workspace, store: &Store) -> Result<Engine> {
    let mut e = engine(settings, ws)?;
    e.datasets = Arc::new(datasets(&store.root)?);
    Ok(e)
}
