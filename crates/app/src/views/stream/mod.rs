//! Editor for non-HTTP requests (WebSocket, Socket.IO, gRPC, MQTT, Kafka, MCP, AI), drawn inside
//! the active tab. Each protocol module supplies its sections; this one owns sessions and layout.
mod ai_request;
mod demo;
mod grpc;
mod kafka;
mod mcp;
pub mod messages;
mod mqtt;
mod socketio;
#[cfg(test)]
mod tests;
mod websocket;

pub use demo::demo;

use crate::{
    state::{Action, AppState, RequestTab, TabKind, method_label},
    theme::{self, pal},
    views::{auth, request, reqsettings},
    widgets::{self, Icon, code::Code, highlight::{Lang, VarCtx}, kvtable::Table, varfield::Field},
};
use packet_core::*;
use eframe::egui::{self, Frame, Id, Margin, RichText, Stroke, Ui, vec2};
use std::{collections::HashMap, time::{Duration, Instant}};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Sec { #[default] Main, Define, Tools, Prompts, Resources, Requests, Raw, Listen, Params, Auth, Headers, Options, Settings }

#[derive(Default)]
pub enum Status {
    #[default] Idle,
    Connecting { since: Instant },
    Open { since: Instant },
    Closed { after: Duration, reason: String },
}

pub struct Conn {
    tx: UnboundedSender<SessionCmd>,
    generation: u64,
    /// The request as connected, to tell the user when edits need a reconnect.
    snapshot: Request,
}
impl Drop for Conn {
    fn drop(&mut self) { let _ = self.tx.send(SessionCmd::Close); }
}

/// What one tab shows besides its draft.
#[derive(Default)]
pub struct Page {
    pub sec: Sec,
    pub status: Status,
    pub conn: Option<Conn>,
    pub log: messages::Log,
    pub error: Option<String>,
    pub grpc: grpc::View,
    pub mcp: mcp::View,
    pub ai: ai_request::View,
}

impl Page {
    pub fn open(&self) -> bool { matches!(self.status, Status::Open { .. }) }
    pub fn live(&self) -> bool { self.conn.is_some() }

    /// False when there is no connection to take the command.
    pub fn command(&self, cmd: SessionCmd) -> bool { self.conn.as_ref().is_some_and(|c| c.tx.send(cmd).is_ok()) }

    pub fn disconnect(&mut self) {
        let Some(conn) = &self.conn else { return };
        let _ = conn.tx.send(SessionCmd::Close);
    }

    fn on_event(&mut self, event: SessionEvent) {
        self.log.event(&event);
        if self.mcp.on_event(&event) { self.sec = Sec::Requests; }
        self.ai.on_event(&event);
        match event {
            SessionEvent::Connected { .. } => { self.status = Status::Open { since: Instant::now() }; self.error = None; }
            SessionEvent::Info(s) => if s.contains("; reconnecting in ") { self.status = Status::Connecting { since: Instant::now() }; },
            SessionEvent::Error(e) => self.error = Some(e),
            SessionEvent::Closed { reason } => {
                let after = match &self.status { Status::Open { since } => since.elapsed(), _ => Duration::ZERO };
                self.status = Status::Closed { after, reason };
                self.conn = None;
            }
            SessionEvent::Sent(_) | SessionEvent::Received(_) => {}
        }
    }
}

#[derive(Default)]
pub struct State {
    pub pages: HashMap<u64, Box<Page>>,
    generation: u64,
    pub graphql: crate::views::graphql::State,
}

impl State {
    /// A tab went away: drop any session belonging to it.
    pub fn closed(&mut self, tab: u64) {
        self.pages.remove(&tab);
        self.graphql.closed(tab);
    }

    fn deliver(&mut self, tab: u64, generation: u64, batch: Vec<SessionEvent>) {
        let Some(page) = self.pages.get_mut(&tab) else { return };
        if page.conn.as_ref().is_none_or(|c| c.generation != generation) { return; }
        for e in batch { page.on_event(e); }
    }
}

pub fn open_session(app: &AppState, collection: Option<&str>, draft: &Request) -> anyhow::Result<packet_proto::Session> {
    let _runtime = app.bg.handle.enter();
    app.engine.connect(&app.located(collection, draft), &app.scopes_of(collection, &draft.url))
}

pub fn connect(app: &mut AppState, tab: u64, collection: Option<&str>, draft: &Request, page: &mut Page) {
    page.error = None;
    let located = app.located(collection, draft);
    let scopes = app.scopes_of(collection, &draft.url);
    if app.hold_for_references(crate::views::prompts::Pending::Connect { tab }, &located, &scopes, true) { return; }
    let opened = open_session(app, collection, draft);
    app.asks.done();
    let session = match opened {
        Ok(s) => s,
        Err(e) => {
            page.error = Some(format!("{e:#}"));
            page.log.event(&SessionEvent::Error(format!("{e:#}")));
            return;
        }
    };
    app.stream.generation += 1;
    let generation = app.stream.generation;
    page.conn = Some(Conn { tx: session.tx, generation, snapshot: draft.clone() });
    page.status = Status::Connecting { since: Instant::now() };
    page.mcp.reset();
    page.ai.reset();
    let bg = app.bg.clone();
    let mut rx = session.rx;
    app.bg.handle.spawn(async move {
        while let Some(first) = rx.recv().await {
            let mut batch = vec![first];
            while batch.len() < 500 && let Ok(e) = rx.try_recv() { batch.push(e); }
            bg.apply(move |app| app.stream.deliver(tab, generation, batch));
            // Batches bursts so a chatty stream cannot flood the UI queue.
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    });
}

/// Fields that may change while connected without needing a reconnect.
fn connection_part(r: &Request) -> Request {
    let mut r = r.clone();
    r.name.clear();
    r.docs.clear();
    for k in ["saved_messages", "sio.args", "ws.format", "send.format"] { r.options.shift_remove(k); }
    match &mut r.protocol {
        Protocol::WebSocket { message, .. } => message.clear(),
        Protocol::SocketIo { message, event, listen, .. } => { message.clear(); event.clear(); listen.clear(); }
        Protocol::Grpc { message, .. } => message.clear(),
        Protocol::Mqtt { message, publish_topic, topics, .. } => { message.clear(); publish_topic.clear(); topics.clear(); }
        Protocol::Kafka { message, topic, .. } => { message.clear(); topic.clear(); }
        Protocol::Mcp { method, arguments, .. } => { method.clear(); arguments.clear(); }
        Protocol::Ai { prompt, .. } => prompt.clear(),
        Protocol::Http => {}
    }
    r
}

pub struct Cx<'a> {
    pub app: &'a mut AppState,
    pub tab: u64,
    pub r: &'a mut RequestTab,
    pub page: &'a mut Page,
    pub vars: &'a VarCtx,
}

impl Cx<'_> {
    pub fn connect(&mut self) { connect(self.app, self.tab, self.r.collection.as_deref(), &self.r.draft, self.page); }
    /// `{{variables}}` in composer text, as the request would see them.
    pub fn resolve(&self, text: &str) -> String { self.app.scopes_of(self.r.collection.as_deref(), &self.r.draft.url).resolve(text) }
    pub fn send(&mut self, label: impl Into<String>, text: String, binary: Option<Vec<u8>>) {
        if !self.page.command(SessionCmd::Send { label: label.into(), text, binary }) { self.app.toasts.error("Not connected"); }
    }
}

pub fn opt<'a>(r: &'a Request, key: &str) -> &'a str { r.options.get(key).map_or("", String::as_str) }
pub fn set_opt(r: &mut Request, key: &str, value: &str) {
    if value.is_empty() { r.options.shift_remove(key); } else { r.options.insert(key.into(), value.into()); }
}
pub fn option_input(ui: &mut Ui, r: &mut Request, key: &str, label: &str, hint: &str) {
    let mut v = opt(r, key).to_string();
    widgets::form_row(ui, label, |ui| {
        if widgets::input(ui, &mut v, hint, ui.available_width().min(320.0)).changed() { set_opt(r, key, &v); }
    });
}
/// The first choice is the default and is not stored.
pub fn option_choice(ui: &mut Ui, r: &mut Request, key: &str, label: &str, choices: &[(&str, &str)]) {
    let current = opt(r, key).to_string();
    let shown = choices.iter().find(|c| c.0 == current).unwrap_or(&choices[0]).1;
    widgets::form_row(ui, label, |ui| {
        crate::widgets::combo(key).width(220.0).selected_text(shown).show_ui(ui, |ui| {
            for (i, (value, name)) in choices.iter().enumerate() {
                if ui.selectable_label(shown == *name, *name).clicked() { set_opt(r, key, if i == 0 { "" } else { value }); }
            }
        });
    });
}
pub fn option_check(ui: &mut Ui, r: &mut Request, key: &str, label: &str, default: bool) {
    let mut on = match opt(r, key) { "" => default, v => v == "true" };
    widgets::form_row(ui, label, |ui| {
        if ui.checkbox(&mut on, "").changed() { set_opt(r, key, if on == default { "" } else if on { "true" } else { "false" }); }
    });
}

/// Reconnect, handshake and size limits, shared by WebSocket, Socket.IO and MQTT.
pub fn transport_options(ui: &mut Ui, r: &mut Request) {
    widgets::caption(ui, "Connection");
    option_input(ui, r, "reconnect.attempts", "Reconnect attempts", "0");
    option_input(ui, r, "reconnect.delay_ms", "Reconnect delay (ms)", "5000");
    option_input(ui, r, "handshake_timeout_ms", "Handshake timeout (ms)", "request timeout");
    option_input(ui, r, "max_message_bytes", "Largest message (bytes)", "0 = no limit");
}

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Format { #[default] Text, Json, Hex, Base64 }
impl Format {
    pub const ALL: &[(Format, &str)] = &[(Format::Text, "Text"), (Format::Json, "JSON"), (Format::Hex, "Hex"), (Format::Base64, "Base64")];
    pub fn of(r: &Request) -> Self { match opt(r, "send.format") { "json" => Self::Json, "hex" => Self::Hex, "base64" => Self::Base64, _ => Self::Text } }
    pub fn id(self) -> &'static str { match self { Self::Text => "", Self::Json => "json", Self::Hex => "hex", Self::Base64 => "base64" } }
    pub fn lang(self) -> Lang { if self == Self::Json { Lang::Json } else { Lang::Text } }
    /// Bytes for the binary formats; `None` sends the text as it is.
    pub fn decode(self, text: &str) -> anyhow::Result<Option<Vec<u8>>> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        Ok(match self {
            Self::Hex => Some(packet_proto::common::from_hex(text)?),
            Self::Base64 => Some(STANDARD.decode(text.split_whitespace().collect::<String>())?),
            _ => None,
        })
    }
}

/// Format picker, saved messages and the editor that fills the pane. Returns true when "send" was pressed.
pub fn composer(ui: &mut Ui, cx: &mut Cx, text: &mut String, send: &str, enabled: bool) -> bool {
    let mut format = Format::of(&cx.r.draft);
    let mut pressed = false;
    ui.horizontal(|ui| {
        if widgets::segmented(ui, &mut format, Format::ALL) { set_opt(&mut cx.r.draft, "send.format", format.id()); }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_enabled_ui(enabled, |ui| {
                pressed = widgets::button(ui, widgets::Kind::Primary, Some(Icon::Send), send).clicked();
            });
            if matches!(cx.r.draft.protocol, Protocol::WebSocket { .. }) {
                ui.add_enabled_ui(cx.page.open(), |ui| {
                    if widgets::ghost(ui, "Ping").clicked() { cx.send("ping", String::new(), None); }
                });
            }
            if let Some(saved) = messages::saved_menu(ui, &mut cx.r.draft, "", text) { *text = saved.text; }
            if format == Format::Json && widgets::ghost(ui, "Format").clicked() {
                *text = crate::widgets::code::format_json(text, "  ");
            }
        });
    });
    let id = Id::unique(("compose", cx.tab));
    Code::new(id, format.lang()).vars(cx.vars).wrap(cx.app.settings.wrap_lines).hint("Message").show(ui, text);
    pressed
}

pub fn scrolled(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    egui::ScrollArea::vertical().id_salt("stream-section").auto_shrink(false).show(ui, add);
}

fn common_section(ui: &mut Ui, cx: &mut Cx, sec: Sec) {
    scrolled(ui, |ui| match sec {
        Sec::Params => {
            widgets::caption(ui, "Query parameters");
            Table::new(Id::unique(("s-params", cx.tab))).vars(cx.vars).show_tight(ui, &mut cx.r.draft.params);
        }
        Sec::Headers => {
            widgets::caption(ui, if matches!(cx.r.draft.protocol, Protocol::Kafka { .. }) { "Record headers" } else { "Headers" });
            Table::new(Id::unique(("s-headers", cx.tab))).vars(cx.vars).show_tight(ui, &mut cx.r.draft.headers);
        }
        Sec::Auth => {
            let inherited = cx.app.located(cx.r.collection.as_deref(), &Request { auth: Auth::Inherit, ..cx.r.draft.clone() }).auth;
            let collection = cx.r.collection.clone();
            auth::editor(ui, cx.app, &mut cx.r.draft.auth, &auth::Ctx { vars: cx.vars, tab: cx.tab, collection, inherited: Some(&inherited) });
        }
        Sec::Settings => reqsettings::editor(ui, &mut cx.r.draft.settings, Some(&cx.app.settings.request)),
        _ => {}
    });
}

pub fn count(n: usize) -> String { if n == 0 { String::new() } else { n.to_string() } }
fn dot(on: bool) -> String { if on { "●".into() } else { String::new() } }

fn sections(cx: &Cx) -> Vec<(Sec, &'static str, String)> {
    let d = &cx.r.draft;
    let params = (Sec::Params, "Params", count(d.params.iter().filter(|x| x.enabled).count()));
    let auth = (Sec::Auth, "Authorization", dot(!matches!(d.auth, Auth::Inherit | Auth::None)));
    let headers = (Sec::Headers, "Headers", count(d.headers.iter().filter(|x| x.enabled).count()));
    let settings = (Sec::Settings, "Settings", String::new());
    let options = (Sec::Options, "Options", dot(d.options.keys().any(|k| k != "saved_messages" && k != "send.format" && k != "sio.args")));
    match &d.protocol {
        Protocol::WebSocket { .. } => vec![(Sec::Main, "Message", String::new()), params, auth, headers, options, settings],
        Protocol::SocketIo { listen, .. } => vec![(Sec::Main, "Message", String::new()), (Sec::Listen, "Listen", count(listen.len())), params, auth, headers, options, settings],
        Protocol::Grpc { metadata, proto_files, .. } => vec![(Sec::Main, "Message", String::new()), (Sec::Define, "Service definition", count(proto_files.len())), (Sec::Headers, "Metadata", count(metadata.iter().filter(|x| x.enabled).count())), auth, options, settings],
        Protocol::Mqtt { topics, .. } => vec![(Sec::Main, "Message", String::new()), (Sec::Listen, "Topics", count(topics.iter().filter(|t| t.subscribed).count())), auth, headers, options, settings],
        Protocol::Kafka { .. } => vec![(Sec::Main, "Produce", String::new()), (Sec::Listen, "Consume", String::new()), auth, headers, options, settings],
        Protocol::Mcp { .. } => mcp::sections(cx, auth, headers, settings),
        Protocol::Ai { .. } => vec![(Sec::Main, "Prompt", String::new()), (Sec::Options, "Parameters", String::new()), auth, headers, settings],
        Protocol::Http => vec![],
    }
}

fn section(ui: &mut Ui, cx: &mut Cx) {
    let sec = cx.page.sec;
    if matches!(sec, Sec::Params | Sec::Auth | Sec::Settings) || sec == Sec::Headers && !matches!(cx.r.draft.protocol, Protocol::Grpc { .. }) {
        return common_section(ui, cx, sec);
    }
    match cx.r.draft.protocol {
        Protocol::WebSocket { .. } => websocket::section(ui, cx, sec),
        Protocol::SocketIo { .. } => socketio::section(ui, cx, sec),
        Protocol::Grpc { .. } => grpc::section(ui, cx, sec),
        Protocol::Mqtt { .. } => mqtt::section(ui, cx, sec),
        Protocol::Kafka { .. } => kafka::section(ui, cx, sec),
        Protocol::Mcp { .. } => mcp::section(ui, cx, sec),
        Protocol::Ai { .. } => ai_request::section(ui, cx, sec),
        Protocol::Http => {}
    }
}

fn title_row(ui: &mut Ui, cx: &mut Cx) {
    let p = pal(ui.ctx());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let label = method_label(&cx.r.draft);
        widgets::chip(ui, &label, theme::method_color(&p, &label));
        for part in &cx.app.located(cx.r.collection.as_deref(), &cx.r.draft).path {
            ui.label(RichText::new(part).color(p.dim).size(12.5));
            ui.label(RichText::new("/").color(p.faint).size(12.5));
        }
        let name = ui.add(egui::Label::new(theme::semibold(&cx.r.draft.name).size(13.5)).sense(egui::Sense::click()).truncate()).on_hover_text("Rename");
        if name.clicked() { cx.app.dialog = Some(crate::views::dialogs::Dialog::rename_tab(cx.tab, cx.r.draft.name.clone())); }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Save), "Save").on_hover_text(crate::views::shortcuts::text(ui.ctx(), Action::Save)).clicked() { cx.app.actions.push(Action::Save); }
        });
    });
}

/// The bordered address strip, matching the HTTP URL bar.
pub fn address_frame(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let p = pal(ui.ctx());
    Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.border_strong)).corner_radius(theme::RADIUS).inner_margin(Margin::symmetric(8, 3)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.horizontal(add);
    });
}

pub fn separator(ui: &mut Ui) {
    let p = pal(ui.ctx());
    let (sep, _) = ui.allocate_exact_size(vec2(1.0, 20.0), egui::Sense::hover());
    ui.painter().rect_filled(sep, 0, p.border_strong);
}

/// URL field with `params` folded into the text, as in the HTTP editor.
pub fn url_field(ui: &mut Ui, cx: &mut Cx, hint: &str) {
    let mut url = request::compose_url(&cx.r.draft);
    let width = (ui.available_width() - 4.0).max(100.0);
    let (resp, done) = Field::new(Id::unique("url")).vars(cx.vars).hint(hint).bare().size(13.0).width(width).show(ui, &mut url);
    if resp.changed() || done { request::apply_url(&mut cx.r.draft, &url); }
}

fn connection_bar(ui: &mut Ui, cx: &mut Cx) {
    let ai = matches!(cx.r.draft.protocol, Protocol::Ai { .. });
    let (start, stop) = match cx.r.draft.protocol {
        Protocol::Grpc { .. } => ("Invoke", "Cancel"),
        Protocol::Ai { .. } => ("Send", if cx.page.ai.busy() { "Stop" } else { "End chat" }),
        _ => ("Connect", "Disconnect"),
    };
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 38.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if cx.page.live() {
            if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Stop), stop).clicked() { cx.page.disconnect(); }
        } else if widgets::button(ui, widgets::Kind::Primary, Some(if ai { Icon::Send } else { Icon::Globe }), start).on_hover_text(crate::views::shortcuts::text(ui.ctx(), Action::Send)).clicked() {
            cx.connect();
        }
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| match cx.r.draft.protocol {
            Protocol::WebSocket { .. } => websocket::address(ui, cx),
            Protocol::SocketIo { .. } => socketio::address(ui, cx),
            Protocol::Grpc { .. } => grpc::address(ui, cx),
            Protocol::Mqtt { .. } => mqtt::address(ui, cx),
            Protocol::Kafka { .. } => kafka::address(ui, cx),
            Protocol::Mcp { .. } => mcp::address(ui, cx),
            Protocol::Ai { .. } => ai_request::address(ui, cx),
            Protocol::Http => {}
        });
    });
}

fn clock(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{:02}:{:02}", s / 60, s % 60) }
}

fn status_line(ui: &mut Ui, cx: &mut Cx) {
    let p = pal(ui.ctx());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (text, color, detail) = match &cx.page.status {
            Status::Idle => ("Not connected".to_string(), p.faint, String::new()),
            Status::Connecting { since } => (format!("Connecting… {}", clock(since.elapsed())), p.warn, String::new()),
            Status::Open { since } => (format!("Connected {}", clock(since.elapsed())), p.success, String::new()),
            Status::Closed { after, reason } => (format!("Disconnected after {}", clock(*after)), p.dim, reason.clone()),
        };
        let (dot, _) = ui.allocate_exact_size(vec2(9.0, 16.0), egui::Sense::hover());
        ui.painter().circle_filled(dot.center(), 4.0, color);
        ui.label(RichText::new(text).size(12.0).color(color));
        let stale = cx.page.conn.as_ref().is_some_and(|c| connection_part(&c.snapshot) != connection_part(&cx.r.draft));
        if stale {
            ui.label(RichText::new("Settings changed: reconnect to apply").size(12.0).color(p.warn));
        }
        match &cx.page.error {
            Some(e) => { ui.add(egui::Label::new(RichText::new(e).size(12.0).color(p.error)).truncate()).on_hover_text(e); }
            None if !detail.is_empty() => { ui.add(egui::Label::new(RichText::new(&detail).size(12.0).color(p.faint)).truncate()).on_hover_text(&detail); }
            None => {}
        }
    });
    if matches!(cx.page.status, Status::Connecting { .. } | Status::Open { .. }) { ui.ctx().request_repaint_after(Duration::from_millis(500)); }
}

fn output(ui: &mut Ui, cx: &mut Cx) {
    if matches!(cx.r.draft.protocol, Protocol::Ai { .. }) { return ai_request::output(ui, cx); }
    let empty = match cx.r.draft.protocol {
        Protocol::Grpc { .. } => ("No messages yet", "Pick a method, edit the message and press Invoke."),
        Protocol::Kafka { .. } => ("No records yet", "Connect to consume a topic, then produce a record."),
        Protocol::Mcp { .. } => ("No messages yet", "Connect to list the server's tools, prompts and resources."),
        _ => ("No messages yet", "Press Connect, then send your first message."),
    };
    messages::show(ui, cx.app, &mut cx.page.log, Id::unique(("timeline", cx.tab)), empty);
}

fn draw(ui: &mut Ui, app: &mut AppState, tab: u64, r: &mut RequestTab, page: &mut Page) {
    let p = pal(ui.ctx());
    let vars = app.var_ctx(r.collection.as_deref());
    let mut cx = Cx { app, tab, r, page, vars: &vars };
    // Mod+Enter connects, like Send does for HTTP.
    if let Some(i) = cx.app.actions.iter().position(|a| *a == Action::Send) {
        cx.app.actions.remove(i);
        if !cx.page.live() { cx.connect(); }
    }
    if cx.app.asks.take_connect(cx.tab) && !cx.page.live() { cx.connect(); }
    title_row(ui, &mut cx);
    ui.add_space(2.0);
    connection_bar(ui, &mut cx);
    status_line(ui, &mut cx);
    ui.add_space(4.0);
    let avail = ui.available_size();
    let pane = || Frame::new().fill(p.bg);
    if avail.x > 900.0 {
        egui::Panel::right("stream-side").resizable(true).default_size(avail.x * 0.5).size_range(340.0..=(avail.x - 380.0).max(341.0)).frame(pane().inner_margin(Margin { left: 12, right: 0, top: 2, bottom: 0 }))
            .show(ui, |ui| { ui.take_available_space(); output(ui, &mut cx) });
    } else {
        egui::Panel::bottom("stream-below").resizable(true).default_size(avail.y * 0.4).size_range(120.0..=(avail.y - 170.0).max(121.0)).frame(pane().inner_margin(Margin { left: 0, right: 0, top: 8, bottom: 0 }))
            .show(ui, |ui| { ui.take_available_space(); output(ui, &mut cx) });
    }
    egui::CentralPanel::default().frame(pane()).show(ui, |ui| {
        let items = sections(&cx);
        if !items.iter().any(|i| i.0 == cx.page.sec) { cx.page.sec = items.first().map_or(Sec::Main, |i| i.0); }
        widgets::tabs(ui, &mut cx.page.sec, &items);
        section(ui, &mut cx);
    });
}

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    let Some(tab) = app.tabs.get(app.active).map(|t| t.id) else { return };
    let i = app.active;
    // Same technique as the HTTP editor: move the content out while drawing it.
    let mut kind = std::mem::replace(&mut app.tabs[i].kind, TabKind::Taken);
    if let TabKind::Request(r) = &mut kind {
        let mut page = app.stream.pages.remove(&tab).unwrap_or_default();
        ui.push_id(tab, |ui| draw(ui, app, tab, r, &mut page));
        app.stream.pages.insert(tab, page);
    }
    if let Some(t) = app.tabs.iter_mut().find(|t| t.id == tab) {
        t.kind = kind;
        if t.preview && t.dirty() { t.preview = false; }
    }
}

/// One entry of the "New" menu with its protocol badge.
pub fn new_menu_item(ui: &mut Ui, name: &str, badge: &str) -> bool {
    let p = pal(ui.ctx());
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width().max(180.0), 28.0), egui::Sense::click());
    if r.hovered() { ui.painter().rect_filled(rect, theme::RADIUS_SMALL, p.hover); }
    let tag = egui::Rect::from_min_size(rect.min, vec2(46.0, rect.height()));
    widgets::paint_method(ui.painter(), tag, &p, badge);
    ui.painter().text(rect.left_center() + vec2(56.0, 0.0), egui::Align2::LEFT_CENTER, name, theme::ui_font(13.0), p.text);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    r.clicked()
}
