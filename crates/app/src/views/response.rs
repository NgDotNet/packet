//! Response pane: body viewers, headers, cookies, tests, timings, network and visualizer.
use crate::{state::{AppState, ReqSection, RequestTab, TabKind}, theme::{self, pal}, widgets::{self, Icon, bigtext, code, confirm::Confirm, highlight::Lang}};
use packet_core::*;
use packet_engine::SendResult;
use eframe::egui::{self, RichText, Sense, Stroke, Ui, vec2};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Tab { #[default] Body, Cookies, Headers, Tests, Timing, Network, Visualize, Validation }
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Mode { #[default] Pretty, Raw, Hex, Preview }

#[derive(Default)]
pub struct ViewState {
    pub tab: Tab,
    pub mode: Mode,
    pub lang: Option<Lang>,
    pub show_find: bool,
    pub find: bigtext::Find,
    pub show_filter: bool,
    pub filter: String,
    /// The expression last applied and what it gave.
    pub filtered: Option<(String, Result<Arc<String>, String>)>,
    filtering: bool,
    pub editor: Option<Box<crate::views::examples::Editor>>,
    pub captured: Vec<crate::views::reqvars::Captured>,
    /// (post-response, line) to show in the script editor.
    pub goto: Option<(bool, u32)>,
    pub validation: Option<crate::views::validation::Report>,
    pretty: Option<(Lang, Arc<String>)>,
    pending: bool,
    raw: Option<Arc<String>>,
    hex: Option<Arc<String>>,
    preview: Option<Arc<String>>,
    image: Option<egui::TextureHandle>,
}
impl ViewState {
    /// Drops everything derived from the previous response; keeps the chosen tab and mode.
    pub fn reset(&mut self) {
        *self = ViewState { tab: self.tab, mode: self.mode, show_find: self.show_find, find: bigtext::Find { query: std::mem::take(&mut self.find.query), ..Default::default() }, show_filter: self.show_filter, filter: std::mem::take(&mut self.filter), editor: self.editor.take(), ..Default::default() };
    }
}

pub fn suggested_name(r: &Response) -> String {
    let from_header = r.header("content-disposition").and_then(|d| d.split(';').find_map(|p| p.trim().strip_prefix("filename=")))
        .map(|n| n.trim_matches('"').rsplit(['/', '\\']).next().unwrap_or("").to_string()).filter(|n| !n.is_empty() && n != "..");
    from_header.unwrap_or_else(|| {
        let ct = r.header("content-type").unwrap_or("").split(';').next().unwrap_or("").trim();
        let ext = match ct { "application/json" => "json", "text/html" => "html", "text/plain" => "txt", "application/xml" | "text/xml" => "xml", "image/png" => "png", "image/jpeg" => "jpg", "application/pdf" => "pdf", "text/csv" => "csv", _ if ct.ends_with("+json") => "json", _ => "bin" };
        format!("response.{ext}")
    })
}

pub fn size_text(n: u64) -> String {
    if n < 1024 { format!("{n} B") } else if n < 1 << 20 { format!("{:.2} KB", n as f64 / 1024.0) } else { format!("{:.2} MB", n as f64 / (1 << 20) as f64) }
}
pub fn time_text(ms: f64) -> String { if ms < 1000.0 { format!("{ms:.0} ms") } else { format!("{:.2} s", ms / 1000.0) } }

pub fn examples_menu(ui: &mut Ui, app: &mut AppState, r: &mut RequestTab) {
    let p = pal(ui.ctx());
    ui.set_min_width(320.0);
    let (mut delete, mut duplicate, mut edit) = (None, None, None);
    for (i, e) in r.draft.examples.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.label(RichText::new(e.status.to_string()).monospace().color(theme::status_color(&p, e.status)));
            if ui.add(egui::Button::new(e.name.chars().take(34).collect::<String>())).on_hover_text("Show this example as the response").clicked() {
                let resp = Response { status: e.status, reason: e.reason.clone(), headers: e.headers.clone(), body: e.body.clone().into_bytes(), response_body_bytes: e.body.len() as u64, ..Default::default() };
                r.result = Some(Arc::new(SendResult { request: r.draft.clone(), response: Some(resp), ..Default::default() }));
                r.view.reset();
                r.view.tab = Tab::Body;
                ui.close();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::icon_button_sized(ui, Icon::Trash, "Delete example", 20.0, false).clicked() { delete = Some(i); ui.close(); }
                if widgets::icon_button_sized(ui, Icon::Copy, "Duplicate example", 20.0, false).clicked() { duplicate = Some(i); ui.close(); }
                if ui.add(egui::Button::new(RichText::new("Edit").size(11.5).color(p.info)).frame(false)).on_hover_text("Rename, edit and set mock rules").clicked() { edit = Some(e.clone()); ui.close(); }
            });
        });
    }
    if !r.draft.examples.is_empty() { ui.separator(); }
    if ui.button("New example…").clicked() { crate::views::examples::edit(r, crate::views::examples::blank(&r.draft), true); ui.close(); }
    if let Some(e) = edit { crate::views::examples::edit(r, e, false); }
    if let Some(i) = duplicate { crate::views::examples::duplicate(app, r, i); }
    if let Some(i) = delete && let Some(e) = r.draft.examples.get(i) {
        let (id, name, tab_request) = (e.id.clone(), e.name.clone(), r.draft.id.clone());
        app.confirm = Some(Confirm::new("Delete example?", format!("“{name}” is removed from the request."), "Delete", move |app| delete_example(app, &tab_request, &id)).danger());
    }
}

fn delete_example(app: &mut AppState, request: &str, id: &str) {
    let mut write = None;
    for t in &mut app.tabs {
        let TabKind::Request(r) = &mut t.kind else { continue };
        if r.draft.id != request { continue; }
        r.draft.examples.retain(|e| e.id != id);
        if let (Some(c), Some(s)) = (r.collection.clone(), r.saved.as_mut()) {
            s.examples.retain(|e| e.id != id);
            write = Some((c, s.clone()));
        }
    }
    if let Some((c, s)) = write { app.upsert_request(&c, None, s); }
}

fn save_example(app: &mut AppState, r: &mut RequestTab, resp: &Response) {
    let (Some(collection), Some(saved)) = (r.collection.clone(), r.saved.as_mut()) else { return };
    let e = Example {
        id: new_id(), name: format!("{} {}", resp.status, resp.reason), method: r.draft.method.clone(), url: crate::views::request::compose_url(&r.draft),
        request_body: resp.sent.body_preview.clone(), status: resp.status, reason: resp.reason.clone(), headers: resp.headers.clone(), body: resp.text(), ..Default::default()
    };
    r.draft.examples.push(e.clone());
    saved.examples.push(e);
    let s = saved.clone();
    if app.upsert_request(&collection, None, s) { app.toasts.success("Saved as example"); }
}

pub fn ui(ui: &mut Ui, app: &mut AppState, tab: u64, r: &mut RequestTab) {
    let p = pal(ui.ctx());
    if r.cancel.is_some() && r.events.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.3).max(8.0));
            ui.add(egui::Spinner::new().size(26.0).color(p.accent));
            ui.add_space(6.0);
            ui.label(RichText::new(format!("Sending request… {:.1} s", r.started.elapsed().as_secs_f32())).color(p.dim));
            if widgets::secondary(ui, "Cancel").clicked() { r.cancel_now(); }
        });
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        return;
    }
    if !r.events.is_empty() { return events(ui, r); }
    let Some(result) = r.result.clone() else {
        widgets::empty_state(ui, Icon::Send, "No response yet", &format!("Press Send or {} to see the response here.", crate::views::shortcuts::text(ui.ctx(), crate::state::Action::Send)));
        return;
    };
    let Some(resp) = &result.response else {
        ui.add_space(8.0);
        egui::Frame::new().fill(theme::alpha(p.error, 22)).stroke(Stroke::new(1.0, theme::alpha(p.error, 110))).corner_radius(theme::RADIUS).inner_margin(14).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(theme::semibold(if result.skipped { "Request skipped by script" } else { "Could not send the request" }).size(14.0).color(p.error));
            if let Some(e) = &result.error { ui.add(egui::Label::new(RichText::new(e).monospace()).wrap().selectable(true)); }
        });
        if !result.script_errors.is_empty() { script_errors(ui, app, r, &result); }
        if !result.tests.is_empty() { tests(ui, &result.tests); }
        return;
    };

    let passed = result.tests.iter().filter(|t| t.passed).count();
    let badge = if result.tests.is_empty() { String::new() } else { format!("{passed}/{}", result.tests.len()) };
    let secrets = app.var_ctx(r.collection.as_deref()).secrets;
    let mut items = vec![
        (Tab::Body, "Body", String::new()),
        (Tab::Cookies, "Cookies", if resp.cookies.is_empty() { String::new() } else { resp.cookies.len().to_string() }),
        (Tab::Headers, "Headers", resp.headers.len().to_string()),
        (Tab::Tests, "Test results", badge),
        (Tab::Timing, "Timing", String::new()),
        (Tab::Network, "Network", String::new()),
    ];
    if result.visualizer.is_some() { items.push((Tab::Visualize, "Visualize", String::new())); }
    else if r.view.tab == Tab::Visualize { r.view.tab = Tab::Body; }
    match &r.view.validation {
        Some(v) => items.push((Tab::Validation, "Validation", v.result.as_ref().map_or("!".into(), |f| f.len().to_string()))),
        None if r.view.tab == Tab::Validation => r.view.tab = Tab::Body,
        None => {}
    }

    status_line(ui, app, tab, r, resp);
    widgets::tabs(ui, &mut r.view.tab, &items);
    if !result.script_errors.is_empty() { script_errors(ui, app, r, &result); }
    else if let Some(e) = &result.error { ui.add(egui::Label::new(RichText::new(e).color(p.warn)).wrap()); }
    match r.view.tab {
        Tab::Body => body(ui, app, tab, &mut r.view, resp),
        Tab::Headers => grid(ui, "resp-headers", &["Name", "Value"], resp.headers.iter().map(|h| vec![h.key.clone(), h.value.clone()]).collect()),
        Tab::Cookies => {
            if resp.cookies.is_empty() { widgets::empty_state(ui, Icon::Cookie, "No cookies", "The server did not set any cookie."); }
            else {
                grid(ui, "resp-cookies", &["Name", "Value", "Domain", "Path", "Expires", "Flags"], resp.cookies.iter().map(|c| vec![
                    c.name.clone(), c.value.clone(), c.domain.clone(), c.path.clone(),
                    c.expires.and_then(|t| chrono::DateTime::from_timestamp(t, 0)).map_or("Session".into(), |t| t.format("%Y-%m-%d %H:%M").to_string()),
                    [c.secure.then_some("Secure"), c.http_only.then_some("HttpOnly"), (!c.same_site.is_empty()).then_some(c.same_site.as_str())].into_iter().flatten().collect::<Vec<_>>().join(", "),
                ]).collect());
            }
        }
        Tab::Tests if r.view.captured.is_empty() => tests(ui, &result.tests),
        // One scroll area, so a long list never pushes the request editor away.
        Tab::Tests => { egui::ScrollArea::vertical().id_salt("saved-and-tests").auto_shrink(false).show(ui, |ui| {
            crate::views::reqvars::captured_list(ui, &r.view.captured, &secrets);
            if !result.tests.is_empty() { test_rows(ui, &result.tests); }
        }); }
        Tab::Timing => { egui::ScrollArea::vertical().show(ui, |ui| waterfall(ui, &resp.timings, ui.available_width().min(640.0))); }
        Tab::Network => { egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| network(ui, resp)); }
        Tab::Validation => if let Some(v) = &r.view.validation { crate::views::validation::ui(ui, v) },
        Tab::Visualize => {
            let html = result.visualizer.as_deref().unwrap_or("");
            if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Globe), "Open in browser").clicked() { open_in_browser(app, html, true); }
            widgets::hint(ui, "Text preview. Charts and styling are visible in the browser.");
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| { ui.add(egui::Label::new(html_to_text(html)).wrap().selectable(true)); });
        }
    }
}

/// Failed script lines; the request's own scripts can be opened at the line.
fn script_errors(ui: &mut Ui, app: &mut AppState, r: &mut RequestTab, result: &SendResult) {
    let p = pal(ui.ctx());
    let own = app.located(r.collection.as_deref(), &r.draft).scripts.len().saturating_sub(1);
    for e in result.script_errors.iter().take(4) {
        let post = e.phase == packet_script::Phase::PostResponse;
        let phase = if post { "Post-response" } else { "Pre-request" };
        ui.horizontal(|ui| {
            if e.script == own {
                let link = RichText::new(format!("{phase} script, line {}", e.line)).size(12.0).color(p.info).underline();
                if ui.add(egui::Label::new(link).sense(Sense::click())).on_hover_text("Show in the script editor").clicked() {
                    r.section = ReqSection::Scripts;
                    r.view.goto = Some((post, e.line));
                }
            } else {
                ui.label(RichText::new(format!("{phase} script of a folder or collection, line {}", e.line)).size(12.0).color(p.dim));
            }
            let what = match &e.test { Some(t) => format!("{t}: {}", e.message), None => e.message.clone() };
            ui.add(egui::Label::new(RichText::new(what).size(12.0).color(p.error)).truncate()).on_hover_text(&e.message);
        });
    }
}

fn status_line(ui: &mut Ui, app: &mut AppState, tab: u64, r: &mut RequestTab, resp: &Response) {
    let p = pal(ui.ctx());
    ui.horizontal(|ui| {
        let color = theme::status_color(&p, resp.status);
        let galley = ui.painter().layout_no_wrap(format!("{} {}", resp.status, resp.reason), theme::mono(12.5), color);
        let (rect, _) = ui.allocate_exact_size(galley.size() + vec2(18.0, 10.0), Sense::hover());
        ui.painter().rect_filled(rect, theme::RADIUS_SMALL, theme::alpha(color, 32));
        ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
        let stat = |ui: &mut Ui, text: String| ui.add(egui::Label::new(RichText::new(text).size(12.5).color(p.dim)).sense(Sense::hover()));
        ui.add_space(4.0);
        stat(ui, time_text(resp.timings.total_ms)).on_hover_ui(|ui| waterfall(ui, &resp.timings, 340.0));
        ui.label(RichText::new("·").color(p.faint));
        stat(ui, size_text(resp.response_header_bytes + resp.response_body_bytes)).on_hover_ui(|ui| {
            egui::Grid::new("sizes").num_columns(2).show(ui, |ui| {
                for (k, v) in [("Response headers", resp.response_header_bytes), ("Response body", resp.response_body_bytes), ("Decoded body", resp.body.len() as u64), ("Request headers", resp.request_header_bytes), ("Request body", resp.request_body_bytes)] {
                    ui.label(RichText::new(k).color(p.dim));
                    ui.label(size_text(v));
                    ui.end_row();
                }
            });
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let save = widgets::button(ui, widgets::Kind::Ghost, Some(Icon::Download), "Save response");
            egui::Popup::menu(&save).show(|ui| {
                ui.set_min_width(200.0);
                if ui.button("Save to a file…").clicked() { app.bg.save_as(&suggested_name(resp), resp.body.clone()); ui.close(); }
                let saved = r.saved.is_some() && r.collection.is_some();
                if ui.add_enabled(saved, egui::Button::new("Save as example")).on_disabled_hover_text("Save the request to a collection first").clicked() { save_example(app, r, resp); ui.close(); }
            });
            crate::views::validation::menu_button(ui, app, tab, r, resp);
        });
    });
}

fn content_type(resp: &Response) -> String { resp.header("content-type").unwrap_or("").to_ascii_lowercase() }
fn is_binary(resp: &Response) -> bool { resp.body.iter().take(4096).any(|&b| b == 0) || content_type(resp).starts_with("image/") && !content_type(resp).contains("svg") }

fn detect(resp: &Response) -> Lang {
    let l = Lang::from_mime(&content_type(resp));
    if l != Lang::Text { return l; }
    match resp.body.iter().find(|b| !b.is_ascii_whitespace()) { Some(b'{' | b'[') => Lang::Json, Some(b'<') => Lang::Xml, _ => Lang::Text }
}

pub fn format_xml(src: &str) -> String {
    let mut out = String::with_capacity(src.len() * 5 / 4);
    let mut depth = 0usize;
    let mut rest = src.trim();
    while !rest.is_empty() {
        let end = if rest.starts_with("<!--") { rest.find("-->").map(|i| i + 3) } else if rest.starts_with("<![CDATA[") { rest.find("]]>").map(|i| i + 3) }
            else if rest.starts_with('<') { rest.find('>').map(|i| i + 1) } else { rest.find('<') }.unwrap_or(rest.len());
        let (tok, tail) = rest.split_at(end);
        rest = tail.trim_start();
        let tok = tok.trim();
        if tok.starts_with("</") { depth = depth.saturating_sub(1); }
        if !out.is_empty() { out.push('\n'); }
        for _ in 0..depth.min(64) { out.push_str("  "); }
        out.push_str(tok);
        let opens = tok.starts_with('<') && !tok.starts_with("</") && !tok.starts_with("<?") && !tok.starts_with("<!") && !tok.ends_with("/>");
        if !opens { continue; }
        // Keep `<a>text</a>` on one line.
        if !rest.starts_with('<') && let Some(i) = rest.find('<') && rest[i..].starts_with("</") && let Some(j) = rest[i..].find('>') {
            out.push_str(rest[..i].trim_end());
            out.push_str(&rest[i..i + j + 1]);
            rest = rest[i + j + 1..].trim_start();
        } else {
            depth += 1;
        }
    }
    out
}

fn prettify(text: String, lang: Lang, indent: &str) -> String {
    match lang {
        Lang::Json => code::format_json(&text, indent),
        Lang::Xml => format_xml(&text),
        _ => text,
    }
}

fn hex_dump(b: &[u8]) -> String {
    use std::fmt::Write;
    let shown = &b[..b.len().min(1 << 20)];
    let mut s = String::with_capacity(shown.len() * 5);
    for (i, chunk) in shown.chunks(16).enumerate() {
        let _ = write!(s, "{:08x}  ", i * 16);
        for j in 0..16 { match chunk.get(j) { Some(x) => { let _ = write!(s, "{x:02x} "); } None => s.push_str("   ") } if j == 7 { s.push(' '); } }
        s.push_str(" |");
        for &x in chunk { s.push(if (0x20..0x7f).contains(&x) { x as char } else { '.' }); }
        s.push_str("|\n");
    }
    if shown.len() < b.len() { let _ = write!(s, "… {} more bytes not shown. Save to a file to see everything.", b.len() - shown.len()); }
    s
}

fn body(ui: &mut Ui, app: &mut AppState, tab: u64, v: &mut ViewState, resp: &Response) {
    let p = pal(ui.ctx());
    let lang = v.lang.unwrap_or_else(|| detect(resp));
    let binary = is_binary(resp);
    let view_id = egui::Id::unique(("response-text", tab));
    ui.horizontal(|ui| {
        widgets::segmented(ui, &mut v.mode, &[(Mode::Pretty, "Pretty"), (Mode::Raw, "Raw"), (Mode::Hex, "Hex"), (Mode::Preview, "Preview")]);
        if v.mode == Mode::Pretty && !binary {
            widgets::combo("resp-lang").width(100.0).selected_text(lang.label()).show_ui(ui, |ui| {
                for l in [Lang::Json, Lang::Xml, Lang::Html, Lang::JavaScript, Lang::Css, Lang::Yaml, Lang::Text] {
                    if ui.selectable_label(l == lang, l.label()).clicked() { v.lang = Some(l); }
                }
            });
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Copy, "Copy response body").clicked() { ui.ctx().copy_text(resp.text()); app.toasts.success("Response copied"); }
            let textual = matches!(v.mode, Mode::Pretty | Mode::Raw | Mode::Hex);
            let filterable = !binary && matches!(lang, Lang::Json | Lang::Xml | Lang::Html) && matches!(v.mode, Mode::Pretty | Mode::Raw);
            if filterable && widgets::ghost(ui, if v.show_filter { "Hide filter" } else { "Filter" }).on_hover_text("Show only part of the response").clicked() { v.show_filter = !v.show_filter; }
            if textual && widgets::icon_button_sized(ui, Icon::Search, "Search in response", 26.0, v.show_find).clicked() { v.show_find = !v.show_find; if v.show_find { ui.memory_mut(|m| m.request_focus(view_id.with("q"))); } }
            if textual && widgets::ghost(ui, if app.settings.wrap_lines { "No wrap" } else { "Wrap" }).clicked() { app.settings.wrap_lines = !app.settings.wrap_lines; app.settings_changed(); }
        });
    });
    if ui.rect_contains_pointer(ui.max_rect()) && !ui.ctx().egui_wants_keyboard_input() && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
        v.show_find = true;
        ui.memory_mut(|m| m.request_focus(view_id.with("q")));
    }
    if v.show_find && v.mode != Mode::Preview {
        ui.horizontal(|ui| {
            let q = ui.add(egui::TextEdit::singleline(&mut v.find.query).id(view_id.with("q")).hint_text("Search response").desired_width(260.0));
            if q.changed() { v.find.current = 0; v.find.jump = true; }
            let enter = q.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let n = v.find.count;
            ui.label(RichText::new(if n == 0 { "No results".into() } else { format!("{} / {n}", v.find.current + 1) }).size(12.0).color(p.dim));
            let prev = widgets::secondary(ui, "Previous").clicked();
            let next = widgets::secondary(ui, "Next").clicked();
            if n > 0 && (next || prev || enter) { v.find.current = (v.find.current + if prev { n - 1 } else { 1 }) % n; v.find.jump = true; }
            if enter { q.request_focus(); }
            if widgets::icon_button(ui, Icon::Close, "Close search").clicked() { v.show_find = false; v.find = Default::default(); }
        });
    }
    if resp.truncated { ui.label(RichText::new("The response is larger than the configured limit; only the first part is shown. Raise the limit in the request settings or use Send and download.").color(p.warn).size(12.0)); }
    if resp.body.is_empty() { widgets::empty_state(ui, Icon::Check, "Empty body", "The server returned no content."); return; }

    let filtered = if v.show_filter && !binary && matches!(lang, Lang::Json | Lang::Xml | Lang::Html) && matches!(v.mode, Mode::Pretty | Mode::Raw) { filter_bar(ui, app, tab, v, resp, lang) } else { None };
    let wrap = app.settings.wrap_lines;
    let text_view = |ui: &mut Ui, v: &mut ViewState, text: &Arc<String>, lang: Lang, salt: &str| {
        egui::Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.border)).corner_radius(theme::RADIUS).inner_margin(egui::Margin::symmetric(2, 6)).show(ui, |ui| {
            ui.take_available_space();
            let mut find = if v.show_find { std::mem::take(&mut v.find) } else { Default::default() };
            bigtext::show(ui, view_id.with(salt), text, lang, wrap, &mut find);
            if v.show_find { v.find = find; }
        });
    };
    if let Some(t) = filtered {
        if t.is_empty() { widgets::empty_state(ui, Icon::Search, "Nothing matches", "The expression found no value in this response."); }
        else { text_view(ui, v, &t, if t.trim_start().starts_with('<') { Lang::Xml } else { Lang::Json }, "filtered"); }
        return;
    }
    match v.mode {
        Mode::Pretty if binary => image_or_binary(ui, app, v, resp),
        Mode::Pretty => {
            if v.pretty.as_ref().is_none_or(|x| x.0 != lang) && !v.pending {
                let unit = " ".repeat(app.settings.indent.max(1) as usize);
                let text = resp.text();
                if text.len() < 1_000_000 { v.pretty = Some((lang, Arc::new(prettify(text, lang, &unit)))); }
                else {
                    v.pending = true;
                    app.bg.blocking(move || Arc::new(prettify(text, lang, &unit)), move |app, out| {
                        if let Some(r) = app.request_tab_mut(tab) { r.view.pretty = Some((lang, out)); r.view.pending = false; }
                    });
                }
            }
            match v.pretty.clone() { Some((_, t)) => text_view(ui, v, &t, lang, "pretty"), None => { ui.spinner(); } }
        }
        Mode::Raw => {
            let t = v.raw.get_or_insert_with(|| Arc::new(resp.text())).clone();
            text_view(ui, v, &t, Lang::Text, "raw");
        }
        Mode::Hex => {
            let t = v.hex.get_or_insert_with(|| Arc::new(hex_dump(&resp.body))).clone();
            text_view(ui, v, &t, Lang::Text, "hex");
        }
        Mode::Preview => {
            if binary { image_or_binary(ui, app, v, resp); }
            else if content_type(resp).contains("html") || lang == Lang::Html {
                let t = v.preview.get_or_insert_with(|| Arc::new(html_to_text(&resp.text()))).clone();
                ui.horizontal(|ui| {
                    if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Globe), "Open in browser").clicked() { open_in_browser(app, &resp.text(), false); }
                    widgets::hint(ui, "Readable text preview. Scripts stay disabled in the browser.");
                });
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| { ui.add(egui::Label::new(t.as_str()).wrap().selectable(true)); });
            } else if content_type(resp).contains("markdown") {
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    let mut cache = egui_commonmark::CommonMarkCache::default();
                    egui_commonmark::CommonMarkViewer::new().show(ui, &mut cache, &resp.text());
                });
            } else {
                let t = v.raw.get_or_insert_with(|| Arc::new(resp.text())).clone();
                text_view(ui, v, &t, Lang::Text, "preview");
            }
        }
    }
}

/// The filter box. Returns the text to show instead of the body, once the expression has been applied.
fn filter_bar(ui: &mut Ui, app: &mut AppState, tab: u64, v: &mut ViewState, resp: &Response, lang: Lang) -> Option<Arc<String>> {
    let p = pal(ui.ctx());
    let json = lang == Lang::Json;
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 40.0).max(120.0);
        ui.add(egui::TextEdit::singleline(&mut v.filter).id(egui::Id::unique(("response-filter", tab))).font(theme::mono(12.5)).desired_width(width).margin(egui::Margin::symmetric(9, 5))
            .hint_text(if json { "JSONPath, such as $.data[*].id" } else { "XPath, such as //item/name" }));
        let help = ui.add_sized(vec2(28.0, 26.0), egui::Button::new(RichText::new("?").size(12.5).color(p.dim)));
        help.on_hover_ui(|ui| {
            ui.set_max_width(360.0);
            ui.label(theme::semibold(if json { "JSONPath" } else { "XPath" }));
            let lines: &[&str] = if json { &["$.data[0]          first item", "$.data[*].id       every id", "$..name            every name, at any depth", "$.data[?@.paid == true]", "data.0.id          a plain path works too"] }
                else { &["//item             every item", "//item[1]/name     name of the first item", "//item/@id         an attribute", "count(//item)      how many"] };
            for l in lines { ui.label(RichText::new(*l).monospace().size(12.0)); }
        });
    });
    let query = v.filter.trim().to_string();
    if query.is_empty() { v.filtered = None; return None; }
    if v.filtered.as_ref().is_none_or(|x| x.0 != query) && !v.filtering {
        v.filtering = true;
        let (body, mime) = (resp.body.clone(), content_type(resp));
        let sent = resp.body.as_ptr() as usize;
        app.bg.blocking(move || { let out = packet_engine::declare::filter(&query, &body, &mime).map(Arc::new).map_err(|e| format!("{e:#}")); (query, out) }, move |app, (query, out)| {
            if let Some(r) = app.request_tab_mut(tab) {
                r.view.filtering = false;
                // A newer response makes this result stale; the next frame filters again.
                if r.result.as_ref().and_then(|x| x.response.as_ref()).is_some_and(|x| x.body.as_ptr() as usize == sent) { r.view.filtered = Some((query, out)); }
            }
        });
    }
    match &v.filtered {
        Some((_, Ok(t))) => Some(t.clone()),
        Some((_, Err(e))) => { ui.add(egui::Label::new(RichText::new(e).size(12.0).color(p.error)).wrap()); None }
        None => { ui.spinner(); None }
    }
}

fn image_or_binary(ui: &mut Ui, app: &mut AppState, v: &mut ViewState, resp: &Response) {
    let ct = content_type(resp);
    if ct.starts_with("image/") {
        if v.image.is_none() && !v.pending && let Ok(img) = image::load_from_memory(&resp.body) {
            let img = img.thumbnail(2048, 2048).to_rgba8();
            let ci = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
            v.image = Some(ui.ctx().load_texture("response-image", ci, Default::default()));
        }
        if let Some(t) = &v.image {
            egui::ScrollArea::both().show(ui, |ui| { ui.add(egui::Image::new(t).max_width(ui.available_width()).shrink_to_fit()); });
            return;
        }
    }
    widgets::empty_state(ui, Icon::Lock, "Binary content", &format!("{} of {}. Use the Hex view or save it to a file.", size_text(resp.body.len() as u64), if ct.is_empty() { "unknown type" } else { &ct }));
    ui.vertical_centered(|ui| {
        ui.add_space(8.0);
        if widgets::secondary(ui, "Save to a file…").clicked() { app.bg.save_as(&suggested_name(resp), resp.body.clone()); }
    });
}

/// Structure-preserving plain text: headings, list bullets and paragraphs; scripts and styles dropped.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    let mut skip: Option<String> = None;
    while !rest.is_empty() {
        let lt = rest.find('<').unwrap_or(rest.len());
        let (text, tail) = rest.split_at(lt);
        if skip.is_none() {
            let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if !words.is_empty() {
                if text.starts_with(char::is_whitespace) && !out.ends_with(['\n', ' ']) && !out.is_empty() { out.push(' '); }
                out.push_str(&words);
                if text.ends_with(char::is_whitespace) { out.push(' '); }
            }
        }
        if tail.is_empty() { break; }
        let end = if tail.starts_with("<!--") { tail.find("-->").map(|i| i + 3) } else { tail.find('>').map(|i| i + 1) }.unwrap_or(tail.len());
        let tag = &tail[..end];
        rest = &tail[end..];
        let closing = tag.starts_with("</");
        let name: String = tag.trim_start_matches(['<', '/']).chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
        if let Some(s) = &skip { if closing && *s == name { skip = None; } continue; }
        if !closing && matches!(name.as_str(), "script" | "style" | "noscript" | "svg" | "template") && !tag.ends_with("/>") { skip = Some(name); continue; }
        let block = matches!(name.as_str(), "p" | "div" | "br" | "tr" | "li" | "ul" | "ol" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "table" | "section" | "article" | "header" | "footer" | "nav" | "title" | "form" | "pre");
        if block {
            while out.ends_with(' ') { out.pop(); }
            if !out.is_empty() && !out.ends_with('\n') { out.push('\n'); }
            if !closing && name.len() == 2 && name.starts_with('h') && name != "hr" { if !out.ends_with("\n\n") && !out.is_empty() { out.push('\n'); } out.push_str(&"#".repeat((name.as_bytes()[1] - b'0') as usize)); out.push(' '); }
            if !closing && name == "li" { out.push_str("• "); }
        } else if name == "td" && closing { out.push_str("   "); }
    }
    for (e, c) in [("&nbsp;", " "), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#39;", "'"), ("&amp;", "&")] { out = out.replace(e, c); }
    out.trim().to_string()
}

fn open_in_browser(app: &mut AppState, html: &str, scripts: bool) {
    // The page comes from an untrusted server: block scripts (except for our own visualizer) and frames.
    let csp = if scripts { "default-src 'none'; script-src 'unsafe-inline' https:; style-src 'unsafe-inline' https:; img-src data: https:; font-src https: data:" }
        else { "default-src 'none'; style-src 'unsafe-inline' https:; img-src data: https:; font-src https: data:" };
    let page = format!("<!doctype html><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\">\n{html}");
    let path = std::env::temp_dir().join(format!("packet-preview-{}.html", new_id()));
    let written = {
        use std::io::Write;
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        { use std::os::unix::fs::OpenOptionsExt; o.mode(0o600); }
        o.open(&path).and_then(|mut f| f.write_all(page.as_bytes()))
    };
    if let Err(e) = written.and_then(|_| webbrowser::open(&format!("file://{}", path.display()))) { app.toasts.error(format!("Could not open the preview: {e}")); }
}

pub fn grid(ui: &mut Ui, id: &str, headers: &[&str], rows: Vec<Vec<String>>) {
    let p = pal(ui.ctx());
    let w = ui.available_width();
    let first = (w * 0.26).clamp(120.0, 260.0);
    let other = ((w - first) / (headers.len() - 1) as f32 - 10.0).max(80.0);
    let width = |i: usize| if i == 0 { first } else { other };
    ui.horizontal(|ui| for (i, h) in headers.iter().enumerate() {
        let (rect, _) = ui.allocate_exact_size(vec2(width(i), 20.0), Sense::hover());
        ui.painter().text(rect.left_center() + vec2(6.0, 0.0), egui::Align2::LEFT_CENTER, h, theme::ui_font(11.5), p.faint);
    });
    egui::ScrollArea::vertical().id_salt(id).auto_shrink(false).show_rows(ui, 24.0, rows.len(), |ui, range| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for row in &rows[range] {
            ui.horizontal(|ui| for (i, cell) in row.iter().enumerate() {
                let (rect, r) = ui.allocate_exact_size(vec2(width(i), 24.0), Sense::click());
                if r.hovered() { ui.painter().rect_filled(rect, 4, p.hover); }
                ui.painter().line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0, p.border));
                widgets::paint_text(ui.painter(), rect.left_center() + vec2(6.0, 0.0), rect.width() - 10.0, cell, theme::mono(12.0), if i == 0 { p.text } else { p.dim });
                if r.clicked() { ui.ctx().copy_text(cell.clone()); }
                r.on_hover_text(format!("{cell}\n\nClick to copy"));
            });
        }
    });
}

fn tests(ui: &mut Ui, tests: &[TestResult]) {
    if tests.is_empty() { widgets::empty_state(ui, Icon::Check, "No tests", "Add checks on the Checks tab, or pm.test(…) calls to the post-response script."); return; }
    egui::ScrollArea::vertical().id_salt("tests").auto_shrink(false).show(ui, |ui| test_rows(ui, tests));
}

fn test_rows(ui: &mut Ui, tests: &[TestResult]) {
    let p = pal(ui.ctx());
    let id = egui::Id::unique("test-filter");
    let mut filter: u8 = ui.data(|d| d.get_temp(id)).unwrap_or(0);
    widgets::segmented(ui, &mut filter, &[(0, "All"), (1, "Passed"), (2, "Failed"), (3, "Skipped")]);
    ui.data_mut(|d| d.insert_temp(id, filter));
    for t in tests.iter().filter(|t| match filter { 1 => t.passed, 2 => !t.passed && !t.skipped, 3 => t.skipped, _ => true }) {
        ui.horizontal(|ui| {
            let (label, c) = if t.skipped { ("SKIP", p.faint) } else if t.passed { ("PASS", p.success) } else { ("FAIL", p.error) };
            widgets::chip(ui, label, c);
            ui.label(&t.name);
            if let Some(e) = &t.error { ui.add(egui::Label::new(RichText::new(e).color(p.dim).size(12.0)).wrap().selectable(true)); }
        });
    }
}

fn waterfall(ui: &mut Ui, t: &Timings, width: f32) {
    let p = pal(ui.ctx());
    let phases = [("Prepare", t.prepare_ms, p.faint), ("DNS lookup", t.dns_ms, p.info), ("TCP handshake", t.tcp_ms, p.violet), ("TLS handshake", t.tls_ms, p.accent), ("Waiting (TTFB)", t.ttfb_ms, p.warn), ("Download", t.download_ms, p.success)];
    let sum: f64 = phases.iter().map(|x| x.1).sum::<f64>().max(t.total_ms).max(0.001);
    let bar = (width - 200.0).max(80.0);
    let mut at = 0.0;
    for (name, ms, color) in phases {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(width, 20.0), Sense::hover());
            ui.painter().text(rect.left_center(), egui::Align2::LEFT_CENTER, name, theme::ui_font(12.0), p.dim);
            let track = egui::Rect::from_min_size(rect.min + vec2(116.0, 5.0), vec2(bar, 10.0));
            ui.painter().rect_filled(track, 3, theme::alpha(p.faint, 30));
            let x = track.left() + (at / sum) as f32 * bar;
            let w = ((ms / sum) as f32 * bar).max(if ms > 0.0 { 2.0 } else { 0.0 });
            ui.painter().rect_filled(egui::Rect::from_min_size(egui::pos2(x, track.top()), vec2(w, 10.0)), 3, color);
            ui.painter().text(rect.right_center(), egui::Align2::RIGHT_CENTER, format!("{ms:.2} ms"), theme::mono(11.0), p.text);
        });
        at += ms;
    }
    ui.separator();
    ui.label(theme::semibold(format!("Total {}", time_text(t.total_ms))));
}

fn network(ui: &mut Ui, resp: &Response) {
    let p = pal(ui.ctx());
    let n = &resp.net;
    let pairs = |ui: &mut Ui, id: &str, rows: &[(&str, &str)]| {
        egui::Grid::new(id).num_columns(2).spacing([24.0, 6.0]).show(ui, |ui| {
            for (k, v) in rows.iter().filter(|r| !r.1.is_empty()) {
                ui.label(RichText::new(*k).color(p.dim));
                ui.add(egui::Label::new(RichText::new(*v).monospace()).selectable(true));
                ui.end_row();
            }
        });
    };
    widgets::caption(ui, "Connection");
    pairs(ui, "net", &[("HTTP version", &n.http_version), ("Local address", &n.local_addr), ("Remote address", &n.remote_addr)]);
    if !n.tls_protocol.is_empty() {
        ui.add_space(8.0);
        widgets::caption(ui, "TLS");
        pairs(ui, "tls", &[("Protocol", &n.tls_protocol), ("Cipher", &n.cipher), ("Certificate CN", &n.cert_cn), ("Issuer CN", &n.issuer_cn), ("Valid until", &n.cert_expires)]);
        if let Some(e) = &n.tls_error { ui.label(RichText::new(format!("Certificate not verified: {e}")).color(p.warn)); }
    }
    if !resp.redirects.is_empty() {
        ui.add_space(8.0);
        widgets::caption(ui, "Redirects");
        for h in &resp.redirects { ui.label(RichText::new(format!("{}  {} {}", h.status, h.sent.method, h.sent.url)).monospace()); }
    }
    ui.add_space(8.0);
    widgets::caption(ui, "Request as sent");
    ui.label(RichText::new(format!("{} {}", resp.sent.method, resp.sent.url)).monospace());
    for h in &resp.sent.headers { ui.label(RichText::new(format!("{}: {}", h.key, crate::state::send::mask_header(&h.key, &h.value))).monospace().color(p.dim)); }
}

fn events(ui: &mut Ui, r: &mut RequestTab) {
    let p = pal(ui.ctx());
    ui.horizontal(|ui| {
        widgets::chip(ui, if r.cancel.is_some() { "Streaming" } else { "Closed" }, if r.cancel.is_some() { p.success } else { p.faint });
        ui.label(RichText::new(format!("{} events", r.events.iter().filter(|e| matches!(e, SessionEvent::Received(_))).count())).color(p.dim));
        if r.cancel.is_some() { if widgets::secondary(ui, "Disconnect").clicked() { r.cancel_now(); } }
        else if widgets::ghost(ui, "Clear").clicked() { r.events.clear(); }
    });
    egui::ScrollArea::vertical().id_salt("events").auto_shrink(false).stick_to_bottom(true).show_rows(ui, 24.0, r.events.len(), |ui, range| {
        for e in &r.events[range] {
            let (kind, color, text) = match e {
                SessionEvent::Connected { detail } => ("open", p.success, detail.clone()),
                SessionEvent::Received(m) => (if m.label.is_empty() { "message" } else { m.label.as_str() }, p.info, m.text.clone()),
                SessionEvent::Sent(m) => ("sent", p.warn, m.text.clone()),
                SessionEvent::Info(t) => ("info", p.dim, t.clone()),
                SessionEvent::Error(t) => ("error", p.error, t.clone()),
                SessionEvent::Closed { reason } => ("closed", p.faint, reason.clone()),
            };
            let (rect, resp) = widgets::row(ui, 24.0, false);
            widgets::paint_text(ui.painter(), rect.left_center() + vec2(4.0, 0.0), 90.0, kind, theme::mono(11.0), color);
            widgets::paint_text(ui.painter(), rect.left_center() + vec2(100.0, 0.0), rect.width() - 104.0, &text.replace('\n', " "), theme::mono(12.0), p.text);
            if resp.clicked() { ui.ctx().copy_text(text.clone()); }
            resp.on_hover_text(text.chars().take(2000).collect::<String>());
        }
    });
}

#[cfg(test)]
mod tests_ {
    use super::*;
    #[test] fn html_text_and_xml_indent() {
        assert_eq!(html_to_text("<html><style>x{}</style><h1>Hi</h1><p>a <b>b</b> &amp; c</p><ul><li>one</li></ul></html>"), "# Hi\na b & c\n• one");
        assert_eq!(format_xml("<a><b>1</b><c/></a>"), "<a>\n  <b>1</b>\n  <c/>\n</a>");
    }
    #[test] fn file_name_cannot_escape() {
        let r = Response { headers: vec![KeyValue::new("Content-Disposition", "attachment; filename=\"../../etc/x\"")], ..Default::default() };
        assert_eq!(suggested_name(&r), "x");
    }
}
