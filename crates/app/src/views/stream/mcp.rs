//! MCP client: server tools, prompts and resources with generated forms, and server requests.
use super::*;
use serde_json::{Map, Value, json};

pub struct Pending { pub id: String, pub method: String, pub params: Value, pub answer: String, pub form: HashMap<String, String> }

#[derive(Default)]
pub struct View {
    pub tools: Vec<Value>,
    pub prompts: Vec<Value>,
    pub resources: Vec<Value>,
    pub templates: Vec<Value>,
    pub pending: Vec<Pending>,
    pub selected_tool: usize,
    pub selected_prompt: usize,
    /// Form input keyed by "tool/field".
    pub form: HashMap<String, String>,
    pub uri: String,
}

fn str_of<'a>(v: &'a Value, k: &str) -> &'a str { v.get(k).and_then(Value::as_str).unwrap_or_default() }
fn list(text: &str, key: &str) -> Option<Vec<Value>> { serde_json::from_str::<Value>(text).ok()?.get(key)?.as_array().cloned() }

impl View {
    pub fn reset(&mut self) {
        self.tools.clear();
        self.prompts.clear();
        self.resources.clear();
        self.templates.clear();
        self.pending.clear();
    }

    /// True when the server is now waiting for an answer from the user.
    pub fn on_event(&mut self, event: &SessionEvent) -> bool {
        match event {
            SessionEvent::Received(m) => {
                if m.meta.iter().any(|x| x.key == "error") { return false; }
                match m.label.as_str() {
                    "tools/list" => if let Some(l) = list(&m.text, "tools") { self.tools = l },
                    "prompts/list" => if let Some(l) = list(&m.text, "prompts") { self.prompts = l },
                    "resources/list" => if let Some(l) = list(&m.text, "resources") { self.resources = l },
                    "resources/templates/list" => if let Some(l) = list(&m.text, "resourceTemplates") { self.templates = l },
                    "sampling/createMessage" | "elicitation/create" => {
                        let Some(id) = m.meta.iter().find(|x| x.key == "id") else { return false };
                        let params: Value = serde_json::from_str(&m.text).unwrap_or(Value::Null);
                        let answer = if m.label == "sampling/createMessage" {
                            serde_json::to_string_pretty(&json!({ "role": "assistant", "content": { "type": "text", "text": "" }, "model": "manual", "stopReason": "endTurn" })).unwrap_or_default()
                        } else {
                            String::new()
                        };
                        self.pending.push(Pending { id: id.value.clone(), method: m.label.clone(), params, answer, form: Default::default() });
                        return true;
                    }
                    _ => {}
                }
            }
            SessionEvent::Sent(m) => if let Some((_, id)) = m.label.split_once(':').filter(|x| matches!(x.0, "respond" | "reject")) { self.pending.retain(|p| p.id != id); },
            SessionEvent::Closed { .. } => self.pending.clear(),
            _ => {}
        }
        false
    }
}

fn kind_of(schema: &Value) -> &str {
    match schema.get("type") {
        Some(Value::String(s)) => s,
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).find(|t| *t != "null").unwrap_or(""),
        _ => "",
    }
}

fn properties(schema: &Value) -> Vec<(String, Value, bool)> {
    let required: Vec<&str> = schema.get("required").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    schema.get("properties").and_then(Value::as_object).map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone(), required.contains(&k.as_str()))).collect()).unwrap_or_default()
}

/// Turns the form's strings into typed arguments. Empty optional fields are left out.
pub fn arguments(schema: &Value, value: impl Fn(&str) -> String) -> anyhow::Result<Value> {
    let mut out = Map::new();
    for (name, field, required) in properties(schema) {
        let mut text = value(&name);
        let kind = kind_of(&field);
        if text.is_empty() && kind == "boolean" && required { text = "false".into(); }
        if text.is_empty() {
            anyhow::ensure!(!required, "{name} is required");
            continue;
        }
        let bad = |what: &str| anyhow::anyhow!("{name} must be {what}");
        let v = match kind {
            "string" => Value::String(text),
            "integer" => json!(text.trim().parse::<i64>().map_err(|_| bad("a whole number"))?),
            "number" => json!(text.trim().parse::<f64>().map_err(|_| bad("a number"))?),
            "boolean" => json!(text == "true"),
            "object" | "array" => serde_json::from_str(&text).map_err(|_| bad("valid JSON"))?,
            _ => serde_json::from_str(&text).unwrap_or(Value::String(text)),
        };
        out.insert(name, v);
    }
    Ok(Value::Object(out))
}

/// One row per property of a JSON schema, bound to `values[prefix + name]`.
pub fn schema_form(ui: &mut Ui, schema: &Value, values: &mut HashMap<String, String>, prefix: &str) {
    let p = pal(ui.ctx());
    let fields = properties(schema);
    if fields.is_empty() { widgets::hint(ui, "No arguments."); }
    for (name, field, required) in fields {
        let value = values.entry(format!("{prefix}{name}")).or_insert_with(|| match field.get("default") {
            Some(Value::String(s)) => s.clone(),
            Some(v) if !v.is_null() => v.to_string(),
            _ => String::new(),
        });
        let kind = kind_of(&field);
        ui.horizontal(|ui| {
            ui.label(theme::semibold(&name).size(12.5));
            if required { ui.label(RichText::new("required").size(10.5).color(p.warn)); }
            ui.label(RichText::new(kind).size(10.5).color(p.faint));
        });
        let id = Id::unique(("schema", prefix, &name));
        if let Some(options) = field.get("enum").and_then(Value::as_array) {
            crate::widgets::combo(id).width(220.0).selected_text(value.clone()).show_ui(ui, |ui| {
                for o in options {
                    let o = o.as_str().map_or_else(|| o.to_string(), str::to_string);
                    ui.selectable_value(value, o.clone(), o);
                }
            });
        } else if kind == "boolean" {
            let mut on = value == "true";
            if ui.checkbox(&mut on, "true").changed() { *value = on.to_string(); }
        } else if matches!(kind, "object" | "array") {
            ui.add(egui::TextEdit::multiline(value).id(id).code_editor().desired_rows(3).desired_width((ui.available_width() - 8.0).min(460.0)).hint_text(if kind == "array" { "[ ]" } else { "{ }" }));
        } else {
            ui.add(egui::TextEdit::singleline(value).id(id).margin(Margin::symmetric(9, 6)).desired_width((ui.available_width() - 26.0).min(460.0)));
        }
        let description = str_of(&field, "description");
        if !description.is_empty() { widgets::hint(ui, description); }
        ui.add_space(4.0);
    }
}

pub fn sections(cx: &Cx, auth: (Sec, &'static str, String), headers: (Sec, &'static str, String), settings: (Sec, &'static str, String)) -> Vec<(Sec, &'static str, String)> {
    let v = &cx.page.mcp;
    let mut out = vec![(Sec::Tools, "Tools", count(v.tools.len())), (Sec::Prompts, "Prompts", count(v.prompts.len())), (Sec::Resources, "Resources", count(v.resources.len()))];
    if !v.pending.is_empty() { out.push((Sec::Requests, "Server requests", count(v.pending.len()))); }
    out.push((Sec::Raw, "Raw", String::new()));
    let stdio = matches!(cx.r.draft.protocol, Protocol::Mcp { transport: McpTransport::Stdio, .. });
    if !stdio { out.extend([auth, headers]); }
    out.push(settings);
    out
}

pub fn address(ui: &mut Ui, cx: &mut Cx) {
    address_frame(ui, |ui| {
        let Protocol::Mcp { transport, .. } = &mut cx.r.draft.protocol else { return };
        widgets::segmented(ui, transport, &[(McpTransport::Http, "HTTP"), (McpTransport::Sse, "SSE"), (McpTransport::Stdio, "stdio")]);
        let stdio = *transport == McpTransport::Stdio;
        separator(ui);
        if stdio {
            let Protocol::Mcp { command, .. } = &mut cx.r.draft.protocol else { return };
            let width = (ui.available_width() - 4.0).max(100.0);
            Field::new(Id::unique("url")).vars(cx.vars).hint("KEY=value npx some-mcp-server --flag").bare().size(13.0).width(width).show(ui, command);
        } else {
            url_field(ui, cx, "https://host/mcp");
        }
    });
}

fn call(cx: &mut Cx, method: &str, params: Value) {
    let text = if params.is_null() { String::new() } else { params.to_string() };
    cx.send(method, text, None);
}

/// Name list on the left, details of the selected entry on the right.
fn picker(ui: &mut Ui, id: &str, names: &[&str], selected: &mut usize, detail: impl FnOnce(&mut Ui, usize)) {
    let p = pal(ui.ctx());
    *selected = (*selected).min(names.len().saturating_sub(1));
    egui::Panel::left(Id::unique(id)).resizable(true).default_size(180.0).size_range(120.0..=320.0).frame(Frame::new().inner_margin(Margin { left: 0, right: 8, top: 0, bottom: 0 })).show(ui, |ui| {
        egui::ScrollArea::vertical().id_salt((id, "names")).auto_shrink(false).show(ui, |ui| {
            for (i, name) in names.iter().enumerate() {
                let (rect, r) = widgets::row(ui, 28.0, i == *selected);
                widgets::paint_text(ui.painter(), rect.left_center() + vec2(8.0, 0.0), rect.width() - 12.0, name, theme::ui_font(12.5), p.text);
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, *name));
                if r.clicked() { *selected = i; }
            }
        });
    });
    egui::CentralPanel::default().frame(Frame::new().inner_margin(Margin { left: 8, right: 0, top: 0, bottom: 0 })).show(ui, |ui| {
        egui::ScrollArea::vertical().id_salt((id, "detail", *selected)).auto_shrink(false).show(ui, |ui| detail(ui, *selected));
    });
}

pub fn section(ui: &mut Ui, cx: &mut Cx, sec: Sec) {
    let p = pal(ui.ctx());
    let open = cx.page.open();
    match sec {
        Sec::Tools => {
            if cx.page.mcp.tools.is_empty() { return widgets::empty_state(ui, Icon::Code, "No tools", "Connect to an MCP server to see the tools it offers."); }
            let tools = cx.page.mcp.tools.clone();
            let names: Vec<&str> = tools.iter().map(|t| str_of(t, "name")).collect();
            let mut selected = cx.page.mcp.selected_tool;
            let mut run = None;
            picker(ui, "mcp-tools", &names, &mut selected, |ui, i| {
                let (tool, name) = (&tools[i], names[i]);
                ui.label(theme::semibold(name).size(14.0));
                widgets::hint(ui, str_of(tool, "description"));
                ui.add_space(6.0);
                let schema = &tool["inputSchema"];
                let prefix = format!("tool/{name}/");
                schema_form(ui, schema, &mut cx.page.mcp.form, &prefix);
                let args = arguments(schema, |f| cx.page.mcp.form.get(&format!("{prefix}{f}")).map(|v| cx.resolve(v)).unwrap_or_default());
                if let Err(e) = &args { ui.label(RichText::new(e.to_string()).size(12.0).color(p.faint)); }
                ui.add_enabled_ui(open && args.is_ok(), |ui| {
                    if widgets::button(ui, widgets::Kind::Primary, Some(Icon::Send), "Call tool").clicked() && let Ok(a) = args { run = Some(json!({ "name": name, "arguments": a })); }
                });
            });
            cx.page.mcp.selected_tool = selected;
            if let Some(params) = run { call(cx, "tools/call", params); }
        }
        Sec::Prompts => {
            if cx.page.mcp.prompts.is_empty() { return widgets::empty_state(ui, Icon::Code, "No prompts", "Prompts offered by the server appear here after connecting."); }
            let prompts = cx.page.mcp.prompts.clone();
            let names: Vec<&str> = prompts.iter().map(|t| str_of(t, "name")).collect();
            let mut selected = cx.page.mcp.selected_prompt;
            let mut run = None;
            picker(ui, "mcp-prompts", &names, &mut selected, |ui, i| {
                let (prompt, name) = (&prompts[i], names[i]);
                ui.label(theme::semibold(name).size(14.0));
                widgets::hint(ui, str_of(prompt, "description"));
                // Prompt arguments are a flat list of strings; express them as a schema.
                let list = prompt["arguments"].as_array().cloned().unwrap_or_default();
                let schema = json!({
                    "properties": list.iter().map(|a| (str_of(a, "name").to_string(), json!({ "type": "string", "description": str_of(a, "description") }))).collect::<Map<_, _>>(),
                    "required": list.iter().filter(|a| a["required"] == true).map(|a| a["name"].clone()).collect::<Vec<_>>(),
                });
                let prefix = format!("prompt/{name}/");
                schema_form(ui, &schema, &mut cx.page.mcp.form, &prefix);
                let args = arguments(&schema, |f| cx.page.mcp.form.get(&format!("{prefix}{f}")).map(|v| cx.resolve(v)).unwrap_or_default());
                ui.add_enabled_ui(open && args.is_ok(), |ui| {
                    if widgets::button(ui, widgets::Kind::Primary, Some(Icon::Send), "Get prompt").clicked() && let Ok(a) = args { run = Some(json!({ "name": name, "arguments": a })); }
                });
            });
            cx.page.mcp.selected_prompt = selected;
            if let Some(params) = run { call(cx, "prompts/get", params); }
        }
        Sec::Resources => scrolled(ui, |ui| {
            let mut action = None;
            ui.horizontal(|ui| {
                widgets::input(ui, &mut cx.page.mcp.uri, "Resource URI", (ui.available_width() - 180.0).max(140.0));
                ui.add_enabled_ui(open && !cx.page.mcp.uri.is_empty(), |ui| {
                    if widgets::secondary(ui, "Read").clicked() { action = Some(("read", cx.page.mcp.uri.clone())); }
                    if widgets::ghost(ui, "Subscribe").clicked() { action = Some(("subscribe", cx.page.mcp.uri.clone())); }
                });
            });
            if cx.page.mcp.resources.is_empty() { widgets::hint(ui, "Resources offered by the server appear here after connecting."); }
            for r in &cx.page.mcp.resources {
                let uri = str_of(r, "uri").to_string();
                widgets::card(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(theme::semibold(str_of(r, "name")));
                    ui.add(egui::Label::new(RichText::new(&uri).monospace().size(11.5).color(p.dim)).truncate());
                    ui.add_enabled_ui(open, |ui| ui.horizontal(|ui| {
                        if widgets::secondary(ui, "Read").clicked() { action = Some(("read", uri.clone())); }
                        if widgets::ghost(ui, "Subscribe").clicked() { action = Some(("subscribe", uri.clone())); }
                        if widgets::ghost(ui, "Unsubscribe").clicked() { action = Some(("unsubscribe", uri.clone())); }
                    }));
                });
            }
            ui.add_enabled_ui(open, |ui| { if widgets::ghost(ui, "List templates").clicked() { action = Some(("templates", String::new())); } });
            for t in &cx.page.mcp.templates {
                let template = str_of(t, "uriTemplate");
                if ui.link(format!("{}  {template}", str_of(t, "name"))).on_hover_text("Edit in the URI field").clicked() { cx.page.mcp.uri = template.into(); }
            }
            match action {
                Some(("read", uri)) => call(cx, "resources/read", json!({ "uri": uri })),
                Some(("subscribe", topic)) => { cx.page.command(SessionCmd::Subscribe { topic, qos: 0 }); }
                Some(("unsubscribe", topic)) => { cx.page.command(SessionCmd::Unsubscribe { topic }); }
                Some(_) => call(cx, "resources/templates/list", Value::Null),
                None => {}
            }
        }),
        Sec::Requests => scrolled(ui, |ui| {
            let mut reply: Option<(String, Option<Value>)> = None;
            let mut error = None;
            for r in &mut cx.page.mcp.pending {
                widgets::card(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    let elicit = r.method == "elicitation/create";
                    ui.label(theme::semibold(if elicit { "The server asks for input" } else { "The server asks for a model reply (sampling)" }));
                    let message = str_of(&r.params, "message");
                    if !message.is_empty() { ui.add(egui::Label::new(message).wrap()); }
                    let url = str_of(&r.params, "url");
                    if !url.is_empty() {
                        ui.add(egui::Label::new(RichText::new(url).monospace()).wrap().selectable(true));
                        if (url.starts_with("https://") || url.starts_with("http://")) && widgets::secondary(ui, "Open in browser").clicked() { let _ = webbrowser::open(url); }
                    }
                    let prefix = format!("elicit/{}/", r.id);
                    if elicit && url.is_empty() {
                        schema_form(ui, &r.params["requestedSchema"], &mut r.form, &prefix);
                    } else if !elicit {
                        messages::code_block(ui, &serde_json::to_string_pretty(&r.params).unwrap_or_default(), Lang::Json);
                        widgets::caption(ui, "Your reply");
                        Code::new(Id::unique(("sampling", &r.id)), Lang::Json).height(160.0).show(ui, &mut r.answer);
                    }
                    ui.horizontal(|ui| {
                        if widgets::primary(ui, "Reply").clicked() {
                            let result = if !elicit {
                                serde_json::from_str::<Value>(&r.answer).map_err(anyhow::Error::from)
                            } else if !url.is_empty() {
                                Ok(json!({ "action": "accept" }))
                            } else {
                                arguments(&r.params["requestedSchema"], |f| r.form.get(&format!("{prefix}{f}")).cloned().unwrap_or_default()).map(|c| json!({ "action": "accept", "content": c }))
                            };
                            match result { Ok(v) => reply = Some((r.id.clone(), Some(v))), Err(e) => error = Some(e.to_string()) }
                        }
                        if elicit && widgets::secondary(ui, "Decline").clicked() { reply = Some((r.id.clone(), Some(json!({ "action": "decline" })))); }
                        if widgets::ghost(ui, "Reject with error").clicked() { reply = Some((r.id.clone(), None)); }
                    });
                });
            }
            if let Some(e) = error { cx.app.toasts.error(e); }
            match reply {
                Some((id, Some(v))) => cx.send(format!("respond:{id}"), v.to_string(), None),
                Some((id, None)) => cx.send(format!("reject:{id}"), String::new(), None),
                None => {}
            }
        }),
        _ => {
            let Protocol::Mcp { method, arguments, .. } = &cx.r.draft.protocol else { return };
            let (mut method, mut arguments) = (method.clone(), arguments.clone());
            let mut send = false;
            ui.horizontal(|ui| {
                widgets::input(ui, &mut method, "Method, e.g. tools/list (empty: raw JSON-RPC)", (ui.available_width() - 110.0).max(160.0));
                ui.add_enabled_ui(open, |ui| send = widgets::button(ui, widgets::Kind::Primary, Some(Icon::Send), "Send").clicked());
            });
            widgets::hint(ui, "A method entered here is also sent right after connecting.");
            Code::new(Id::unique(("mcp-raw", cx.tab)), Lang::Json).vars(cx.vars).hint("Parameters as a JSON object").show(ui, &mut arguments);
            if send {
                let text = cx.resolve(&arguments);
                cx.send(method.clone(), text, None);
            }
            if let Protocol::Mcp { method: m, arguments: a, .. } = &mut cx.r.draft.protocol { *m = method; *a = arguments; }
        }
    }
}
