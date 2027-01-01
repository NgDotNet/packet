//! HTTP request editor: title row, URL bar, section tabs and the response split.
use crate::{
    state::{Action, AppState, ReqSection, RequestTab},
    theme::{self, pal},
    views::{auth, body, envtools, reqsettings, reqvars, response},
    widgets::{self, Icon, code::Code, highlight::{Lang, VarCtx}, kvtable::Table, varfield::Field},
};
use packet_core::*;
use eframe::egui::{self, Frame, Margin, RichText, Stroke, Ui, vec2};

pub const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
const HEADER_NAMES: &[&str] = &["Accept", "Accept-Encoding", "Accept-Language", "Authorization", "Cache-Control", "Content-Type", "Cookie", "If-Modified-Since", "If-None-Match", "Origin", "Referer", "User-Agent", "X-Api-Key", "X-Correlation-ID", "X-Forwarded-For", "X-Requested-With"];

/// The URL as shown in the bar: base plus the enabled query parameters.
pub fn compose_url(r: &Request) -> String {
    let q: Vec<String> = r.params.iter().filter(|p| p.enabled && !(p.key.is_empty() && p.value.is_empty()))
        .map(|p| if p.value.is_empty() { p.key.clone() } else { format!("{}={}", p.key, p.value) }).collect();
    if q.is_empty() { r.url.clone() } else { format!("{}?{}", r.url, q.join("&")) }
}

/// Inverse of `compose_url`; disabled rows and descriptions are kept.
pub fn apply_url(r: &mut Request, text: &str) {
    let (base, query) = match text.split_once('?') { Some((b, q)) => (b, Some(q)), None => (text, None) };
    r.url = base.to_string();
    let mut old: Vec<KeyValue> = std::mem::take(&mut r.params);
    let mut new = vec![];
    if let Some(q) = query {
        for part in q.split('&') {
            let (k, v) = part.split_once('=').unwrap_or((part, ""));
            let description = old.iter().position(|p| p.enabled && p.key == k).map(|i| old.remove(i).description).unwrap_or_default();
            new.push(KeyValue { description, ..KeyValue::new(k, v) });
        }
    }
    // Disabled rows stay where they were.
    for (i, p) in old.into_iter().enumerate().filter(|(_, p)| !p.enabled) { new.insert(i.min(new.len()), p); }
    r.params = new;
    sync_path_vars(r);
}

/// One row per `:name` segment of the URL.
pub fn sync_path_vars(r: &mut Request) {
    let path = r.url.split_once("://").map_or(r.url.as_str(), |x| x.1);
    let names: Vec<&str> = path.split('/').skip(1).filter_map(|s| s.strip_prefix(':')).filter(|n| !n.is_empty()).collect();
    let mut old = std::mem::take(&mut r.path_vars);
    for n in names {
        if r.path_vars.iter().any(|p| p.key == n) { continue; }
        let row = old.iter().position(|p| p.key == n).map(|i| old.remove(i)).unwrap_or_else(|| KeyValue::new(n, ""));
        r.path_vars.push(row);
    }
}

fn breadcrumb(ui: &mut Ui, app: &mut AppState, tab: u64, r: &mut RequestTab) {
    let p = pal(ui.ctx());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let path = app.located(r.collection.as_deref(), &r.draft).path;
        for part in &path {
            ui.label(RichText::new(part).color(p.dim).size(12.5));
            ui.label(RichText::new("/").color(p.faint).size(12.5));
        }
        let name = ui.add(egui::Label::new(theme::semibold(&r.draft.name).size(13.5)).sense(egui::Sense::click()).truncate()).on_hover_text("Rename");
        if name.clicked() { app.dialog = Some(crate::views::dialogs::Dialog::rename_tab(tab, r.draft.name.clone())); }
        // The tag row takes height, so it appears only once there is something in it.
        if r.draft.tags.is_empty() && app.located(r.collection.as_deref(), &r.draft).tags.is_empty() && !ui.data(|d| d.get_temp::<bool>(adding_tags(tab)).unwrap_or(false))
            && ui.add(egui::Button::new(RichText::new("+ Tag").size(11.5).color(p.faint)).frame(false)).on_hover_text("Tags let the runner pick requests").clicked()
        {
            ui.data_mut(|d| d.insert_temp(adding_tags(tab), true));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Save), "Save").on_hover_text(crate::views::shortcuts::text(ui.ctx(), Action::Save)).clicked() { app.actions.push(Action::Save); }
            if widgets::button(ui, widgets::Kind::Ghost, Some(Icon::Code), "Code").clicked() { app.actions.push(Action::CodeSnippet); }
            let n = r.draft.examples.len();
            let label = if n == 0 { "Examples".to_string() } else { format!("Examples ({n})") };
            let b = widgets::button(ui, widgets::Kind::Ghost, Some(Icon::ChevronDown), &label);
            egui::Popup::menu(&b).show(|ui| response::examples_menu(ui, app, r));
        });
    });
}

fn url_bar(ui: &mut Ui, app: &mut AppState, r: &mut RequestTab, vars: &VarCtx) {
    let p = pal(ui.ctx());
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 38.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if r.cancel.is_some() {
            if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Stop), "Cancel").clicked() { r.cancel_now(); }
        } else {
            let send = widgets::button(ui, widgets::Kind::Primary, Some(Icon::Send), "Send").on_hover_text(crate::views::shortcuts::text(ui.ctx(), Action::Send));
            if send.clicked() { app.actions.push(Action::Send); }
            send.context_menu(|ui| {
                if ui.button("Send and download").clicked() { app.actions.push(Action::SendAndDownload); ui.close(); }
            });
        }
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.border_strong)).corner_radius(theme::RADIUS).inner_margin(Margin::symmetric(4, 3)).show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                method_picker(ui, app, &mut r.draft.method);
                let (sep, _) = ui.allocate_exact_size(vec2(1.0, 20.0), egui::Sense::hover());
                ui.painter().rect_filled(sep, 0, p.border_strong);
                let mut url = compose_url(&r.draft);
                let width = (ui.available_width() - 4.0).max(120.0);
                let (resp, done) = Field::new(egui::Id::unique("url")).vars(vars).hint("Enter a URL or paste a cURL command").bare().size(13.0).width(width).show(ui, &mut url);
                if resp.changed() || done {
                    let trimmed = url.trim_start();
                    if trimmed.starts_with("curl ") {
                        match packet_convert::import::curl(trimmed) {
                            Ok(req) => {
                                let (id, name, examples) = (r.draft.id.clone(), r.draft.name.clone(), std::mem::take(&mut r.draft.examples));
                                r.draft = Request { id, name, examples, ..req };
                                app.toasts.success("Imported from cURL");
                            }
                            Err(e) => { app.toasts.error(format!("Could not read the cURL command: {e:#}")); apply_url(&mut r.draft, &url); }
                        }
                    } else {
                        apply_url(&mut r.draft, &url);
                    }
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) { app.actions.push(Action::Send); }
            });
        });
    });
}

fn method_picker(ui: &mut Ui, app: &mut AppState, method: &mut String) {
    let p = pal(ui.ctx());
    let (rect, b) = ui.allocate_exact_size(vec2(92.0, 28.0), egui::Sense::click());
    if b.hovered() { ui.painter().rect_filled(rect, theme::RADIUS_SMALL, p.hover); }
    let mut job = egui::text::LayoutJob::default();
    let mut f = egui::TextFormat::simple(theme::mono(12.5), theme::method_color(&p, method));
    f.coords.push(b"wght", 600.0);
    job.append(method, 0.0, f);
    job.wrap = egui::text::TextWrapping { max_width: 64.0, max_rows: 1, break_anywhere: true, ..Default::default() };
    let g = ui.painter().layout_job(job);
    ui.painter().galley(egui::pos2(rect.left() + 8.0, rect.center().y - g.size().y / 2.0), g, p.text);
    widgets::icons::paint(ui.painter(), egui::Rect::from_center_size(rect.right_center() - vec2(11.0, 0.0), vec2(12.0, 12.0)), Icon::ChevronDown, p.dim);
    b.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, method.clone()));
    egui::Popup::menu(&b).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        ui.set_min_width(160.0);
        let custom: Vec<String> = app.settings.custom_methods.clone();
        for m in METHODS.iter().map(|s| s.to_string()).chain(custom) {
            if ui.add(egui::Button::selectable(*method == m, theme::semibold(&m).monospace().color(theme::method_color(&p, &m))).min_size(vec2(150.0, 0.0))).clicked() { *method = m; ui.close(); }
        }
        ui.separator();
        let id = egui::Id::unique("custom-method");
        let mut c: String = ui.data(|d| d.get_temp(id)).unwrap_or_default();
        let r = ui.add(egui::TextEdit::singleline(&mut c).hint_text("Custom method").desired_width(140.0));
        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !c.trim().is_empty() {
            *method = c.trim().to_ascii_uppercase();
            if !METHODS.contains(&method.as_str()) && !app.settings.custom_methods.contains(method) { app.settings.custom_methods.push(method.clone()); app.settings_changed(); }
            c.clear();
            ui.close();
        }
        ui.data_mut(|d| d.insert_temp(id, c));
    });
}

pub fn ui(ui: &mut Ui, app: &mut AppState, tab: u64, r: &mut RequestTab) {
    let p = pal(ui.ctx());
    let mut vars = app.var_ctx(r.collection.as_deref());
    add_request_scopes(app, r, &mut vars);
    envtools::strip(ui, app, r.collection.as_deref());
    breadcrumb(ui, app, tab, r);
    tag_row(ui, app, tab, r);
    ui.add_space(2.0);
    url_bar(ui, app, r, &vars);
    ui.add_space(4.0);
    let avail = ui.available_size();
    let pane = |fill| Frame::new().fill(fill);
    if app.settings.two_pane && avail.x > 760.0 {
        egui::Panel::right("response-side").resizable(true).default_size(avail.x * 0.5).size_range(320.0..=(avail.x - 340.0).max(321.0)).frame(pane(p.bg).inner_margin(Margin { left: 12, right: 0, top: 2, bottom: 0 }))
            .show(ui, |ui| { ui.take_available_space(); response::ui(ui, app, tab, r) });
    } else {
        egui::Panel::bottom("response-below").resizable(true).default_size(avail.y * if avail.y < 520.0 { 0.4 } else { 0.48 }).size_range(120.0..=(avail.y - 130.0).max(121.0)).frame(pane(p.bg).inner_margin(Margin { left: 0, right: 0, top: 8, bottom: 0 }))
            .show(ui, |ui| { ui.take_available_space(); response::ui(ui, app, tab, r) });
    }
    egui::CentralPanel::default().frame(pane(p.bg)).show(ui, |ui| editor(ui, app, tab, r, &vars));
    crate::views::examples::show(ui.ctx(), app, r);
}

/// Request and folder variables are visible only inside this request.
fn add_request_scopes(app: &AppState, r: &RequestTab, vars: &mut VarCtx) {
    let located = app.located(r.collection.as_deref(), &r.draft);
    vars.secrets.extend(located.folder_vars.iter().chain(&r.draft.variables).filter(|v| v.secret).map(|v| v.key.clone()));
    vars.scopes.folder = packet_core::vars::to_map(&located.folder_vars);
    vars.scopes.request = packet_core::vars::to_map(&r.draft.variables);
}

fn adding_tags(tab: u64) -> egui::Id { egui::Id::unique(("adding-tags", tab)) }

fn tag_row(ui: &mut Ui, app: &mut AppState, tab: u64, r: &mut RequestTab) {
    let located = app.located(r.collection.as_deref(), &Request { tags: vec![], ..r.draft.clone() });
    if r.draft.tags.is_empty() && located.tags.is_empty() && !ui.data(|d| d.get_temp::<bool>(adding_tags(tab)).unwrap_or(false)) { return; }
    let known = reqvars::all_tags(app);
    ui.horizontal_wrapped(|ui| {
        widgets::caption(ui, "Tags");
        reqvars::tags(ui, egui::Id::unique(("tags", tab)), &mut r.draft.tags, &known, &located.tags);
    });
}

fn editor(ui: &mut Ui, app: &mut AppState, tab: u64, r: &mut RequestTab, vars: &VarCtx) {
    let count = |n: usize| if n == 0 { String::new() } else { n.to_string() };
    let dot = |on: bool| if on { "●".to_string() } else { String::new() };
    let auto = app.engine.client.auto_headers(&r.draft, &r.draft.settings.over(&app.settings.request));
    let notes = crate::views::comments::count(app, &r.draft.id);
    let d = &r.draft;
    let items = [
        (ReqSection::Params, "Params", count(d.params.iter().filter(|x| x.enabled).count())),
        (ReqSection::Auth, "Authorization", dot(!matches!(d.auth, Auth::Inherit | Auth::None))),
        (ReqSection::Headers, "Headers", count(d.headers.iter().filter(|x| x.enabled).count())),
        (ReqSection::Body, "Body", dot(d.body != Body::None)),
        (ReqSection::Scripts, "Scripts", dot(!d.scripts.pre_request.is_empty() || !d.scripts.post_response.is_empty())),
        (ReqSection::Variables, "Variables", count(d.variables.iter().filter(|x| x.enabled && !x.key.is_empty()).count() + d.captures.iter().filter(|c| c.enabled).count())),
        (ReqSection::Checks, "Checks", count(d.asserts.iter().filter(|a| a.enabled).count())),
        (ReqSection::Settings, "Settings", String::new()),
        (ReqSection::Docs, "Docs", dot(!d.docs.is_empty())),
        (ReqSection::Notes, "Notes", count(notes)),
    ];
    widgets::tabs(ui, &mut r.section, &items);
    match r.section {
        ReqSection::Body => body::ui(ui, app, tab, r, vars),
        ReqSection::Scripts => {
            let marks: Vec<Mark> = r.result.as_ref().map(|res| {
                let own = app.located(r.collection.as_deref(), &r.draft).scripts.len().saturating_sub(1);
                res.script_errors.iter().filter(|e| e.script == own).map(|e| (e.phase == packet_script::Phase::PostResponse, e.line, e.message.clone())).collect()
            }).unwrap_or_default();
            script_editor(ui, &mut r.draft.scripts, app.settings.wrap_lines, Some(vars), &marks, &mut r.view.goto);
        }
        ReqSection::Docs => docs(ui, &mut r.draft.docs),
        ReqSection::Notes => crate::views::comments::ui(ui, app, &r.draft.id),
        section => {
            egui::ScrollArea::vertical().id_salt("req-editor").auto_shrink(false).show(ui, |ui| match section {
                ReqSection::Params => {
                    Table::new(egui::Id::unique(("params", tab))).vars(vars).show_titled(ui, &mut r.draft.params, |ui| widgets::caption(ui, "Query parameters"));
                    if !r.draft.path_vars.is_empty() {
                        ui.add_space(10.0);
                        widgets::caption(ui, "Path variables");
                        Table::new(egui::Id::unique(("path", tab))).vars(vars).fixed().show_tight(ui, &mut r.draft.path_vars);
                    }
                }
                ReqSection::Headers => {
                    let inherited = r.collection.as_deref().and_then(|c| app.collection(c)).map(|c| reqvars::inherited_headers(c, &r.draft)).unwrap_or_default();
                    reqvars::inherited_table(ui, &inherited);
                    headers(ui, tab, &mut r.draft, &auto, vars);
                }
                ReqSection::Variables => {
                    widgets::caption(ui, "Variables for this request");
                    widgets::hint(ui, "Used only by this request. They override folder, environment and collection values.");
                    Table::new(egui::Id::unique(("rvars", tab))).vars(vars).key_label("Variable").single().show_tight(ui, &mut r.draft.variables);
                    ui.add_space(12.0);
                    reqvars::captures(ui, egui::Id::unique(("captures", tab)), &mut r.draft.captures, vars, app.active_env().is_none());
                }
                ReqSection::Checks => reqvars::asserts(ui, egui::Id::unique(("asserts", tab)), &mut r.draft.asserts, vars),
                ReqSection::Auth => {
                    let inherited = app.located(r.collection.as_deref(), &Request { auth: Auth::Inherit, ..r.draft.clone() }).auth;
                    let collection = r.collection.clone();
                    auth::editor(ui, app, &mut r.draft.auth, &auth::Ctx { vars, tab, collection, inherited: Some(&inherited) });
                }
                ReqSection::Settings => reqsettings::editor(ui, &mut r.draft.settings, Some(&app.settings.request)),
                _ => {}
            });
        }
    }
}

fn headers(ui: &mut Ui, tab: u64, d: &mut Request, auto: &[KeyValue], vars: &VarCtx) {
    let p = pal(ui.ctx());
    let id = egui::Id::unique("show-auto-headers");
    let mut show: bool = ui.data(|x| x.get_temp(id)).unwrap_or(false);
    if show {
        widgets::card(ui, |ui| {
            widgets::hint(ui, "Added when the request is sent. Untick one to leave it out; a header of your own with the same name replaces it.");
            egui::Grid::new("auto-headers").num_columns(3).spacing([14.0, 4.0]).show(ui, |ui| {
                let disabled = d.settings.disabled_auto_headers.clone();
                let mut names: Vec<(String, String, bool)> = auto.iter().map(|h| (h.key.clone(), h.value.clone(), true)).collect();
                for n in &disabled { if !names.iter().any(|x| x.0.eq_ignore_ascii_case(n)) { names.push((n.clone(), String::new(), false)); } }
                for (key, value, _) in names {
                    let lower = key.to_ascii_lowercase();
                    let mut on = !disabled.contains(&lower);
                    if ui.checkbox(&mut on, "").changed() {
                        if on { d.settings.disabled_auto_headers.retain(|x| x != &lower); } else { d.settings.disabled_auto_headers.push(lower); }
                    }
                    ui.label(RichText::new(&key).monospace().color(p.dim));
                    ui.label(RichText::new(crate::state::send::mask_header(&key, &value)).monospace().color(p.faint));
                    ui.end_row();
                }
            });
        });
    }
    let n = auto.len() + d.settings.disabled_auto_headers.len();
    Table::new(egui::Id::unique(("headers", tab))).vars(vars).words(HEADER_NAMES).show_titled(ui, &mut d.headers, |ui| {
        widgets::caption(ui, "Headers");
        if n > 0 && ui.add(egui::Button::new(RichText::new(if show { "Hide automatic headers".to_string() } else { format!("{n} automatic headers") }).size(12.0).color(p.info)).frame(false)).clicked() { show = !show; }
    });
    ui.data_mut(|x| x.insert_temp(id, show));
}

/// (name, code, usable before the request). All are usable after the response.
const SNIPPETS: &[(&str, &str, bool)] = &[
    ("Get an environment variable", "pm.environment.get(\"variable_key\");", true),
    ("Get a global variable", "pm.globals.get(\"variable_key\");", true),
    ("Get a collection variable", "pm.collectionVariables.get(\"variable_key\");", true),
    ("Get a variable", "pm.variables.get(\"variable_key\");", true),
    ("Set an environment variable", "pm.environment.set(\"variable_key\", \"variable_value\");", true),
    ("Set a global variable", "pm.globals.set(\"variable_key\", \"variable_value\");", true),
    ("Set a collection variable", "pm.collectionVariables.set(\"variable_key\", \"variable_value\");", true),
    ("Clear an environment variable", "pm.environment.unset(\"variable_key\");", true),
    ("Clear a global variable", "pm.globals.unset(\"variable_key\");", true),
    ("Clear a collection variable", "pm.collectionVariables.unset(\"variable_key\");", true),
    ("Send a request", "pm.sendRequest(\"https://example.com\", (err, res) => {\n    console.log(err ?? res.code);\n});", true),
    ("Status code is 200", "pm.test(\"Status code is 200\", () => {\n    pm.response.to.have.status(200);\n});", false),
    ("Body contains a string", "pm.test(\"Body contains string\", () => {\n    pm.expect(pm.response.text()).to.include(\"string_to_find\");\n});", false),
    ("JSON value check", "pm.test(\"JSON value check\", () => {\n    pm.expect(pm.response.json().value).to.eql(100);\n});", false),
    ("Body equals a string", "pm.test(\"Body is correct\", () => {\n    pm.response.to.have.body(\"expected body\");\n});", false),
    ("Content-Type header is present", "pm.test(\"Content-Type is present\", () => {\n    pm.response.to.have.header(\"Content-Type\");\n});", false),
    ("Response time is under 200 ms", "pm.test(\"Response time is less than 200ms\", () => {\n    pm.expect(pm.response.responseTime).to.be.below(200);\n});", false),
    ("Successful POST status", "pm.test(\"Successful POST request\", () => {\n    pm.expect(pm.response.code).to.be.oneOf([201, 202]);\n});", false),
    ("Status code name", "pm.test(\"Status code name has string\", () => {\n    pm.response.to.have.status(\"Created\");\n});", false),
    ("Convert XML body to JSON", "const json = xml2Json(pm.response.text());\nconsole.log(json);", false),
    ("Validate a JSON schema (tv4)", "const schema = { properties: { ok: { type: \"boolean\" } } };\npm.test(\"Schema is valid\", () => {\n    pm.expect(tv4.validate(pm.response.json(), schema)).to.be.true;\n});", false),
];

/// Pre-request / post-response editors, shared with the collection and folder editors.
pub fn scripts(ui: &mut Ui, s: &mut Scripts, wrap: bool) { script_editor(ui, s, wrap, None, &[], &mut None) }

/// (post-response, line, message) of a failed run.
pub type Mark = (bool, u32, String);

fn script_editor(ui: &mut Ui, s: &mut Scripts, wrap: bool, vars: Option<&VarCtx>, marks: &[Mark], goto: &mut Option<(bool, u32)>) {
    let id = ui.scope_id().with("script-phase");
    let mut post: bool = ui.data(|d| d.get_temp(id)).unwrap_or(false);
    let jump = goto.take().map(|(p, line)| { post = p; line });
    let code_id = ui.scope_id().with(("script", post));
    let snippet = ui.horizontal(|ui| {
        widgets::segmented(ui, &mut post, &[(false, "Pre-request"), (true, "Post-response")]);
        let mut chosen = None;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Search, "Find").clicked() { crate::widgets::code::open_search(ui, code_id); }
            let b = widgets::button(ui, widgets::Kind::Ghost, Some(Icon::Plus), "Snippet");
            egui::Popup::menu(&b).show(|ui| {
                egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                    ui.set_min_width(260.0);
                    for (name, code, _) in SNIPPETS.iter().filter(|x| post || x.2) {
                        if ui.button(*name).clicked() { chosen = Some(*code); ui.close(); }
                    }
                });
            });
        });
        chosen
    }).inner;
    let text = if post { &mut s.post_response } else { &mut s.pre_request };
    if let Some(code) = snippet {
        if !text.is_empty() && !text.ends_with('\n') { text.push('\n'); }
        text.push_str(code);
        text.push('\n');
    }
    let hint = if post { "// Runs after the response arrives, for example:\n// pm.test(\"OK\", () => pm.response.to.have.status(200));" } else { "// Runs before the request is sent" };
    let marked: Vec<(u32, String)> = marks.iter().filter(|m| m.0 == post).map(|m| (m.1, m.2.clone())).collect();
    for (line, message) in marked.iter().take(2) {
        ui.add(egui::Label::new(RichText::new(format!("Line {line}: {message}")).size(12.0).color(pal(ui.ctx()).error)).truncate()).on_hover_text(message);
    }
    let mut code = Code::new(code_id, Lang::JavaScript).wrap(wrap).hint(hint).marks(marked).goto(jump);
    if let Some(v) = vars { code = code.vars(v); }
    code.show(ui, text);
    ui.data_mut(|d| d.insert_temp(id, post));
}

/// Markdown description with a preview.
pub fn docs(ui: &mut Ui, text: &mut String) {
    let id = ui.scope_id().with("docs-preview");
    let mut preview: bool = ui.data(|d| d.get_temp(id)).unwrap_or(!text.is_empty());
    widgets::segmented(ui, &mut preview, &[(false, "Write"), (true, "Preview")]);
    if preview {
        egui::ScrollArea::vertical().id_salt("docs").auto_shrink(false).show(ui, |ui| {
            if text.trim().is_empty() { widgets::hint(ui, "No description yet. Switch to Write to add one in Markdown."); return; }
            thread_local!(static CACHE: std::cell::RefCell<egui_commonmark::CommonMarkCache> = Default::default());
            CACHE.with_borrow_mut(|c| { egui_commonmark::CommonMarkViewer::new().show(ui, c, text); });
        });
    } else {
        Code::new(ui.scope_id().with("docs-code"), Lang::Markdown).hint("Describe this request in Markdown").show(ui, text);
    }
    ui.data_mut(|d| d.insert_temp(id, preview));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn url_round_trip_keeps_disabled_params_and_path_vars() {
        let mut r = Request { params: vec![KeyValue { enabled: false, ..KeyValue::new("off", "1") }], path_vars: vec![KeyValue::new("id", "7")], ..Default::default() };
        apply_url(&mut r, "{{base}}/users/:id/:tab?a=1&b=&c={{x}}");
        assert_eq!(r.url, "{{base}}/users/:id/:tab");
        assert_eq!(r.path_vars.iter().map(|p| (p.key.as_str(), p.value.as_str())).collect::<Vec<_>>(), [("id", "7"), ("tab", "")]);
        assert_eq!(r.params.len(), 4);
        assert_eq!(compose_url(&r), "{{base}}/users/:id/:tab?a=1&b&c={{x}}");
        apply_url(&mut r, "http://localhost:8080/x");
        assert!(r.path_vars.is_empty());
        assert_eq!(r.params.len(), 1);
    }
}
