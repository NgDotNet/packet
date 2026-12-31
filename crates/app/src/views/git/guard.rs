//! Looks through staged content for credentials before committing it.
use super::{args, op, AppState};
use crate::widgets::confirm::Confirm;
use packet_engine::git;

/// Literal values that must not reach the history: secret variables and vault entries.
pub fn known_secrets(app: &AppState) -> Vec<String> {
    let mut v: Vec<String> = app.ws.environments.iter().flat_map(|e| &e.variables).chain(&app.ws.globals)
        .chain(app.ws.collections.iter().flat_map(|c| &c.variables))
        .filter(|v| v.secret).flat_map(|v| [v.value.clone(), v.initial.clone()]).collect();
    if let Some(vault) = app.engine.vault.lock().as_ref() { v.extend(vault.secrets.iter().map(|s| s.value.clone())); }
    v.retain(|s| s.len() >= 6 && !s.contains("{{"));
    v
}

pub fn findings(path: &str, text: &str, known: &[String]) -> Option<String> {
    let line = |at: usize| text[..at].lines().count().max(1);
    if let Some(hit) = packet_convert::lint::scan_secrets(text).first() { return Some(format!("{path}:{} {}", line(hit.start), hit.rule)); }
    known.iter().find_map(|k| text.find(k.as_str()).map(|at| format!("{path}:{} secret variable or vault value", line(at))))
        .or_else(|| (path == "datasets.json" && serde_json::from_str::<Vec<packet_data::Source>>(text).is_ok_and(|s| s.iter().any(|s| crate::views::data::form::inline_password(&s.url)))).then(|| format!("{path}: database password")))
}

pub fn commit(app: &mut AppState) {
    let dir = app.store.root.clone();
    let message = app.git.message.trim().to_owned();
    let known = known_secrets(app);
    app.git.busy = Some("Checking for secrets".into());
    app.bg.spawn(async move {
        let names = git::run(&dir, &["diff", "--cached", "--name-only", "-z", "--diff-filter=d"]).await.map_err(|e| format!("{e:#}"))?;
        let mut found = vec![];
        for path in names.split('\0').filter(|p| !p.is_empty()) {
            // Binary or unreadable blobs are skipped.
            if let Ok(text) = git::run(&dir, &["show", &format!(":{path}")]).await {
                found.extend(findings(path, &text, &known));
            }
        }
        Ok::<_, String>(found)
    }, move |app, r| {
        app.git.busy = None;
        match r {
            Err(e) => app.git.error = Some(e),
            Ok(found) if found.is_empty() => run_commit(app, message),
            Ok(found) => {
                let list = found.iter().take(8).cloned().collect::<Vec<_>>().join("\n");
                app.confirm = Some(Confirm::new("Possible secrets in staged files", format!("{list}\n\nAnyone with access to the repository will see them. Mark them as secret vault values instead, or commit anyway."), "Commit anyway", move |app| run_commit(app, message)).danger());
            }
        }
    });
}

fn run_commit(app: &mut AppState, message: String) {
    op(app, "Committing", false, vec![args(&["commit", "-m", &message])], |app, r| {
        if r.is_ok() { app.git.message.clear(); app.git.selected = None; app.toasts.success("Committed"); }
    });
}

