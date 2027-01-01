use crate::{state::{Action, AppState, TabKind}, theme::{self, pal}, widgets::{self, Icon, icons}};
use eframe::egui::{self, Frame, Rect, Sense, Stroke, Ui, pos2, vec2};

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    let bar = Frame::new().fill(p.chrome).inner_margin(egui::Margin { left: 6, right: 8, top: 4, bottom: 0 });
    bar.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let width = ui.available_width() - 68.0;
            egui::ScrollArea::horizontal().max_width(width).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
                ui.horizontal(|ui| { for i in 0..app.tabs.len() { tab(ui, app, i); } });
            });
            if widgets::icon_button_sized(ui, Icon::Plus, &crate::views::shortcuts::tip(ui.ctx(), "New tab", Action::NewTab), 30.0, false).clicked() { app.actions.push(Action::NewTab); }
            let more = widgets::icon_button_sized(ui, Icon::More, "Tab actions", 30.0, false);
            egui::Popup::menu(&more).show(|ui| overflow(ui, app));
        });
    });
}

fn overflow(ui: &mut Ui, app: &mut AppState) {
    ui.set_min_width(220.0);
    for (label, a) in [("Duplicate tab", Action::DuplicateTab), ("Close tab", Action::CloseTab), ("Force close tab", Action::ForceCloseTab), ("Close all but this", Action::CloseOtherTabs), ("Close all", Action::CloseAllTabs), ("Save all", Action::SaveAll), ("Move tab left", Action::MoveTabLeft), ("Move tab right", Action::MoveTabRight)] {
        if ui.button(label).clicked() { app.actions.push(a); ui.close(); }
    }
    if ui.button("Force close all").clicked() { app.close_many(None, true); ui.close(); }
    ui.separator();
    ui.add_enabled_ui(!app.closed.is_empty(), |ui| {
        ui.menu_button("Recently closed", |ui| {
            ui.set_min_width(220.0);
            for i in (0..app.closed.len()).rev() {
                let title = format!("{} {}", app.closed[i].method().unwrap_or_default(), app.closed[i].title());
                if ui.button(title).clicked() { app.reopen_closed(Some(i)); ui.close(); }
            }
        });
    });
}

fn tab(ui: &mut Ui, app: &mut AppState, i: usize) {
    let p = pal(ui.ctx());
    let t = &app.tabs[i];
    let icon = match &t.kind {
        TabKind::Container(c) => if c.folder.is_some() { Icon::Folder } else { Icon::Collections },
        TabKind::Env(e) if e.env.is_none() => Icon::Globe,
        _ => Icon::Env,
    };
    let (id, title, method, dirty, preview, on) = (t.id, t.title(), t.method(), t.dirty(), t.preview, i == app.active);
    let mut format = egui::TextFormat::simple(theme::ui_font(12.5), if on { p.text } else { p.dim });
    format.italics = preview;
    let mut job = egui::text::LayoutJob::single_section(title.clone(), format);
    job.wrap = egui::text::TextWrapping { max_width: 150.0, max_rows: 1, break_anywhere: true, ..Default::default() };
    let galley = ui.painter().layout_job(job);
    let mw = if method.is_some() { 38.0 } else { 20.0 };
    let (rect, r) = ui.allocate_exact_size(vec2(galley.size().x + mw + 36.0, 34.0), Sense::click());
    let hot = ui.rect_contains_pointer(rect);
    let corner = egui::CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 };
    if on {
        ui.painter().rect_filled(rect, corner, p.bg);
        ui.painter().line_segment([rect.left_top() + vec2(7.0, 1.0), rect.right_top() + vec2(-7.0, 1.0)], Stroke::new(2.0, p.accent));
    } else if hot {
        ui.painter().rect_filled(rect.shrink2(vec2(0.0, 2.0)), theme::RADIUS_SMALL, p.hover);
    }
    let x = rect.left() + 10.0;
    match &method {
        Some(m) => widgets::paint_method(ui.painter(), Rect::from_min_size(pos2(x, rect.top()), vec2(28.0, rect.height())), &p, m),
        None => icons::paint(ui.painter(), Rect::from_min_size(pos2(x, rect.center().y - 6.0), vec2(12.0, 12.0)), icon, p.dim),
    }
    ui.painter().galley(pos2(rect.left() + mw + 8.0, rect.center().y - galley.size().y / 2.0), galley, p.text);
    let close = Rect::from_center_size(pos2(rect.right() - 14.0, rect.center().y), vec2(18.0, 18.0));
    let c = ui.interact(close, egui::Id::unique(("close", id)), Sense::click());
    if c.hovered() { ui.painter().rect_filled(close, 5, p.hover); }
    if dirty && !hot { ui.painter().circle_filled(close.center(), 3.5, p.accent); }
    else if hot || on { icons::paint(ui.painter(), close.shrink(3.0), Icon::Close, if c.hovered() { p.text } else { p.faint }); }
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, &title));
    if c.clicked() || r.middle_clicked() { app.close_tab(id, false); return; }
    if r.clicked() && let Some(i) = app.tab_index(id) { app.activate(i); }
    if r.double_clicked() && let Some(t) = app.tabs.iter_mut().find(|t| t.id == id) { t.preview = false; }
    r.context_menu(|ui| {
        ui.set_min_width(200.0);
        if ui.button("Close").clicked() { app.close_tab(id, false); ui.close(); }
        if ui.button("Force close").clicked() { app.close_tab(id, true); ui.close(); }
        if ui.button("Close all but this").clicked() { app.close_many(Some(id), false); ui.close(); }
        if ui.button("Duplicate").clicked() { if let Some(i) = app.tab_index(id) { app.duplicate_tab(i); } ui.close(); }
        if ui.button("Rename").clicked() { app.dialog = Some(crate::views::dialogs::Dialog::rename_tab(id, title.clone())); ui.close(); }
    });
    // Keep the newly activated tab in view.
    let last = egui::Id::unique("tabbar-last");
    if on && ui.data(|d| d.get_temp::<u64>(last)) != Some(id) {
        ui.scroll_to_rect(rect, None);
        ui.data_mut(|d| d.insert_temp(last, id));
    }
}
