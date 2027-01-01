//! Right-hand panel: lint results, outline, drift, docs preview, secret scan, ruleset.
use super::{State, SecretFinding, Tab, editor::severity_color, lint_now, save_ruleset};
use crate::{state::AppState, theme::{self, pal}, widgets::{self, Icon, Kind, code, highlight::Lang}};
use packet_convert::{docs, import, lint::{self, Finding, Severity}};
use packet_core::Collection;
use eframe::egui::{self, RichText, Sense, Ui, vec2};

#[derive(Clone)]
pub struct Operation { pub method: String, pub path: String, pub summary: String, pub line: usize }

const METHODS: [&str; 8] = ["get", "put", "post", "delete", "options", "head", "patch", "trace"];

pub fn outline(text: &str) -> Vec<Operation> {
    let Ok(doc) = serde_yaml_ng::from_str::<serde_json::Value>(text) else { return vec![] };
    let lines: Vec<&str> = text.lines().collect();
    let key_at = |from: usize, key: &str| (from..lines.len()).find(|&i| {
        let t = lines[i].trim_start().trim_start_matches(['{', ' ']);
        let t = t.strip_prefix(['"', '\'']).unwrap_or(t);
        t.strip_prefix(key).is_some_and(|r| r.starts_with(':') || r.starts_with("\":") || r.starts_with("':"))
    });
    let mut out = vec![];
    for (path, item) in doc["paths"].as_object().into_iter().flatten() {
        let start = key_at(0, path).unwrap_or(0);
        for method in METHODS {
            let Some(op) = item.get(method) else { continue };
            let summary = op["summary"].as_str().or_else(|| op["operationId"].as_str()).unwrap_or_default().to_owned();
            out.push(Operation { method: method.to_ascii_uppercase(), path: path.clone(), summary, line: key_at(start + 1, method).unwrap_or(start) + 1 });
        }
    }
    out
}

/// The collection this spec would generate.
fn generated(app: &AppState) -> Result<import::Imported, String> {
    let name = app.apispecs.current.clone().unwrap_or_else(|| "spec.yaml".into());
    import::openapi_with(&name, &app.apispecs.text, &Default::default()).map_err(|e| format!("{e:#}"))
}

pub fn generate(app: &mut AppState) {
    match generated(app) {
        Err(e) => app.toasts.error(e),
        Ok(i) => {
            let names = i.collections.iter().map(|c| c.name.clone()).collect::<Vec<_>>().join(", ");
            let ids: Vec<String> = i.collections.iter().map(|c| c.id.clone()).collect();
            for c in i.collections { app.upsert_collection(c); }
            for e in i.environments {
                let id = e.id.clone();
                app.ws.environments.push(e);
                app.save_environment(&id);
            }
            for w in i.warnings.iter().take(3) { app.log(packet_core::ConsoleEntry::new(packet_core::Level::Warn, w)); }
            app.apispecs.drift_collection = ids.first().cloned();
            app.apispecs.drift = None;
            app.toasts.success(format!("Added collection {names}"));
            if let (Some(id), Some(file)) = (ids.first(), app.apispecs.current.clone()) {
                super::flush(app);
                super::sync::offer_link(app, id.clone(), format!("specs/{file}"), app.apispecs.text.clone());
            }
        }
    }
}

pub fn drift(app: &mut AppState) {
    let Some(c) = app.apispecs.drift_collection.as_ref().and_then(|id| app.collection(id)) else { return };
    app.apispecs.drift = Some(lint::drift(&app.apispecs.text, c).map_err(|e| format!("{e:#}")));
}

/// The chosen collection, or one generated from the open spec.
fn docs_source(app: &AppState) -> Result<Collection, String> {
    generated(app)?.collections.into_iter().next().ok_or_else(|| "The specification produced no collection".into())
}

pub fn preview(app: &mut AppState) {
    app.apispecs.preview = Some(match docs_source(app) { Ok(c) => docs::markdown(&c), Err(e) => format!("**Cannot build a preview:** {e}") });
}

/// Scans workspace files for credentials; matches are reported by position only.
pub fn scan(app: &mut AppState) {
    super::flush(app);
    let root = app.store.root.clone();
    let known = crate::views::git::known_secrets(app);
    app.apispecs.scanning = true;
    app.bg.blocking(move || {
        let mut files: Vec<std::path::PathBuf> = ["globals.json", "datasets.json", "cookies.json", "history.jsonl"].iter().map(|f| root.join(f)).collect();
        for d in ["collections", "environments", "specs", "packages"] {
            files.extend(std::fs::read_dir(root.join(d)).into_iter().flatten().flatten().map(|e| e.path()));
        }
        files.sort();
        let mut out = vec![];
        for f in files {
            let Ok(meta) = std::fs::metadata(&f) else { continue };
            if !meta.is_file() || meta.len() > 8 << 20 { continue; }
            let Ok(text) = std::fs::read_to_string(&f) else { continue };
            let file = f.strip_prefix(&root).unwrap_or(&f).display().to_string();
            let line = |at: usize| text[..at].matches('\n').count() + 1;
            let mut hits: Vec<(usize, String)> = lint::scan_secrets(&text).iter().map(|h| (line(h.start), h.rule.to_string())).collect();
            // Secret variables are expected in environment files; elsewhere their values are copies.
            if !file.starts_with("environments") && !file.starts_with("globals") {
                hits.extend(known.iter().filter_map(|k| text.find(k.as_str())).map(|at| (line(at), "copy of a secret variable or vault value".into())));
            }
            hits.sort();
            hits.dedup();
            out.extend(hits.into_iter().take(50).map(|(line, rule)| SecretFinding { file: file.clone(), line, rule }));
        }
        out
    }, |app, out| { app.apispecs.scanning = false; app.apispecs.secrets = Some(out); });
}

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    let problems = app.apispecs.findings.len();
    widgets::tabs(ui, &mut app.apispecs.tab, &[
        (Tab::Lint, "Lint", if problems == 0 { String::new() } else { problems.to_string() }),
        (Tab::Outline, "Outline", String::new()),
        (Tab::Drift, "Drift", String::new()),
        (Tab::Docs, "Docs", String::new()),
        (Tab::Secrets, "Secrets", String::new()),
        (Tab::Ruleset, "Rules", String::new()),
    ]);
    match app.apispecs.tab {
        Tab::Lint => lint_tab(ui, &mut app.apispecs),
        Tab::Outline => outline_tab(ui, &mut app.apispecs),
        Tab::Drift => drift_tab(ui, app),
        Tab::Docs => docs_tab(ui, app),
        Tab::Secrets => secrets_tab(ui, app),
        Tab::Ruleset => ruleset_tab(ui, app),
    }
}

/// One finding; returns true when clicked.
fn finding(ui: &mut Ui, f: &Finding) -> bool {
    let p = pal(ui.ctx());
    let color = severity_color(&p, f.severity);
    let r = egui::Frame::new().inner_margin(egui::Margin::symmetric(4, 4)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            widgets::chip(ui, match f.severity { Severity::Error => "error", Severity::Warning => "warning", Severity::Info => "info", Severity::Hint => "hint" }, color);
            ui.label(RichText::new(&f.rule).monospace().size(11.5).color(p.dim));
            if let Some(l) = f.line { ui.label(RichText::new(format!("line {l}")).size(11.5).color(p.faint)); }
        });
        ui.add(egui::Label::new(RichText::new(&f.message).size(12.5)).wrap());
    }).response;
    let r = ui.interact(r.rect, ui.next_auto_id(), Sense::click());
    ui.skip_ahead_auto_ids(1);
    if r.hovered() { ui.painter().rect_stroke(r.rect, theme::RADIUS_SMALL, egui::Stroke::new(1.0, p.border_strong), egui::StrokeKind::Inside); }
    r.clicked()
}

fn lint_tab(ui: &mut Ui, s: &mut State) {
    let p = pal(ui.ctx());
    if let Some(e) = &s.lint_error { ui.add(egui::Label::new(RichText::new(e).color(p.error)).wrap().selectable(true)); return; }
    if s.linting && s.findings.is_empty() { ui.spinner(); return; }
    if s.findings.is_empty() { return widgets::empty_state(ui, Icon::Check, "No problems found", "The specification passes the built-in rules and your ruleset."); }
    let count = |sev| s.findings.iter().filter(|f| f.severity == sev).count();
    widgets::hint(ui, &format!("{} errors, {} warnings, {} notes. Click a finding to jump to it.", count(Severity::Error), count(Severity::Warning), count(Severity::Info) + count(Severity::Hint)));
    egui::ScrollArea::vertical().id_salt("lint").auto_shrink(false).show(ui, |ui| {
        for f in &s.findings { if finding(ui, f) { s.jump = f.line; } }
    });
}

fn outline_tab(ui: &mut Ui, s: &mut State) {
    let p = pal(ui.ctx());
    if s.outline.is_empty() { return widgets::empty_state(ui, Icon::Spec, "No operations", "Add entries under `paths` to see them here."); }
    egui::ScrollArea::vertical().id_salt("outline").auto_shrink(false).show(ui, |ui| {
        for op in &s.outline {
            let (rect, r) = widgets::row(ui, 40.0, false);
            widgets::paint_method(ui.painter(), egui::Rect::from_min_size(rect.min + vec2(2.0, 4.0), vec2(40.0, 16.0)), &p, &op.method);
            widgets::paint_text(ui.painter(), egui::pos2(rect.left() + 52.0, rect.top() + 12.0), rect.width() - 58.0, &op.path, theme::mono(12.0), p.text);
            widgets::paint_text(ui.painter(), egui::pos2(rect.left() + 52.0, rect.top() + 29.0), rect.width() - 58.0, &op.summary, theme::ui_font(11.0), p.dim);
            if r.clicked() { s.jump = Some(op.line); }
        }
    });
}

fn drift_tab(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    widgets::hint(ui, "Find requests the specification does not describe, and operations nothing calls.");
    ui.horizontal(|ui| {
        let selected = app.apispecs.drift_collection.as_ref().and_then(|id| app.collection(id)).map_or("Choose a collection".to_string(), |c| c.name.clone());
        crate::widgets::combo("drift").selected_text(selected).show_ui(ui, |ui| {
            for c in &app.ws.collections {
                if ui.selectable_value(&mut app.apispecs.drift_collection, Some(c.id.clone()), &c.name).changed() { app.apispecs.drift = None; }
            }
        });
        ui.add_enabled_ui(app.apispecs.drift_collection.is_some(), |ui| { if widgets::button(ui, Kind::Secondary, Some(Icon::Refresh), "Check drift").clicked() { drift(app); } });
    });
    match &app.apispecs.drift {
        None => {}
        Some(Err(e)) => { ui.add(egui::Label::new(RichText::new(e).color(p.error)).wrap()); }
        Some(Ok(f)) if f.is_empty() => { widgets::chip(ui, "Collection and specification match", p.success); }
        Some(Ok(f)) => {
            let mut jump = None;
            egui::ScrollArea::vertical().id_salt("drift-list").auto_shrink(false).show(ui, |ui| {
                for x in f { if finding(ui, x) { jump = app.apispecs.outline.iter().find(|o| x.path.contains(&o.path.replace('/', "~1"))).map(|o| o.line); } }
            });
            if jump.is_some() { app.apispecs.jump = jump; }
        }
    }
}

fn docs_tab(ui: &mut Ui, app: &mut AppState) {
    ui.horizontal(|ui| {
        if widgets::button(ui, Kind::Secondary, Some(Icon::Refresh), "Preview").clicked() { preview(app); }
        if widgets::button(ui, Kind::Secondary, Some(Icon::Export), "Export HTML").clicked() {
            match docs_source(app) {
                Ok(c) => app.bg.save_as(&format!("{}.html", c.name.replace(['/', '\\', ':'], "-")), docs::html(&c).into_bytes()),
                Err(e) => app.toasts.error(e),
            }
        }
    });
    ui.add_space(4.0);
    let Some(md) = &app.apispecs.preview else { return widgets::empty_state(ui, Icon::Spec, "Documentation", "Preview the documentation generated from this specification, or export it as one self-contained HTML page. Credentials are redacted.") };
    egui::ScrollArea::vertical().id_salt("docs").auto_shrink(false).show(ui, |ui| { egui_commonmark::CommonMarkViewer::new().show(ui, &mut app.apispecs.cache, md); });
}

fn secrets_tab(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    widgets::hint(ui, "Scans collections, environments, specs, packages, data sources, cookies and history for credentials.");
    ui.horizontal(|ui| {
        if app.apispecs.scanning { ui.spinner(); }
        else if widgets::button(ui, Kind::Secondary, Some(Icon::Search), "Scan workspace").clicked() { scan(app); }
    });
    let Some(found) = &app.apispecs.secrets else { return };
    if found.is_empty() { widgets::chip(ui, "No credentials found", p.success); return; }
    widgets::hint(ui, &format!("{} possible secrets. Move them to the vault and reference them as {{{{vault:name}}}}.", found.len()));
    egui::ScrollArea::vertical().id_salt("secrets").auto_shrink(false).show(ui, |ui| {
        for f in found {
            ui.horizontal(|ui| {
                widgets::chip(ui, &f.rule, p.warn);
                if f.file == "cookies.json" || f.file == "history.jsonl" { ui.label(RichText::new("(not committed)").size(11.0).color(p.faint)); }
            });
            let name = app.ws.collections.iter().find(|c| f.file.contains(&c.id)).map(|c| c.name.clone())
                .or_else(|| app.ws.environments.iter().find(|e| f.file.contains(&e.id)).map(|e| e.name.clone()));
            ui.add(egui::Label::new(RichText::new(format!("{}:{}{}", f.file, f.line, name.map(|n| format!("  ({n})")).unwrap_or_default())).monospace().size(11.5)).wrap().selectable(true));
            ui.add_space(6.0);
        }
    });
}

const RULES_HINT: &str = "# Spectral-style rules, added to the built-in ones.\nrules:\n  operation-summary-required:\n    given: $.paths.*.*\n    severity: error\n    then:\n      field: summary\n      function: truthy\n";

fn ruleset_tab(ui: &mut Ui, app: &mut AppState) {
    widgets::hint(ui, "Your own Spectral-style rules, shared by every specification in this workspace.");
    ui.horizontal(|ui| {
        if widgets::button(ui, Kind::Primary, Some(Icon::Save), "Save and lint").clicked() { save_ruleset(app); }
        if app.apispecs.ruleset.is_empty() && widgets::ghost(ui, "Insert example").clicked() { app.apispecs.ruleset = RULES_HINT.into(); }
        if widgets::ghost(ui, "Re-lint").clicked() { lint_now(app); }
    });
    code::Code::new(egui::Id::unique("ruleset"), Lang::Yaml).hint("rules:").show(ui, &mut app.apispecs.ruleset);
}
