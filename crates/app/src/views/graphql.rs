//! GraphQL explorer: browse the schema, tick fields to build the operation, edit variables, and
//! run it (subscriptions stream into a timeline here).
use crate::{
    state::{Action, AppState, RequestTab},
    theme::{self, pal},
    views::stream::{self, messages::{self, Log}},
    widgets::{self, Icon, code::Code, highlight::{Lang, VarCtx}},
};
use packet_core::*;
use packet_proto::graphql::{self, Schema};
use eframe::egui::{self, Frame, Id, Margin, Ui, vec2};
use std::{collections::{BTreeSet, HashMap, HashSet}, sync::Arc};
use tokio::sync::mpsc::UnboundedSender;

const MAX_DEPTH: usize = 6;
const OPERATIONS: [&str; 3] = ["query", "mutation", "subscription"];

struct Subscription { tx: UnboundedSender<SessionCmd>, generation: u64, live: bool }
impl Drop for Subscription {
    fn drop(&mut self) { let _ = self.tx.send(SessionCmd::Close); }
}

#[derive(Default)]
pub struct Explorer {
    pub operation: String,
    pub root: String,
    /// Dotted paths below the root field.
    pub picked: BTreeSet<String>,
    open: HashSet<String>,
    search: String,
    pub query: String,
    pub variables: String,
    subscription: Option<Subscription>,
    log: Log,
}

#[derive(Default)]
pub struct State { shown: Option<u64>, pub tabs: HashMap<u64, Explorer>, generation: u64 }

impl State {
    pub fn closed(&mut self, tab: u64) {
        self.tabs.remove(&tab);
        if self.shown == Some(tab) { self.shown = None; }
    }
}

fn base(t: &str) -> &str { t.trim_matches(['[', ']', '!']) }
fn expandable<'a>(s: &'a Schema, type_name: &str) -> Option<&'a graphql::Type> {
    s.find(base(type_name)).filter(|t| t.kind != "SCALAR" && t.kind != "ENUM" && !t.fields.is_empty())
}

fn placeholder(s: &Schema, type_name: &str) -> serde_json::Value {
    let t = type_name.trim_end_matches('!');
    if t.starts_with('[') { return serde_json::json!([]); }
    match t {
        "Int" => 0.into(),
        "Float" => 0.0.into(),
        "Boolean" => false.into(),
        _ => match s.find(t) {
            Some(x) if x.kind == "ENUM" => x.enum_values.first().cloned().unwrap_or_default().into(),
            Some(x) if x.kind == "INPUT_OBJECT" => x.fields.iter().filter(|f| f.type_name.ends_with('!')).map(|f| (f.name.clone(), placeholder(s, &f.type_name))).collect::<serde_json::Map<_, _>>().into(),
            _ => "".into(),
        },
    }
}

/// Keeps the values already typed and adds placeholders for the operation's variables.
fn variables_for(s: &Schema, query: &str, old: &str) -> String {
    let header = query.lines().next().unwrap_or("");
    let Some(declarations) = header.split_once('(').and_then(|x| x.1.rsplit_once(')')).map(|x| x.0) else { return String::new() };
    let old: serde_json::Value = serde_json::from_str(old).unwrap_or_default();
    let map: serde_json::Map<String, serde_json::Value> = declarations.split(", ").filter_map(|d| d.strip_prefix('$')?.split_once(": "))
        .map(|(name, ty)| (name.to_string(), old.get(name).cloned().unwrap_or_else(|| placeholder(s, ty)))).collect();
    serde_json::to_string_pretty(&map).unwrap_or_default()
}

impl Explorer {
    pub fn rebuild(&mut self, s: &Schema) {
        let paths: Vec<String> = self.picked.iter().cloned().collect();
        self.query = if self.root.is_empty() { String::new() } else { graphql::build_query(s, &self.operation, &self.root, &paths) };
        self.variables = variables_for(s, &self.query, &self.variables);
    }

    /// Ticks or unticks the root field (`path` empty) or a field below it.
    pub fn toggle(&mut self, operation: &str, root: &str, path: &str, on: bool) {
        if self.operation != operation || self.root != root {
            self.operation = operation.into();
            self.root = root.into();
            self.picked.clear();
            self.variables.clear();
        }
        if path.is_empty() {
            if !on { self.root.clear(); self.picked.clear(); }
        } else if on {
            self.picked.insert(path.into());
        } else {
            let below = format!("{path}.");
            self.picked.retain(|p| p != path && !p.starts_with(&below));
        }
    }

    #[cfg(test)]
    pub fn log_text(&self) -> String { self.log.entries.iter().map(|e| e.text.as_str()).collect() }
    #[cfg(test)]
    pub fn stopped(&self) -> bool { self.subscription.is_none() }

    fn checked(&self, operation: &str, root: &str, path: &str) -> bool {
        self.operation == operation && self.root == root && (path.is_empty() || self.picked.contains(path) || self.picked.iter().any(|p| p.starts_with(&format!("{path}."))))
    }
}

struct Tree<'a> { schema: &'a Schema, explorer: &'a mut Explorer, change: Option<(String, String, String, bool)> }

impl Tree<'_> {
    fn field(&mut self, ui: &mut Ui, operation: &str, root: &str, path: &str, field: &graphql::Field, depth: usize) {
        let p = pal(ui.ctx());
        let key = format!("{operation}/{root}/{path}");
        let children = expandable(self.schema, &field.type_name).filter(|_| depth < MAX_DEPTH);
        let open = self.explorer.open.contains(&key);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.add_space(depth as f32 * 16.0);
            if children.is_some() {
                let icon = if open { Icon::ChevronDown } else { Icon::ChevronRight };
                if widgets::icon_button_sized(ui, icon, "", 20.0, false).clicked() && !self.explorer.open.remove(&key) { self.explorer.open.insert(key.clone()); }
            } else {
                ui.add_space(20.0);
            }
            let mut on = self.explorer.checked(operation, root, path);
            if ui.checkbox(&mut on, "").changed() {
                self.change = Some((operation.into(), root.into(), path.into(), on));
                if on && children.is_some() { self.explorer.open.insert(key.clone()); }
            }
            let args = if field.args.is_empty() { String::new() } else { format!("({})", field.args.iter().map(|a| format!("{}: {}", a.0, a.1)).collect::<Vec<_>>().join(", ")) };
            let mut job = egui::text::LayoutJob::default();
            job.append(&field.name, 0.0, egui::TextFormat::simple(theme::mono(12.0), p.text));
            job.append(&args, 0.0, egui::TextFormat::simple(theme::mono(11.0), p.faint));
            job.append(&format!(": {}", field.type_name), 0.0, egui::TextFormat::simple(theme::mono(11.5), p.info));
            let r = ui.add(egui::Label::new(job).truncate());
            if !field.description.is_empty() { r.on_hover_text(&field.description); }
        });
        if open && let Some(t) = children {
            for f in &t.fields {
                let below = if path.is_empty() { f.name.clone() } else { format!("{path}.{}", f.name) };
                self.field(ui, operation, root, &below, f, depth + 1);
            }
        }
    }
}

fn tree(ui: &mut Ui, s: &Schema, explorer: &mut Explorer) {
    widgets::search_field(ui, &mut explorer.search, "Filter root fields", Id::unique("gql-search"));
    ui.add_space(4.0);
    let needle = explorer.search.to_lowercase();
    let mut tree = Tree { schema: s, explorer, change: None };
    egui::ScrollArea::vertical().id_salt("gql-tree").auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        for operation in OPERATIONS {
            let Some(t) = s.find(s.root(operation)) else { continue };
            widgets::caption(ui, operation);
            for f in t.fields.iter().filter(|f| f.name.to_lowercase().contains(&needle)) {
                tree.field(ui, operation, &f.name, "", f, 0);
            }
            ui.add_space(8.0);
        }
    });
    if let Some((operation, root, path, on)) = tree.change.take() {
        explorer.toggle(&operation, &root, &path, on);
        explorer.rebuild(s);
    }
}

fn import_sdl(app: &mut AppState, tab: u64) {
    app.bg.pick_file(move |app, path| match std::fs::read_to_string(&path).map_err(anyhow::Error::from).and_then(|s| graphql::parse_sdl(&s)) {
        Ok(s) => if let Some(r) = app.request_tab_mut(tab) { r.schema = Some(Arc::new(s)); app.toasts.success("Schema imported"); },
        Err(e) => app.toasts.error(format!("Could not read the schema: {e:#}")),
    });
}

pub fn subscribe(app: &mut AppState, tab: u64, collection: Option<&str>, draft: &Request, explorer: &mut Explorer) {
    let mut draft = draft.clone();
    draft.protocol = Protocol::Http;
    let session = match stream::open_session(app, collection, &draft) {
        Ok(s) => s,
        Err(e) => return explorer.log.event(&SessionEvent::Error(format!("{e:#}"))),
    };
    app.stream.graphql.generation += 1;
    let generation = app.stream.graphql.generation;
    explorer.subscription = Some(Subscription { tx: session.tx, generation, live: true });
    let (bg, mut rx) = (app.bg.clone(), session.rx);
    app.bg.handle.spawn(async move {
        while let Some(event) = rx.recv().await {
            bg.apply(move |app| {
                let Some(e) = app.stream.graphql.tabs.get_mut(&tab) else { return };
                let Some(sub) = e.subscription.as_mut().filter(|s| s.generation == generation) else { return };
                if matches!(event, SessionEvent::Closed { .. }) { sub.live = false; }
                e.log.event(&event);
            });
        }
    });
}

/// Writes the built operation into the request body.
pub fn apply(draft: &mut Request, explorer: &Explorer) {
    draft.body = Body::GraphQl { query: explorer.query.clone(), variables: explorer.variables.clone(), operation: String::new() };
    if draft.method == "GET" { draft.method = "POST".into(); }
}

pub fn open(app: &mut AppState, tab: u64, r: &RequestTab) {
    app.stream.graphql.shown = Some(tab);
    let e = app.stream.graphql.tabs.entry(tab).or_default();
    if e.query.is_empty() && let Body::GraphQl { query, variables, .. } = &r.draft.body {
        e.query = query.clone();
        e.variables = variables.clone();
    }
}

/// Draws the explorer when it is open for this tab. Called by the GraphQL body editor.
pub fn window(ui: &mut Ui, app: &mut AppState, tab: u64, r: &mut RequestTab, vars: &VarCtx) {
    if app.stream.graphql.shown != Some(tab) { return; }
    let mut e = app.stream.graphql.tabs.remove(&tab).unwrap_or_default();
    let screen = ui.ctx().content_rect();
    let size = vec2((screen.width() - 80.0).min(1200.0), (screen.height() - 90.0).min(760.0));
    let mut close = false;
    let frame = Frame::popup(&ui.ctx().global_style()).inner_margin(Margin::same(18));
    let modal = egui::Modal::new(Id::unique("graphql-explorer")).frame(frame).show(ui.ctx(), |ui| {
        ui.set_width(size.x);
        ui.set_height(size.y);
        ui.horizontal(|ui| {
            ui.label(theme::semibold("GraphQL explorer").size(17.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::icon_button(ui, Icon::Close, "Close").clicked() { close = true; }
                if widgets::button(ui, widgets::Kind::Ghost, Some(Icon::Import), "Import SDL").clicked() { import_sdl(app, tab); }
                let label = if r.schema.is_some() { "Refresh schema" } else { "Fetch schema" };
                if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Refresh), label).clicked() { crate::views::body::introspect(app, tab, r); }
            });
        });
        ui.add_space(8.0);
        let Some(schema) = r.schema.clone() else {
            return widgets::empty_state(ui, Icon::Code, "No schema yet", "Fetch it from the server by introspection, or import a .graphql file. Then tick fields to build an operation.");
        };
        egui::Panel::left("gql-tree-pane").resizable(true).default_size(size.x * 0.45).size_range(260.0..=(size.x - 320.0).max(261.0))
            .frame(Frame::new().inner_margin(Margin { left: 0, right: 12, top: 0, bottom: 0 }))
            .show(ui, |ui| { ui.take_available_space(); tree(ui, &schema, &mut e) });
        egui::CentralPanel::default().frame(Frame::new().inner_margin(Margin { left: 12, right: 0, top: 0, bottom: 0 }))
            .show(ui, |ui| result(ui, app, tab, r, &mut e, vars, &mut close));
    });
    if close || modal.should_close() {
        e.subscription = None;
        app.stream.graphql.shown = None;
    }
    app.stream.graphql.tabs.insert(tab, e);
}

fn result(ui: &mut Ui, app: &mut AppState, tab: u64, r: &mut RequestTab, e: &mut Explorer, vars: &VarCtx, close: &mut bool) {
    let subscription = e.query.trim_start().starts_with("subscription");
    let live = e.subscription.as_ref().is_some_and(|s| s.live);
    let timeline = subscription && (e.subscription.is_some() || !e.log.entries.is_empty());
    let height = ui.available_height() - 90.0;
    widgets::caption(ui, "Operation");
    if e.query.is_empty() {
        widgets::hint(ui, "Tick a field on the left to build an operation, or write one here.");
    }
    Code::new(Id::unique(("gql-built", tab)), Lang::GraphQl).vars(vars).height(height * if timeline { 0.35 } else { 0.62 }).hint("query {\n  …\n}").show(ui, &mut e.query);
    ui.horizontal(|ui| {
        ui.add_enabled_ui(!e.query.trim().is_empty(), |ui| {
            if subscription {
                if live {
                    if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Stop), "Stop").clicked() && let Some(s) = &e.subscription { let _ = s.tx.send(SessionCmd::Close); }
                } else if widgets::button(ui, widgets::Kind::Primary, Some(Icon::Globe), "Subscribe").clicked() {
                    apply(&mut r.draft, e);
                    let collection = r.collection.clone();
                    subscribe(app, tab, collection.as_deref(), &r.draft, e);
                }
            } else if widgets::button(ui, widgets::Kind::Primary, Some(Icon::Send), "Use and send").clicked() {
                apply(&mut r.draft, e);
                app.actions.push(Action::Send);
                *close = true;
            }
            if widgets::secondary(ui, "Use in request").clicked() {
                apply(&mut r.draft, e);
                *close = true;
            }
        });
    });
    ui.add_space(4.0);
    if timeline {
        messages::show(ui, app, &mut e.log, Id::unique(("gql-log", tab)), ("Waiting for data", "Events of the subscription appear here."));
    } else {
        widgets::caption(ui, "Variables (JSON)");
        Code::new(Id::unique(("gql-vars", tab)), Lang::Json).vars(vars).hint("{ }").show(ui, &mut e.variables);
    }
}

const DEMO_SDL: &str = r#"
type Query { orders(status: Status, first: Int!): [Order!]! order(id: ID!): Order viewer: User }
type Mutation { cancelOrder(id: ID!, reason: String): Order }
type Subscription { orderChanged(customer: ID!): Order }
"Lifecycle of an order" enum Status { OPEN SHIPPED CANCELLED }
type Order { id: ID! status: Status! total: Int currency: String customer: User items: [Item!] }
type Item { sku: String! quantity: Int! }
type User { id: ID! name: String email: String }
"#;

pub fn demo(app: &mut AppState) {
    let body = Body::GraphQl { query: String::new(), variables: String::new(), operation: String::new() };
    let tab = app.new_request(Request { name: "Search orders".into(), method: "POST".into(), url: "{{base_url}}/graphql".into(), body, ..Default::default() });
    let Ok(schema) = graphql::parse_sdl(DEMO_SDL) else { return };
    let mut e = Explorer::default();
    for path in ["id", "status", "total", "customer.name"] { e.toggle("query", "orders", path, true); }
    e.open.extend(["query/orders/".to_string(), "query/orders/customer".to_string()]);
    e.rebuild(&schema);
    if let Some(r) = app.request_tab_mut(tab) {
        r.schema = Some(Arc::new(schema));
        r.section = crate::state::ReqSection::Body;
    }
    app.stream.graphql.tabs.insert(tab, e);
    app.stream.graphql.shown = Some(tab);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ticking_fields_builds_query_and_variables() {
        let s = graphql::parse_sdl(DEMO_SDL).unwrap();
        let mut e = Explorer::default();
        e.toggle("query", "orders", "id", true);
        e.toggle("query", "orders", "customer.name", true);
        e.rebuild(&s);
        assert_eq!(e.query, "query Orders($first: Int!) {\n  orders(first: $first) {\n    customer {\n      name\n    }\n    id\n  }\n}\n");
        assert_eq!(e.variables, "{\n  \"first\": 0\n}");
        e.variables = "{\"first\": 5}".into();
        e.toggle("query", "orders", "customer", false);
        e.rebuild(&s);
        assert!(!e.query.contains("customer") && e.variables.contains('5'));
        // Picking under another root starts over.
        e.toggle("mutation", "cancelOrder", "", true);
        e.rebuild(&s);
        assert!(e.picked.is_empty() && e.query.starts_with("mutation CancelOrder($id: ID!)"), "{}", e.query);
        e.toggle("mutation", "cancelOrder", "", false);
        e.rebuild(&s);
        assert!(e.query.is_empty() && e.variables.is_empty());
    }
}
