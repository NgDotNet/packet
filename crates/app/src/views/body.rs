//! Request body editors for every mode.
use crate::{state::{AppState, RequestTab}, theme::{self, pal}, widgets::{self, Icon, code::{self, Code}, highlight::{Lang, VarCtx}, kvtable::Table}};
use packet_core::*;
use packet_proto::graphql::{self, Schema};
use eframe::egui::{self, RichText, Ui};
use std::{mem::discriminant, sync::Arc};

#[derive(Clone, Copy, PartialEq)]
enum Mode { None, Form, Url, Raw, Binary, GraphQl }

fn mode(b: &Body) -> Mode {
    match b { Body::None => Mode::None, Body::FormData { .. } => Mode::Form, Body::UrlEncoded { .. } => Mode::Url, Body::Raw { .. } => Mode::Raw, Body::Binary { .. } => Mode::Binary, Body::GraphQl { .. } => Mode::GraphQl }
}
fn empty(m: Mode) -> Body {
    match m {
        Mode::None => Body::None, Mode::Form => Body::FormData { parts: vec![] }, Mode::Url => Body::UrlEncoded { fields: vec![] },
        Mode::Raw => Body::Raw { lang: RawLang::Json, text: String::new() }, Mode::Binary => Body::Binary { path: String::new() },
        Mode::GraphQl => Body::GraphQl { query: String::new(), variables: String::new(), operation: String::new() },
    }
}

pub fn ui(ui: &mut Ui, app: &mut AppState, tab: u64, r: &mut RequestTab, vars: &VarCtx) {
    let p = pal(ui.ctx());
    let current = mode(&r.draft.body);
    let mut next = current;
    let raw_id = egui::Id::unique(("raw-body", tab));
    ui.horizontal(|ui| {
        widgets::segmented(ui, &mut next, &[(Mode::None, "None"), (Mode::Form, "Form data"), (Mode::Url, "URL-encoded"), (Mode::Raw, "Raw"), (Mode::Binary, "Binary"), (Mode::GraphQl, "GraphQL")]);
        if let Body::Raw { lang, text } = &mut r.draft.body {
            widgets::combo("raw-lang").width(110.0).selected_text(Lang::from_raw(*lang).label()).show_ui(ui, |ui| {
                for l in RawLang::ALL { ui.selectable_value(lang, l, Lang::from_raw(l).label()); }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::icon_button(ui, Icon::Search, "Find").clicked() { code::open_search(ui, raw_id); }
                let mut wrap = app.settings.wrap_lines;
                if widgets::ghost(ui, if wrap { "No wrap" } else { "Wrap" }).clicked() { wrap = !wrap; app.settings.wrap_lines = wrap; app.settings_changed(); }
                if *lang == RawLang::Json && widgets::ghost(ui, "Format").clicked() {
                    let unit = if app.settings.indent_tabs { "\t".to_string() } else { " ".repeat(app.settings.indent.max(1) as usize) };
                    *text = code::format_json(text, &unit);
                }
            });
        }
    });
    if next != current {
        let new = r.stash.iter().position(|b| mode(b) == next).map(|i| r.stash.remove(i)).unwrap_or_else(|| empty(next));
        let old = std::mem::replace(&mut r.draft.body, new);
        r.stash.retain(|b| discriminant(b) != discriminant(&old));
        r.stash.push(old);
        if next == Mode::GraphQl && r.draft.method == "GET" { r.draft.method = "POST".into(); }
    }
    match &mut r.draft.body {
        Body::None => { ui.add_space(16.0); ui.vertical_centered(|ui| ui.label(RichText::new("This request does not have a body").color(p.faint))); }
        Body::FormData { parts } => {
            let pick = egui::ScrollArea::vertical().id_salt("form").auto_shrink(false).show(ui, |ui| Table::new(egui::Id::unique(("form", tab))).vars(vars).show_tight(ui, parts).pick_file).inner;
            if let Some(row) = pick {
                if row >= parts.len() { parts.push(FormPart { is_file: true, ..Default::default() }); }
                app.bg.pick_files(move |app, files| {
                    if let Some(r) = app.request_tab_mut(tab) && let Body::FormData { parts } = &mut r.draft.body && let Some(part) = parts.get_mut(row) { part.files = files; part.is_file = true; }
                });
            }
        }
        Body::UrlEncoded { fields } => {
            egui::ScrollArea::vertical().id_salt("urlenc").auto_shrink(false).show(ui, |ui| { Table::new(egui::Id::unique(("urlenc", tab))).vars(vars).show_tight(ui, fields); });
        }
        Body::Raw { lang, text } => {
            Code::new(raw_id, Lang::from_raw(*lang)).vars(vars).wrap(app.settings.wrap_lines).hint("Request body").show(ui, text);
        }
        Body::Binary { path } => {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Import), "Choose file").clicked() {
                    app.bg.pick_file(move |app, file| {
                        if let Some(r) = app.request_tab_mut(tab) && let Body::Binary { path } = &mut r.draft.body { *path = file.display().to_string(); }
                    });
                }
                crate::widgets::varfield::Field::new(egui::Id::unique(("binary", tab))).vars(vars).hint("File path").show(ui, path);
            });
            widgets::hint(ui, "The file is read when the request is sent. Relative paths are resolved against the working directory in Settings.");
        }
        Body::GraphQl { query, variables, operation } => {
            let mut fetch = false;
            let mut explore = false;
            ui.horizontal(|ui| {
                fetch = widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Refresh), if r.schema.is_some() { "Refresh schema" } else { "Fetch schema" }).clicked();
                widgets::input(ui, operation, "Operation name (optional)", 220.0);
                explore = widgets::button(ui, widgets::Kind::Ghost, Some(Icon::Search), "Explorer").clicked();
            });
            let schema = r.schema.clone();
            let h = ui.available_height();
            let mut insert = None;
            if let Some(s) = &schema {
                egui::Panel::left("gql-schema").resizable(true).default_size(220.0).show(ui, |ui| explorer(ui, s, &mut insert));
            }
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                ui.columns(2, |cols| {
                    widgets::caption(&mut cols[0], "Query");
                    Code::new(egui::Id::unique(("gql-q", tab)), Lang::GraphQl).vars(vars).height(h - 60.0).hint("query {\n  …\n}").show(&mut cols[0], query);
                    widgets::caption(&mut cols[1], "Variables (JSON)");
                    Code::new(egui::Id::unique(("gql-v", tab)), Lang::Json).vars(vars).height(h - 60.0).hint("{ }").show(&mut cols[1], variables);
                });
            });
            if let Some(q) = insert { *query = q; }
            if fetch { introspect(app, tab, r); }
            if explore { crate::views::graphql::open(app, tab, r); }
        }
    }
    crate::views::graphql::window(ui, app, tab, r, vars);
}

fn explorer(ui: &mut Ui, s: &Schema, insert: &mut Option<String>) {
    let p = pal(ui.ctx());
    widgets::caption(ui, "Schema");
    egui::ScrollArea::vertical().id_salt("schema").auto_shrink(false).show(ui, |ui| {
        for (op, root) in [("query", &s.query), ("mutation", &s.mutation), ("subscription", &s.subscription)] {
            let Some(t) = s.types.iter().find(|t| &t.name == root) else { continue };
            egui::CollapsingHeader::new(theme::semibold(op)).default_open(op == "query").show(ui, |ui| {
                for f in &t.fields {
                    let r = ui.add(egui::Button::new(RichText::new(format!("{}: {}", f.name, f.type_name)).monospace().size(11.5)).frame(false).truncate());
                    if r.on_hover_text(format!("{}\nClick to build this {op}", f.description)).clicked() {
                        // Start with the scalar fields of the result type.
                        let named = f.type_name.trim_matches(['[', ']', '!']);
                        let paths: Vec<String> = s.types.iter().find(|t| t.name == named).map(|t| t.fields.iter().filter(|x| {
                            let n = x.type_name.trim_matches(['[', ']', '!']);
                            x.args.is_empty() && !s.types.iter().any(|t| t.name == n && !t.fields.is_empty())
                        }).map(|x| x.name.clone()).collect()).unwrap_or_default();
                        *insert = Some(graphql::build_query(s, op, &f.name, &paths));
                    }
                }
            });
        }
        ui.label(RichText::new(format!("{} types", s.types.len())).size(11.0).color(p.faint));
    });
}

pub(crate) fn introspect(app: &mut AppState, tab: u64, r: &RequestTab) {
    let mut draft = r.draft.clone();
    draft.method = "POST".into();
    draft.scripts = Default::default();
    draft.body = Body::GraphQl { query: graphql::INTROSPECTION.into(), variables: String::new(), operation: String::new() };
    let located = app.located(r.collection.as_deref(), &draft);
    let scopes = app.scopes_of(r.collection.as_deref(), &draft.url);
    let engine = app.engine.clone();
    app.toasts.info("Fetching schema…");
    app.bg.spawn(async move {
        let req = engine.prepare(&located, &scopes)?;
        let res = engine.client.send(&req, &Auth::None, &located.settings, Default::default()).await?;
        graphql::parse_introspection(&res.text())
    }, move |app, result: anyhow::Result<Schema>| match result {
        Ok(s) => if let Some(r) = app.request_tab_mut(tab) { r.schema = Some(Arc::new(s)); app.toasts.success("Schema loaded"); },
        Err(e) => app.toasts.error(format!("Schema fetch failed: {e:#}")),
    });
}
