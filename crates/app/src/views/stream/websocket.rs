//! WebSocket composer and options.
use super::*;

pub fn address(ui: &mut Ui, cx: &mut Cx) {
    address_frame(ui, |ui| url_field(ui, cx, "ws://host/path or wss://host/path"));
}

pub fn section(ui: &mut Ui, cx: &mut Cx, sec: Sec) {
    let Protocol::WebSocket { message, subprotocols } = &cx.r.draft.protocol else { return };
    let (mut message, mut subprotocols) = (message.clone(), subprotocols.clone());
    if sec == Sec::Options {
        scrolled(ui, |ui| {
            widgets::form_row(ui, "Subprotocols", |ui| widgets::input(ui, &mut subprotocols, "comma separated", ui.available_width().min(320.0)));
            ui.add_space(6.0);
            transport_options(ui, &mut cx.r.draft);
        });
    } else {
        let open = cx.page.open();
        if composer(ui, cx, &mut message, "Send", open) {
            let format = Format::of(&cx.r.draft);
            let label = match format { Format::Hex => "hex", Format::Base64 => "base64", _ => "text" };
            let text = cx.resolve(&message);
            cx.send(label, text, None);
        }
    }
    if let Protocol::WebSocket { message: m, subprotocols: s } = &mut cx.r.draft.protocol { *m = message; *s = subprotocols; }
}
