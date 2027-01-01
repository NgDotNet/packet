//! Looks through staged content for credentials before it is committed.
use super::{names, AppState};
use crate::widgets::confirm::Confirm;
use packet_core::*;
use packet_engine::git;
use std::path::Path;

/// Literal values that must not reach the history: secret variables, vault entries and `.env` values.
pub fn known_secrets(app: &AppState) -> Vec<String> {
    fn items<'a>(list: &'a [Item], out: &mut Vec<&'a Variable>) {
        for i in list {
            match i {
                Item::Request(r) => out.extend(&r.variables),
                Item::Folder(f) => { out.extend(&f.variables); items(&f.items, out); }
            }
        }
    }
    let mut vars: Vec<&Variable> = app.ws.environments.iter().flat_map(|e| &e.variables).chain(&app.ws.globals).collect();
    for c in &app.ws.collections {
        vars.extend(&c.variables);
        vars.extend(c.environments.iter().flat_map(|e| &e.variables));
        items(&c.items, &mut vars);
    }
    let mut v: Vec<String> = vars.into_iter().filter(|v| v.secret).flat_map(|v| [v.value.clone(), v.initial.clone()]).collect();
    v.extend(app.ws.dotenv.values().chain(app.ws.collection_dotenv.values().flat_map(|m| m.values())).cloned());
    if let Some(vault) = app.engine.vault.lock().as_ref() { v.extend(vault.secrets.iter().map(|s| s.value.clone())); }
    v.retain(|s| s.len() >= 6 && !s.contains("{{"));
    v.sort();
    v.dedup();
    v
}

/// Looks at parsed values too: YAML quoting and block text hide a value from a plain search.
fn yaml_finding(v: &serde_yaml_ng::Value, known: &[String]) -> Option<&'static str> {
    use serde_yaml_ng::Value as Y;
    match v {
        Y::String(s) => known.iter().any(|k| s.contains(k.as_str())).then_some("secret variable or vault value"),
        Y::Sequence(s) => s.iter().find_map(|x| yaml_finding(x, known)),
        Y::Mapping(m) => {
            let literal = |k| v.get(k).and_then(Y::as_str).is_some_and(|s| !s.is_empty() && !s.contains("{{"));
            if v.get("secret").and_then(Y::as_bool) == Some(true) && (literal("value") || literal("initial")) { return Some("secret variable with its value written in the file"); }
            m.values().find_map(|x| yaml_finding(x, known))
        }
        _ => None,
    }
}

pub fn findings(path: &str, text: &str, known: &[String]) -> Option<String> {
    if let Some(why) = names::private_reason(path) { return Some(format!("{path}: {why}")); }
    let line = |at: usize| text[..at].lines().count().max(1);
    if let Some(hit) = packet_convert::lint::scan_secrets(text).first() { return Some(format!("{path}:{} {}", line(hit.start), hit.rule)); }
    known.iter().find_map(|k| text.find(k.as_str()).map(|at| format!("{path}:{} secret variable or vault value", line(at))))
        .or_else(|| (path.ends_with(".yaml") || path.ends_with(".yml")).then(|| serde_yaml_ng::from_str(text).ok()).flatten().and_then(|v| yaml_finding(&v, known)).map(|why| format!("{path}: {why}")))
        .or_else(|| (path == "datasets.json" && serde_json::from_str::<Vec<packet_data::Source>>(text).is_ok_and(|s| s.iter().any(|s| crate::views::data::form::inline_password(&s.url)))).then(|| format!("{path}: database password")))
}

async fn scan(dir: &Path, known: &[String]) -> Result<Vec<String>, String> {
    let names = git::run(dir, &["diff", "--cached", "--name-only", "-z", "--diff-filter=d"]).await.map_err(|e| format!("{e:#}"))?;
    let mut found = vec![];
    for path in names.split('\0').filter(|p| !p.is_empty()) {
        // A blob that is not there (a submodule) has nothing to read.
        let text = git::run(dir, &["show", &format!(":{path}")]).await.unwrap_or_default();
        found.extend(findings(path, &text, known));
    }
    Ok(found)
}

/// Runs `go` if the staged files look clean, otherwise only after the user insists.
pub fn checked(app: &mut AppState, go: impl FnOnce(&mut AppState) + Send + 'static) {
    if app.git.busy.is_some() { return app.toasts.info("Another git operation is still running"); }
    let dir = app.store.root.clone();
    let known = known_secrets(app);
    app.git.busy = Some("Checking for secrets".into());
    app.bg.spawn(async move { scan(&dir, &known).await }, move |app, r| {
        app.git.busy = None;
        match r {
            Err(e) => app.git.error = Some(e),
            Ok(found) if found.is_empty() => go(app),
            Ok(found) => {
                let more = found.len().saturating_sub(8);
                let mut list = found.iter().take(8).cloned().collect::<Vec<_>>().join("\n");
                if more > 0 { list.push_str(&format!("\nand {more} more")); }
                app.confirm = Some(Confirm::new("Possible secrets in staged files", format!("{list}\n\nAnyone with access to the repository will see them. Mark them as secret variables or vault values instead, or commit anyway."), "Commit anyway", go).danger());
            }
        }
    });
}

pub fn commit(app: &mut AppState) {
    let message = app.git.message.trim().to_owned();
    checked(app, move |app| {
        super::op(app, "Committing", false, vec![super::args(&["commit", "-m", &message])], |app, r| {
            if r.is_ok() { app.git.message.clear(); app.git.selected = None; app.toasts.success("Committed"); }
        });
    });
}
