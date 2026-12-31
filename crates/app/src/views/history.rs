use crate::{state::{AppState, RequestTab, TabKind, method_label}, theme::{self, pal}, views::dialogs::Dialog, widgets::{self, Icon, confirm::Confirm, icons}};
use chrono::{Local, TimeZone};
use eframe::egui::{self, Rect, Ui, pos2, vec2};

const PAGE: usize = 50;

pub fn day_label(at_ms: i64) -> String {
    let Some(t) = Local.timestamp_millis_opt(at_ms).single() else { return "Unknown".into() };
    let today = Local::now().date_naive();
    match (today - t.date_naive()).num_days() { 0 => "Today".into(), 1 => "Yesterday".into(), _ => t.format("%B %-d, %Y").to_string() }
}

enum Line { Day(String), Entry(usize) }

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    ui.horizontal(|ui| {
        ui.label(theme::semibold("History").size(14.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !app.history.is_empty() && widgets::icon_button(ui, Icon::Trash, "Clear all history").clicked() {
                app.confirm = Some(Confirm::new("Clear all history?", "Every recorded request will be removed.", "Clear", |app| {
                    let ids = app.history.iter().map(|h| h.id.clone()).collect();
                    delete(app, ids);
                }).danger());
            }
            let mut on = app.settings.save_history;
            if ui.checkbox(&mut on, "Record").changed() { app.settings.save_history = on; app.settings_changed(); }
        });
    });
    widgets::search_field(ui, &mut app.sidebar.history_search, "Filter by URL or method", egui::Id::unique("sidebar-search"));
    ui.add_space(2.0);
    if app.history.is_empty() {
        widgets::empty_state(ui, Icon::History, "No history yet", "Requests you send are listed here.");
        return;
    }
    let q = app.sidebar.history_search.to_lowercase();
    let limit = (app.sidebar.history_pages + 1) * PAGE;
    let matching: Vec<usize> = app.history.iter().enumerate().filter(|(_, h)| q.is_empty() || h.request.url.to_lowercase().contains(&q) || h.request.method.to_lowercase().contains(&q)).map(|x| x.0).collect();
    let mut lines = vec![];
    let mut last = String::new();
    for &i in matching.iter().take(limit) {
        let day = day_label(app.history[i].at_ms);
        if day != last { lines.push(Line::Day(day.clone())); last = day; }
        if !app.sidebar.collapsed_days.contains(&last) { lines.push(Line::Entry(i)); }
    }
    let more = matching.len() > limit;
    let mut remove: Option<Vec<String>> = None;
    ui.spacing_mut().item_spacing.y = 1.0;
    egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, theme::ROW, lines.len() + usize::from(more), |ui, range| {
        for li in range {
            match lines.get(li) {
                None => { if widgets::ghost(ui, "Show more").clicked() { app.sidebar.history_pages += 1; } }
                Some(Line::Day(day)) => {
                    let (rect, r) = widgets::row(ui, theme::ROW, false);
                    let collapsed = app.sidebar.collapsed_days.contains(day);
                    icons::paint(ui.painter(), Rect::from_min_size(rect.left_center() + vec2(4.0, -6.0), vec2(12.0, 12.0)), if collapsed { Icon::ChevronRight } else { Icon::ChevronDown }, p.faint);
                    ui.painter().text(rect.left_center() + vec2(22.0, 0.0), egui::Align2::LEFT_CENTER, day, theme::ui_font(11.5), p.dim);
                    if r.clicked() && !app.sidebar.collapsed_days.remove(day) { app.sidebar.collapsed_days.insert(day.clone()); }
                    r.context_menu(|ui| {
                        if ui.button("Delete this day").clicked() {
                            remove = Some(app.history.iter().filter(|h| &day_label(h.at_ms) == day).map(|h| h.id.clone()).collect());
                            ui.close();
                        }
                    });
                }
                Some(&Line::Entry(i)) => {
                    let h = &app.history[i];
                    let (rect, r) = widgets::row(ui, theme::ROW, false);
                    let method = method_label(&h.request);
                    widgets::paint_method(ui.painter(), Rect::from_min_size(rect.left_top() + vec2(4.0, 0.0), vec2(36.0, rect.height())), &p, &method);
                    let hot = ui.rect_contains_pointer(rect);
                    widgets::paint_text(ui.painter(), pos2(rect.left() + 48.0, rect.center().y), rect.width() - 90.0, &h.request.url, theme::ui_font(12.5), p.text);
                    let tail = pos2(rect.right() - 8.0, rect.center().y);
                    let del = Rect::from_center_size(tail - vec2(8.0, 0.0), vec2(20.0, 20.0));
                    if hot {
                        let d = ui.interact(del, r.id.with("del"), egui::Sense::click()).on_hover_text("Delete");
                        icons::paint(ui.painter(), del.shrink(3.0), Icon::Close, if d.hovered() { p.error } else { p.dim });
                        if d.clicked() { remove = Some(vec![h.id.clone()]); }
                    } else if let Some(s) = h.status {
                        ui.painter().text(tail, egui::Align2::RIGHT_CENTER, s, theme::mono(11.0), theme::status_color(&p, s));
                    }
                    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &h.request.url));
                    let (request, response, id) = (h.request.clone(), h.response.clone(), h.id.clone());
                    let time = Local.timestamp_millis_opt(h.at_ms).single().map(|t| t.format("%H:%M:%S").to_string()).unwrap_or_default();
                    let r = r.on_hover_text(format!("{}\n{time} · {:.0} ms", request.url, h.total_ms));
                    if r.clicked() {
                        let mut tab = RequestTab::new(request.clone());
                        tab.draft.id = packet_core::new_id();
                        if let Some(resp) = response {
                            tab.result = Some(std::sync::Arc::new(packet_engine::SendResult { request: request.clone(), response: Some(resp), ..Default::default() }));
                        }
                        app.push_tab(TabKind::Request(Box::new(tab)), !r.double_clicked());
                    }
                    r.context_menu(|ui| {
                        if ui.button("Save to collection…").clicked() {
                            let mut draft = request.clone();
                            draft.id = packet_core::new_id();
                            let tab = app.new_request(draft.clone());
                            app.dialog = Some(Dialog::save_request(tab, &draft, None, false));
                            ui.close();
                        }
                        if ui.button("Copy URL").clicked() { ui.ctx().copy_text(request.url.clone()); ui.close(); }
                        if ui.button("Delete").clicked() { remove = Some(vec![id.clone()]); ui.close(); }
                    });
                }
            }
        }
    });
    if let Some(ids) = remove { delete(app, ids); }
}

fn delete(app: &mut AppState, ids: Vec<String>) {
    if let Err(e) = app.store.delete_history(&ids) { app.toasts.error(format!("History not updated: {e}")); }
    let set: std::collections::HashSet<_> = ids.into_iter().collect();
    app.history.retain(|h| !set.contains(&h.id));
}
