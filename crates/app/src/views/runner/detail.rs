//! Request and response as kept in a report ("keep headers and bodies").
use crate::{theme::pal, widgets};
use packet_core::KeyValue;
use packet_engine::runner::Detail;
use eframe::egui::{self, RichText, Ui};

fn block(ui: &mut Ui, title: &str, text: &str) {
    let p = pal(ui.ctx());
    widgets::caption(ui, title);
    if text.is_empty() {
        ui.label(RichText::new("Empty").size(11.5).color(p.faint));
    } else {
        ui.add(egui::Label::new(RichText::new(text).monospace().size(11.5)).wrap().selectable(true));
    }
    ui.add_space(6.0);
}

fn lines(h: &[KeyValue]) -> String { h.iter().filter(|h| h.enabled).map(|h| format!("{}: {}", h.key, h.value)).collect::<Vec<_>>().join("\n") }

pub fn request(ui: &mut Ui, d: &Detail) {
    block(ui, "Request headers", &lines(&d.request_headers));
    block(ui, "Request body", &d.request_body);
}
pub fn response(ui: &mut Ui, d: &Detail) {
    block(ui, "Response headers", &lines(&d.response_headers));
    block(ui, "Response body", &d.response_body);
}
