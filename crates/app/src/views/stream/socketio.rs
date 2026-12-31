//! Socket.IO: event name, ordered arguments, acknowledgement and listened events.
use super::*;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Arg { pub kind: String, pub value: String }

const KINDS: &[(&str, &str)] = &[("text", "Text"), ("json", "JSON"), ("hex", "Binary (hex)"), ("base64", "Binary (Base64)")];

fn args(r: &Request, message: &str) -> Vec<Arg> {
    r.options.get("sio.args").and_then(|s| serde_json::from_str(s).ok()).unwrap_or_else(|| {
        let kind = if messages::pretty_json(message).is_some() { "json" } else { "text" };
        vec![Arg { kind: kind.into(), value: message.into() }]
    })
}

/// The composer text proto expects (a JSON array of arguments) and the one binary argument.
pub fn encode(args: &[Arg]) -> anyhow::Result<(String, Option<Vec<u8>>)> {
    let mut list = vec![];
    let mut binary = None;
    for (i, a) in args.iter().enumerate() {
        anyhow::ensure!(binary.is_none(), "only one binary argument is supported and it must be the last one");
        match a.kind.as_str() {
            "json" => list.push(serde_json::from_str(&a.value).map_err(|e| anyhow::anyhow!("argument {}: invalid JSON: {e}", i + 1))?),
            "hex" => binary = Format::Hex.decode(&a.value)?,
            "base64" => binary = Format::Base64.decode(&a.value)?,
            _ => list.push(serde_json::Value::String(a.value.clone())),
        }
    }
    let text = if list.is_empty() { String::new() } else { serde_json::Value::Array(list).to_string() };
    Ok((text, binary))
}

pub fn address(ui: &mut Ui, cx: &mut Cx) {
    address_frame(ui, |ui| {
        if let Protocol::SocketIo { version, .. } = &mut cx.r.draft.protocol {
            crate::widgets::combo("sio-version").width(64.0).selected_text(format!("v{version}")).show_ui(ui, |ui| {
                for v in [2u8, 3, 4] { ui.selectable_value(version, v, format!("v{v}")); }
            });
        }
        separator(ui);
        url_field(ui, cx, "http://host:port/namespace");
    });
}

pub fn section(ui: &mut Ui, cx: &mut Cx, sec: Sec) {
    let p = pal(ui.ctx());
    let Protocol::SocketIo { mut path, mut event, mut message, mut listen, mut ack, version } = cx.r.draft.protocol.clone() else { return };
    match sec {
        Sec::Options => scrolled(ui, |ui| {
            widgets::form_row(ui, "Handshake path", |ui| widgets::input(ui, &mut path, "/socket.io", 260.0));
            ui.add_space(6.0);
            transport_options(ui, &mut cx.r.draft);
        }),
        Sec::Listen => scrolled(ui, |ui| {
            widgets::hint(ui, "Only these events are shown. With an empty list every event is shown.");
            let before = listen.clone();
            let mut remove = None;
            for (i, name) in listen.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    widgets::input(ui, name, "Event name", 260.0);
                    if widgets::icon_button(ui, Icon::Trash, "Stop listening").clicked() { remove = Some(i); }
                });
            }
            if let Some(i) = remove { listen.remove(i); }
            if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Plus), "Add event").clicked() { listen.push(String::new()); }
            if before != listen {
                for e in listen.iter().filter(|e| !e.is_empty() && !before.contains(e)) { cx.page.command(SessionCmd::Subscribe { topic: e.clone(), qos: 0 }); }
                for e in before.iter().filter(|e| !listen.contains(e)) { cx.page.command(SessionCmd::Unsubscribe { topic: e.clone() }); }
            }
        }),
        _ => {
            let mut list = args(&cx.r.draft, &message);
            let before = list.iter().map(|a| (a.kind.clone(), a.value.clone())).collect::<Vec<_>>();
            let open = cx.page.open();
            let mut emit = false;
            ui.horizontal(|ui| {
                widgets::input(ui, &mut event, "Event (message)", 200.0);
                ui.checkbox(&mut ack, "Expect ack");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_enabled_ui(open, |ui| emit = widgets::button(ui, widgets::Kind::Primary, Some(Icon::Send), "Emit").clicked());
                    let joined = serde_json::to_string(&list).unwrap_or_default();
                    if let Some(s) = messages::saved_menu(ui, &mut cx.r.draft, &event, &joined) {
                        event = s.label;
                        list = serde_json::from_str(&s.text).unwrap_or(list.clone());
                    }
                });
            });
            let mut remove = None;
            scrolled(ui, |ui| {
                let n = list.len();
                for (i, a) in list.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        widgets::caption(ui, &format!("Argument {}", i + 1));
                        let shown = KINDS.iter().find(|k| k.0 == a.kind).map_or("Text", |k| k.1);
                        crate::widgets::combo(("arg-kind", i)).width(130.0).selected_text(shown).show_ui(ui, |ui| {
                            for (k, name) in KINDS { ui.selectable_value(&mut a.kind, k.to_string(), *name); }
                        });
                        if n > 1 && widgets::icon_button(ui, Icon::Trash, "Remove argument").clicked() { remove = Some(i); }
                    });
                    let lang = if a.kind == "json" { Lang::Json } else { Lang::Text };
                    let height = if n == 1 { 220.0 } else { 100.0 };
                    Code::new(Id::unique(("sio-arg", cx.tab, i)), lang).vars(cx.vars).height(height).hint("Value").show(ui, &mut a.value);
                }
                if widgets::button(ui, widgets::Kind::Ghost, Some(Icon::Plus), "Add argument").clicked() { list.push(Arg { kind: "text".into(), value: String::new() }); }
                if let Err(e) = encode(&list) { ui.label(RichText::new(e.to_string()).size(12.0).color(p.error)); }
            });
            if let Some(i) = remove { list.remove(i); }
            if before != list.iter().map(|a| (a.kind.clone(), a.value.clone())).collect::<Vec<_>>() {
                message = list.first().map(|a| a.value.clone()).unwrap_or_default();
                set_opt(&mut cx.r.draft, "sio.args", &serde_json::to_string(&list).unwrap_or_default());
            }
            if emit {
                let resolved: Vec<Arg> = list.iter().map(|a| Arg { kind: a.kind.clone(), value: cx.resolve(&a.value) }).collect();
                match encode(&resolved) {
                    Ok((text, binary)) => cx.send(event.clone(), text, binary),
                    Err(e) => cx.app.toasts.error(e.to_string()),
                }
            }
        }
    }
    cx.r.draft.protocol = Protocol::SocketIo { version, path, event, message, listen, ack };
}
