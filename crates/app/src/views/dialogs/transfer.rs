//! Import, export and code snippets.
mod export;
mod import;
#[cfg(test)]
mod tests;

pub use export::export;
pub use import::{State, demo_import, import, import_path, open_git_import};
use crate::{state::AppState, theme::pal, widgets::{self, Icon, code::Code, highlight::Lang}};
use packet_convert::codegen;
use packet_core::*;
use eframe::egui::{self, RichText, Ui};

pub fn code(ui: &mut Ui, app: &mut AppState, target: &mut usize, request: &Request) {
    let p = pal(ui.ctx());
    if codegen::TARGETS.is_empty() { ui.label(RichText::new("No code generators are available.").color(p.warn)); return; }
    let remembered = egui::Id::unique("code-target");
    if *target == usize::MAX {
        *target = ui.data(|d| d.get_temp(remembered)).or_else(|| codegen::TARGETS.iter().position(|t| t.id.contains("curl"))).unwrap_or(0);
    }
    *target = (*target).min(codegen::TARGETS.len() - 1);
    let t = codegen::TARGETS[*target];
    widgets::combo("target").width(280.0).selected_text(t.label).show_ui(ui, |ui| {
        for (i, t) in codegen::TARGETS.iter().enumerate() { if ui.selectable_label(i == *target, t.label).clicked() { *target = i; ui.data_mut(|d| d.insert_temp(remembered, i)); } }
    });
    ui.add_space(6.0);
    let lang = match t.syntax { "json" => Lang::Json, "javascript" | "js" => Lang::JavaScript, "html" => Lang::Html, "xml" => Lang::Xml, _ => Lang::Text };
    match codegen::generate(codegen::TARGETS[*target].id, request) {
        Ok(mut text) => {
            let original = text.clone();
            Code::new(egui::Id::unique("snippet"), lang).wrap(false).height(360.0).show(ui, &mut text);
            ui.add_space(8.0);
            if widgets::button(ui, widgets::Kind::Primary, Some(Icon::Copy), "Copy snippet").clicked() { ui.ctx().copy_text(original); app.toasts.success("Snippet copied"); }
        }
        Err(e) => { ui.label(RichText::new(format!("{e:#}")).color(p.error)); }
    }
}
