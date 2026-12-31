use crate::{state::AppState, theme::{self, pal}, widgets::{self, Icon, icons}};
use packet_core::*;
use eframe::egui::{self, Rect, RichText, Ui, vec2};

pub struct State { pub levels: [bool; 4], pub hide_network: bool, pub timestamps: bool, pub search: String, pub open: std::collections::HashSet<usize> }
impl Default for State { fn default() -> Self { Self { levels: [true; 4], hide_network: false, timestamps: false, search: String::new(), open: Default::default() } } }

fn level_index(l: Level) -> Option<usize> { match l { Level::Log | Level::Debug => Some(0), Level::Info => Some(1), Level::Warn => Some(2), Level::Error => Some(3), Level::Network => None } }

fn line(e: &ConsoleEntry) -> String {
    let time = chrono::DateTime::from_timestamp_millis(e.at_ms).map(|t| t.with_timezone(&chrono::Local).format("%H:%M:%S%.3f").to_string()).unwrap_or_default();
    let detail = e.detail.as_ref().and_then(|d| serde_json::to_string_pretty(d).ok()).map(|d| format!("\n{d}")).unwrap_or_default();
    format!("[{time}] {:?}: {}{detail}", e.level, e.text)
}

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    let s = &mut app.console_view;
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut s.search).hint_text("Search console").desired_width(200.0));
        ui.scope(|ui| {
            // Filters are on by default, so the accent selection colour would shout.
            ui.visuals_mut().selection.bg_fill = p.hover;
            ui.visuals_mut().selection.stroke.color = p.text;
            for (i, name) in ["Log", "Info", "Warn", "Error"].iter().enumerate() {
                let n = app.console.iter().filter(|e| level_index(e.level) == Some(i)).count();
                ui.toggle_value(&mut s.levels[i], if n > 0 && i >= 2 { format!("{name} {n}") } else { name.to_string() });
            }
        });
        ui.checkbox(&mut s.hide_network, "Hide network");
        ui.checkbox(&mut s.timestamps, "Timestamps");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Trash, "Clear console").clicked() { app.console.clear(); s.open.clear(); }
            if widgets::icon_button(ui, Icon::Copy, "Copy all").clicked() {
                ui.ctx().copy_text(app.console.iter().map(line).collect::<Vec<_>>().join("\n"));
                app.toasts.success("Console copied");
            }
        });
    });
    let q = s.search.to_lowercase();
    let visible: Vec<usize> = app.console.iter().enumerate().filter(|(_, e)| {
        level_index(e.level).map_or(!s.hide_network, |i| s.levels[i]) && (q.is_empty() || e.text.to_lowercase().contains(&q))
    }).map(|x| x.0).collect();
    if visible.is_empty() {
        ui.add_space(20.0);
        ui.vertical_centered(|ui| ui.label(RichText::new("Network activity and script output appear here.").color(p.faint)));
        return;
    }
    egui::ScrollArea::vertical().auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for i in visible {
            let e = &app.console[i];
            let color = match e.level { Level::Error => p.error, Level::Warn => p.warn, Level::Info => p.info, Level::Network => p.text, _ => p.text };
            let (rect, r) = widgets::row(ui, 22.0, false);
            if matches!(e.level, Level::Error | Level::Warn) { ui.painter().rect_filled(rect, 3, theme::alpha(color, 18)); }
            let mut x = rect.left() + 4.0;
            if e.detail.is_some() { icons::paint(ui.painter(), Rect::from_min_size(egui::pos2(x, rect.center().y - 5.0), vec2(10.0, 10.0)), if s.open.contains(&i) { Icon::ChevronDown } else { Icon::ChevronRight }, p.faint); }
            x += 16.0;
            if s.timestamps {
                let t = chrono::DateTime::from_timestamp_millis(e.at_ms).map(|t| t.with_timezone(&chrono::Local).format("%H:%M:%S%.3f").to_string()).unwrap_or_default();
                x += widgets::paint_text(ui.painter(), egui::pos2(x, rect.center().y), 100.0, &t, theme::mono(11.0), p.faint) + 10.0;
            }
            widgets::paint_text(ui.painter(), egui::pos2(x, rect.center().y), rect.right() - x - 6.0, &e.text.replace('\n', " ↵ "), theme::mono(12.0), color);
            if r.clicked() && e.detail.is_some() && !s.open.remove(&i) { s.open.insert(i); }
            r.context_menu(|ui| if ui.button("Copy entry").clicked() { ui.ctx().copy_text(line(e)); ui.close(); });
            if s.open.contains(&i) && let Some(d) = &e.detail {
                egui::Frame::new().fill(p.surface).corner_radius(6).inner_margin(10).outer_margin(egui::Margin { left: 20, right: 4, top: 2, bottom: 4 }).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(egui::Label::new(RichText::new(serde_json::to_string_pretty(d).unwrap_or_default()).monospace().size(11.5)).wrap().selectable(true));
                });
            }
        }
    });
}
