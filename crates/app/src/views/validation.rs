//! "Validate against spec": checks a response against an OpenAPI or Swagger file.
use crate::{state::{AppState, RequestTab}, theme::{self, pal}, views::response::Tab, widgets::{self, Icon}};
use packet_convert::lint::{self, Finding, Severity};
use packet_core::Response;
use eframe::egui::{self, RichText, Ui};
use std::path::PathBuf;

pub struct Report { pub spec: String, pub result: Result<Vec<Finding>, String> }

/// Reads and validates off the UI thread.
fn start(app: &mut AppState, tab: u64, path: PathBuf, method: String, url: String, resp: Response) {
    app.ui.spec_path = path.display().to_string();
    app.bg.blocking(move || {
        let spec = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let result = std::fs::metadata(&path).map_err(|e| e.to_string())
            .and_then(|m| if m.len() > 32 << 20 { Err("the file is larger than 32 MB".into()) } else { std::fs::read_to_string(&path).map_err(|e| e.to_string()) })
            .and_then(|text| lint::validate_response(&text, &method, &url, &resp).map_err(|e| format!("{e:#}")));
        Report { spec, result }
    }, move |app, report| {
        if let Some(r) = app.request_tab_mut(tab) { r.view.validation = Some(report); r.view.tab = Tab::Validation; }
    });
}

fn target(r: &RequestTab, resp: &Response) -> (String, String) {
    let url = if resp.sent.url.is_empty() { r.draft.url.clone() } else { resp.sent.url.clone() };
    (r.draft.method.clone(), url)
}

pub fn menu_button(ui: &mut Ui, app: &mut AppState, tab: u64, r: &RequestTab, resp: &Response) {
    let b = widgets::button(ui, widgets::Kind::Ghost, Some(Icon::Spec), "Validate");
    egui::Popup::menu(&b).show(|ui| {
        ui.set_min_width(220.0);
        let (method, url) = target(r, resp);
        let last = PathBuf::from(&app.ui.spec_path);
        if let Some(name) = last.file_name().map(|n| n.to_string_lossy().into_owned())
            && ui.button(format!("Against {name}")).clicked()
        {
            start(app, tab, last, method.clone(), url.clone(), resp.clone());
            ui.close();
        }
        if ui.button("Choose a specification file…").clicked() {
            let resp = resp.clone();
            app.bg.pick_file(move |app, path| start(app, tab, path, method, url, resp));
            ui.close();
        }
    });
}

pub fn ui(ui: &mut Ui, report: &Report) {
    let p = pal(ui.ctx());
    match &report.result {
        Err(e) => { ui.add(egui::Label::new(RichText::new(format!("Could not validate against {}: {e}", report.spec)).color(p.error)).wrap().selectable(true)); }
        Ok(f) if f.is_empty() => widgets::empty_state(ui, Icon::Check, "The response matches", &format!("No differences from {}.", report.spec)),
        Ok(findings) => {
            widgets::hint(ui, &format!("{} finding(s) against {}", findings.len(), report.spec));
            ui.add_space(4.0);
            egui::ScrollArea::vertical().id_salt("findings").auto_shrink(false).show(ui, |ui| {
                for f in findings {
                    ui.horizontal_top(|ui| {
                        let (word, color) = match f.severity { Severity::Error => ("Error", p.error), Severity::Warning => ("Warning", p.warn), Severity::Info => ("Info", p.info), Severity::Hint => ("Hint", p.faint) };
                        widgets::chip(ui, word, color);
                        ui.vertical(|ui| {
                            ui.add(egui::Label::new(&f.message).wrap().selectable(true));
                            ui.label(RichText::new(format!("{}  {}", f.rule, f.path)).font(theme::mono(11.0)).color(p.faint));
                        });
                    });
                    ui.add_space(4.0);
                }
            });
        }
    }
}
