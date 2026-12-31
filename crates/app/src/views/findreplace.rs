//! Workspace-wide search and replace over saved entities.
use crate::{state::{AppState, TabKind}, theme::pal, widgets::{self, confirm::Confirm}};
use packet_core::{store::Workspace, *};
use eframe::egui::{self, RichText, Ui};
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind { Collection, Folder, Request, Example, Environment, Globals }

#[derive(Clone)]
pub struct Hit { pub key: String, pub kind: Kind, pub title: String, pub count: usize, pub preview: String, pub open: Option<(String, Option<String>)> }

#[derive(Default)]
pub struct State { pub query: String, pub replace: String, pub regex: bool, pub case_sensitive: bool, pub skip: HashSet<Id>, pub hits: Vec<Hit>, pub searched: bool, pub unchecked: [bool; 6] }

const KINDS: [(Kind, &str); 6] = [(Kind::Collection, "Collections"), (Kind::Folder, "Folders"), (Kind::Request, "Requests"), (Kind::Example, "Examples"), (Kind::Environment, "Environments"), (Kind::Globals, "Globals")];

struct Entity<'a> { key: String, kind: Kind, title: String, open: Option<(String, Option<String>)>, fields: Vec<&'a mut String> }

fn kvs<'a>(v: &'a mut [KeyValue], out: &mut Vec<&'a mut String>) { for x in v { out.push(&mut x.key); out.push(&mut x.value); out.push(&mut x.description); } }
fn vars<'a>(v: &'a mut [Variable], out: &mut Vec<&'a mut String>) { for x in v { out.push(&mut x.key); if !x.secret { out.push(&mut x.value); out.push(&mut x.initial); } out.push(&mut x.description); } }

/// The request's text fields, plus its examples borrowed separately.
fn request_fields(r: &mut Request) -> (Vec<&mut String>, &mut Vec<Example>) {
    let Request { name, method, url, docs, scripts, params, path_vars, headers, body, examples, .. } = r;
    let mut f = vec![name, method, url, docs, &mut scripts.pre_request, &mut scripts.post_response];
    kvs(params, &mut f);
    kvs(path_vars, &mut f);
    kvs(headers, &mut f);
    match body {
        Body::Raw { text, .. } => f.push(text),
        Body::UrlEncoded { fields } => kvs(fields, &mut f),
        Body::FormData { parts } => for p in parts { f.push(&mut p.key); f.push(&mut p.value); },
        Body::GraphQl { query, variables, .. } => { f.push(query); f.push(variables); }
        _ => {}
    }
    (f, examples)
}

fn entities(ws: &mut Workspace) -> Vec<Entity<'_>> {
    let mut out: Vec<Entity<'_>> = vec![];
    fn walk<'a>(items: &'a mut [Item], cid: &str, out: &mut Vec<Entity<'a>>) {
        for i in items {
            match i {
                Item::Folder(d) => {
                    out.push(Entity { key: d.id.clone(), kind: Kind::Folder, title: d.name.clone(), open: Some((cid.into(), Some(d.id.clone()))), fields: vec![&mut d.name, &mut d.docs, &mut d.scripts.pre_request, &mut d.scripts.post_response] });
                    walk(&mut d.items, cid, out);
                }
                Item::Request(r) => {
                    let (id, title) = (r.id.clone(), r.name.clone());
                    let open = Some((cid.to_string(), Some(id.clone())));
                    let (fields, examples) = request_fields(r);
                    out.push(Entity { key: id.clone(), kind: Kind::Request, title: title.clone(), open: open.clone(), fields });
                    for e in examples {
                        let t = format!("{title} / {}", e.name);
                        out.push(Entity { key: format!("{id}/{}", e.id), kind: Kind::Example, title: t, open: open.clone(), fields: vec![&mut e.name, &mut e.url, &mut e.body, &mut e.request_body] });
                    }
                }
            }
        }
    }
    for c in &mut ws.collections {
        let title = c.name.clone();
        let mut fields = vec![&mut c.name, &mut c.docs, &mut c.scripts.pre_request, &mut c.scripts.post_response];
        vars(&mut c.variables, &mut fields);
        out.push(Entity { key: c.id.clone(), kind: Kind::Collection, title, open: Some((c.id.clone(), None)), fields });
        walk(&mut c.items, &c.id, &mut out);
    }
    for e in &mut ws.environments {
        let title = e.name.clone();
        let mut fields = vec![&mut e.name];
        vars(&mut e.variables, &mut fields);
        out.push(Entity { key: e.id.clone(), kind: Kind::Environment, title, open: None, fields });
    }
    let mut fields = vec![];
    vars(&mut ws.globals, &mut fields);
    out.push(Entity { key: "globals".into(), kind: Kind::Globals, title: "Globals".into(), open: None, fields });
    out
}

pub fn pattern(query: &str, is_regex: bool, case_sensitive: bool) -> Result<regex::Regex, String> {
    let p = if is_regex { query.to_string() } else { regex::escape(query) };
    regex::RegexBuilder::new(&p).case_insensitive(!case_sensitive).build().map_err(|e| e.to_string())
}

fn search(app: &mut AppState) {
    let s = &mut app.find;
    s.hits.clear();
    s.skip.clear();
    s.searched = !s.query.is_empty();
    if s.query.is_empty() { return; }
    let re = match pattern(&s.query, s.regex, s.case_sensitive) { Ok(r) => r, Err(e) => return app.toasts.error(format!("Invalid pattern: {e}")) };
    let mut ws = app.ws.clone();
    for e in entities(&mut ws) {
        if s.unchecked[KINDS.iter().position(|k| k.0 == e.kind).unwrap()] { continue; }
        let mut count = 0;
        let mut preview = String::new();
        for f in &e.fields {
            let n = re.find_iter(f).filter(|m| !m.is_empty()).count();
            if n > 0 && preview.is_empty() && let Some(m) = re.find(f) {
                let line_start = f[..m.start()].rfind('\n').map_or(0, |i| i + 1);
                let from = f[line_start..m.start()].char_indices().rev().nth(30).map_or(line_start, |x| line_start + x.0);
                preview = f[from..].chars().take(90).take_while(|&c| c != '\n').collect();
            }
            count += n;
        }
        if count > 0 { s.hits.push(Hit { key: e.key, kind: e.kind, title: e.title, count, preview, open: e.open }); }
    }
}

fn replace(app: &mut AppState) {
    let Ok(re) = pattern(&app.find.query, app.find.regex, app.find.case_sensitive) else { return };
    let selected: HashSet<String> = app.find.hits.iter().filter(|h| !app.find.skip.contains(&h.key)).map(|h| h.key.clone()).collect();
    let with = app.find.replace.clone();
    let literal = !app.find.regex;
    let mut total = 0;
    for e in entities(&mut app.ws) {
        if !selected.contains(&e.key) { continue; }
        for f in e.fields {
            let n = re.find_iter(f).filter(|m| !m.is_empty()).count();
            if n == 0 { continue; }
            total += n;
            *f = if literal { re.replace_all(f, regex::NoExpand(&with)).into_owned() } else { re.replace_all(f, with.as_str()).into_owned() };
        }
    }
    let ids: Vec<Id> = app.ws.collections.iter().map(|c| c.id.clone()).collect();
    for id in ids { app.save_collection(&id); }
    let envs: Vec<Id> = app.ws.environments.iter().map(|c| c.id.clone()).collect();
    for id in envs { app.save_environment(&id); }
    app.save_misc();
    refresh_tabs(app);
    search(app);
    app.toasts.success(format!("Replaced {total} occurrence(s)"));
}

/// Reloads clean editors from the workspace; drafts with unsaved edits are left alone.
fn refresh_tabs(app: &mut AppState) {
    for i in 0..app.tabs.len() {
        if app.tabs[i].dirty() { continue; }
        match &app.tabs[i].kind {
            TabKind::Request(r) => {
                let Some(Item::Request(new)) = r.collection.as_deref().and_then(|c| app.collection(c)).and_then(|c| c.find(&r.draft.id)) else { continue };
                let new = (**new).clone();
                if let TabKind::Request(r) = &mut app.tabs[i].kind { r.draft = new.clone(); r.saved = Some(new); }
            }
            TabKind::Container(c) => {
                let Some(d) = app.container_data(&c.collection, c.folder.as_deref()) else { continue };
                if let TabKind::Container(c) = &mut app.tabs[i].kind { c.draft = d.clone(); c.saved = d; }
            }
            TabKind::Env(e) => {
                let vars = match &e.env { Some(id) => app.ws.environments.iter().find(|x| &x.id == id).map(|x| x.variables.clone()), None => Some(app.ws.globals.clone()) };
                if let (Some(v), TabKind::Env(e)) = (vars, &mut app.tabs[i].kind) { e.draft.variables = v.clone(); e.saved.variables = v; }
            }
            TabKind::Taken => {}
        }
    }
}

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    let mut go = false;
    let mut do_replace = false;
    ui.horizontal(|ui| {
        let q = ui.add(egui::TextEdit::singleline(&mut app.find.query).hint_text("Search for…").desired_width(240.0));
        go |= q.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add(egui::TextEdit::singleline(&mut app.find.replace).hint_text("Replace with…").desired_width(240.0));
        ui.checkbox(&mut app.find.regex, "Regex");
        ui.checkbox(&mut app.find.case_sensitive, "Match case");
        go |= widgets::primary(ui, "Find").clicked();
        let n: usize = app.find.hits.iter().filter(|h| !app.find.skip.contains(&h.key)).count();
        do_replace = ui.add_enabled_ui(n > 0, |ui| widgets::secondary(ui, &format!("Replace in {n} selected"))).inner.clicked();
    });
    ui.horizontal(|ui| {
        ui.label(RichText::new("Search in").color(p.faint).size(12.0));
        for (i, (_, name)) in KINDS.iter().enumerate() {
            let mut on = !app.find.unchecked[i];
            if ui.checkbox(&mut on, *name).changed() { app.find.unchecked[i] = !on; }
        }
    });
    if go { search(app); }
    if do_replace {
        app.confirm = Some(Confirm::new("Replace in workspace?", "This rewrites the selected saved items and cannot be undone.", "Replace", replace).danger());
    }
    if app.find.hits.is_empty() {
        if app.find.searched { ui.label(RichText::new("No matches.").color(p.faint)); }
        return;
    }
    let total: usize = app.find.hits.iter().map(|h| h.count).sum();
    ui.label(RichText::new(format!("{total} occurrence(s) in {} item(s)", app.find.hits.len())).size(12.0).color(p.dim));
    let mut open = None;
    egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, 24.0, app.find.hits.len(), |ui, range| {
        for h in &app.find.hits[range] {
            ui.horizontal(|ui| {
                let mut on = !app.find.skip.contains(&h.key);
                if ui.checkbox(&mut on, "").changed() { if on { app.find.skip.remove(&h.key); } else { app.find.skip.insert(h.key.clone()); } }
                widgets::chip(ui, KINDS.iter().find(|k| k.0 == h.kind).map_or("", |k| k.1.trim_end_matches('s')), p.info);
                if ui.add(egui::Button::new(&h.title).frame(false)).clicked() { open = Some(h.clone()); }
                ui.label(RichText::new(format!("{}×", h.count)).color(p.faint));
                ui.add(egui::Label::new(RichText::new(&h.preview).monospace().size(11.5).color(p.dim)).truncate());
            });
        }
    });
    if let Some(h) = open {
        match (h.kind, h.open) {
            (Kind::Request | Kind::Example, Some((c, Some(r)))) => app.open_request(&c, &r, true),
            (_, Some((c, f))) => app.open_container(&c, f.as_deref(), true),
            (Kind::Environment, None) => app.open_env(Some(&h.key), true),
            _ => app.open_env(None, true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn visits_requests_and_examples_and_skips_secret_values() {
        let mut ws = Workspace::default();
        let req = Request { url: "http://old".into(), examples: vec![Example { body: "old".into(), ..Default::default() }], ..Default::default() };
        ws.collections.push(Collection { items: vec![Item::Request(Box::new(req))], ..Default::default() });
        ws.globals.push(Variable { key: "k".into(), value: "old".into(), secret: true, ..Default::default() });
        let n: usize = entities(&mut ws).iter().flat_map(|e| &e.fields).filter(|f| f.contains("old")).count();
        assert_eq!(n, 2);
    }
}
