//! Window layout and the table of sidebar sections.
pub mod ai;
pub mod apispecs;
pub mod auth;
pub mod body;
pub mod capture;
pub mod collections;
pub mod comments;
pub mod console;
pub mod container;
pub mod data;
pub mod dialogs;
pub mod env_editor;
pub mod collnet;
pub mod envtools;
pub mod examples;
pub mod prompts;
pub mod reqdemo;
#[cfg(test)]
mod reqgui_tests;
pub mod reqvars;
pub mod environments;
pub mod findreplace;
pub mod git;
pub mod graphql;
pub mod header;
pub mod history;
pub mod mocks;
pub mod monitors;
pub mod outside;
pub mod reveal;
#[cfg(test)]
mod guirun_tests;
pub mod pagekit;
pub mod palette;
pub mod performance;
pub mod request;
pub mod reqsettings;
pub mod response;
pub mod runner;
pub mod shortcuts;
pub mod sidebar;
pub mod statusbar;
pub mod stream;
pub mod tabbar;
pub mod validation;
pub mod vault;

use crate::{state::{AppState, Section, TabKind}, theme::{self, pal}, widgets::{self, Icon, icons}};
use eframe::egui::{self, Frame, Margin, Sense, Stroke, Ui, vec2};

pub enum Page {
    /// Sidebar list next to the shared tabbed work area.
    Work(fn(&mut Ui, &mut AppState)),
    /// Takes over everything right of the rail.
    Full(fn(&mut Ui, &mut AppState)),
}
pub struct SectionDef { pub section: Section, pub label: &'static str, pub icon: Icon, pub page: Page }

pub const SECTIONS: &[SectionDef] = &[
    SectionDef { section: Section::Collections, label: "Collections", icon: Icon::Collections, page: Page::Work(collections::ui) },
    SectionDef { section: Section::Environments, label: "Environments", icon: Icon::Env, page: Page::Work(environments::ui) },
    SectionDef { section: Section::History, label: "History", icon: Icon::History, page: Page::Work(history::ui) },
    SectionDef { section: Section::Runner, label: "Runner", icon: Icon::Runner, page: Page::Full(runner::ui) },
    SectionDef { section: Section::Performance, label: "Performance", icon: Icon::Perf, page: Page::Full(performance::ui) },
    SectionDef { section: Section::Mocks, label: "Mocks", icon: Icon::Mock, page: Page::Full(mocks::ui) },
    SectionDef { section: Section::Monitors, label: "Monitors", icon: Icon::Monitor, page: Page::Full(monitors::ui) },
    SectionDef { section: Section::Capture, label: "Capture", icon: Icon::Capture, page: Page::Full(capture::ui) },
    SectionDef { section: Section::ApiSpecs, label: "API Specs", icon: Icon::Spec, page: Page::Full(apispecs::ui) },
    SectionDef { section: Section::Git, label: "Git", icon: Icon::Git, page: Page::Full(git::ui) },
    SectionDef { section: Section::Vault, label: "Vault", icon: Icon::Vault, page: Page::Full(vault::ui) },
    SectionDef { section: Section::Ai, label: "AI", icon: Icon::Ai, page: Page::Full(ai::ui) },
    SectionDef { section: Section::Data, label: "Data", icon: Icon::Columns, page: Page::Full(data::ui) },
];

pub fn root(ui: &mut Ui, app: &mut AppState) {
    shortcuts::handle(ui.ctx(), app);
    vault::tick(ui.ctx(), app);
    app.tick_workspace(ui.ctx());
    apispecs::tick(ui.ctx(), app);
    let p = pal(ui.ctx());
    let chrome = |fill| Frame::new().fill(fill);
    egui::Panel::top("header").exact_size(48.0).frame(chrome(p.chrome).inner_margin(Margin::symmetric(12, 8))).show_separator_line(false).show(ui, |ui| header::ui(ui, app));
    egui::Panel::bottom("status").exact_size(30.0).frame(chrome(p.chrome).inner_margin(Margin::symmetric(8, 2))).show_separator_line(false).show(ui, |ui| statusbar::ui(ui, app));
    outside::frame(ui, app);
    egui::Panel::left("rail").exact_size(72.0).resizable(false).frame(chrome(p.chrome)).show_separator_line(false).show(ui, |ui| rail(ui, app));
    if app.ui.console_open {
        egui::Panel::bottom("bottom").resizable(true).default_size(230.0).size_range(120.0..=600.0).frame(chrome(p.sidebar).inner_margin(Margin::symmetric(10, 6))).show(ui, |ui| {
            ui.take_available_height();
            bottom(ui, app);
        });
    }
    let def = SECTIONS.iter().find(|d| d.section == app.section).unwrap_or(&SECTIONS[0]);
    match def.page {
        Page::Work(list) => {
            if app.ui.sidebar_open {
                egui::Panel::left("sidebar").resizable(true).default_size(288.0).size_range(220.0..=480.0).frame(chrome(p.sidebar).inner_margin(Margin { left: 10, right: 8, top: 10, bottom: 6 })).show(ui, |ui| {
                    ui.take_available_width();
                    list(ui, app);
                });
            }
            egui::CentralPanel::default().frame(chrome(p.bg)).show(ui, |ui| work_area(ui, app));
        }
        // Git commands would reload, and so convert, an old workspace.
        Page::Full(_) if def.section == Section::Git && app.files.read_only => { egui::CentralPanel::default().frame(chrome(p.bg)).show(ui, |ui| widgets::empty_state(ui, Icon::Git, "Git is off while read-only", "Convert this workspace to use version control from Packet.")); }
        Page::Full(page) => { egui::CentralPanel::default().frame(chrome(p.bg).inner_margin(Margin::same(18))).show(ui, |ui| page(ui, app)); }
    }
    console_window(ui.ctx(), app);
    dialogs::show(ui.ctx(), app);
    prompts::show(ui.ctx(), app);
    palette::show(ui.ctx(), app);
    outside::modals(ui.ctx(), app);
    widgets::confirm::show(ui.ctx(), app);
    app.toasts.show(ui.ctx());
    app.run_actions(ui.ctx());
}

fn rail(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    egui::ScrollArea::vertical().scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.add_space(4.0);
        // Short windows drop the captions (the tooltip still names the section) so nothing is cut off.
        let compact = ui.clip_rect().height() < SECTIONS.len() as f32 * 54.0 + 4.0;
        for d in SECTIONS {
            let on = app.section == d.section;
            let (rect, r) = ui.allocate_exact_size(vec2(72.0, if compact { 38.0 } else { 52.0 }), Sense::click());
            let r = if compact { r.on_hover_text(d.label) } else { r };
            let tile = rect.shrink2(vec2(6.0, 1.0));
            if on { ui.painter().rect_filled(tile, 10, theme::mix(p.chrome, p.accent, 0.13)); }
            else if r.hovered() { ui.painter().rect_filled(tile, 10, p.hover); }
            if on { ui.painter().line_segment([egui::pos2(rect.left() + 1.5, rect.center().y - 10.0), egui::pos2(rect.left() + 1.5, rect.center().y + 10.0)], Stroke::new(3.0, p.accent)); }
            let color = if on { p.accent } else if r.hovered() { p.text } else { p.dim };
            icons::paint(ui.painter(), egui::Rect::from_center_size(rect.center() - vec2(0.0, if compact { 0.0 } else { 7.0 }), vec2(18.0, 18.0)), d.icon, color);
            if !compact { ui.painter().text(rect.center() + vec2(0.0, 14.0), egui::Align2::CENTER_CENTER, d.label, theme::ui_font(10.0), if on { p.text } else { p.dim }); }
            // A linked specification changed and waits for review.
            if d.section == Section::ApiSpecs && !app.apispecs.sync.found.is_empty() { ui.painter().circle_filled(egui::pos2(rect.center().x + 12.0, rect.center().y - if compact { 8.0 } else { 16.0 }), 4.0, p.warn); }
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, d.label));
            if r.clicked() {
                if on && matches!(d.page, Page::Work(_)) { app.ui.sidebar_open = !app.ui.sidebar_open; }
                else { app.section = d.section; app.ui.sidebar_open = true; app.target = None; }
            }
        }
    });
}

/// The console in its own OS window.
fn console_window(ctx: &egui::Context, app: &mut AppState) {
    if !app.ui.console_window { return; }
    let builder = egui::ViewportBuilder::default().with_title("Packet console").with_inner_size([900.0, 480.0]);
    ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("console-window"), builder, |ui, _| {
        let p = pal(ui.ctx());
        egui::CentralPanel::default().frame(Frame::new().fill(p.sidebar).inner_margin(Margin::symmetric(10, 8))).show(ui, |ui| console::ui(ui, app));
        if ui.ctx().input(|i| i.viewport().close_requested()) { app.ui.console_window = false; }
    });
}

fn work_area(ui: &mut Ui, app: &mut AppState) {
    tabbar::ui(ui, app);
    if app.tabs.is_empty() { return welcome(ui, app); }
    app.active = app.active.min(app.tabs.len() - 1);
    Frame::new().inner_margin(Margin { left: 16, right: 16, top: 12, bottom: 8 }).show(ui, |ui| {
        ui.take_available_space();
        let i = app.active;
        if matches!(&app.tabs[i].kind, TabKind::Request(r) if r.draft.protocol != packet_core::Protocol::Http) {
            return stream::ui(ui, app);
        }
        // The editor borrows both the tab and the app, so the content is moved out while drawing.
        let id = app.tabs[i].id;
        let mut kind = std::mem::replace(&mut app.tabs[i].kind, TabKind::Taken);
        ui.push_id(id, |ui| match &mut kind {
            TabKind::Request(r) => request::ui(ui, app, id, r),
            TabKind::Container(c) => container::ui(ui, app, id, c),
            TabKind::Env(e) => env_editor::ui(ui, app, e),
            TabKind::Taken => {}
        });
        if let Some(tab) = app.tabs.iter_mut().find(|t| t.id == id) {
            tab.kind = kind;
            if tab.preview && tab.dirty() { tab.preview = false; }
        }
    });
}

fn welcome(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    widgets::empty_state(ui, Icon::Send, "Start something", "Open a request from the sidebar, or create a new one.");
    ui.add_space(14.0);
    ui.vertical_centered(|ui| {
        ui.allocate_ui(vec2(360.0, 34.0), |ui| {
            ui.horizontal(|ui| {
                if widgets::button(ui, widgets::Kind::Primary, Some(Icon::Plus), "New request").clicked() { app.actions.push(crate::state::Action::NewTab); }
                if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Import), "Import").clicked() { app.actions.push(crate::state::Action::Import); }
                if widgets::secondary(ui, "New collection").clicked() { app.actions.push(crate::state::Action::NewCollection); }
            });
        });
        ui.add_space(12.0);
        ui.label(egui::RichText::new(format!("{}  command palette      {}  new tab", shortcuts::text(ui.ctx(), crate::state::Action::Palette), shortcuts::text(ui.ctx(), crate::state::Action::NewTab))).color(p.faint).size(12.0));
    });
}

fn bottom(ui: &mut Ui, app: &mut AppState) {
    use crate::state::BottomTab;
    ui.horizontal(|ui| {
        widgets::segmented(ui, &mut app.ui.bottom_tab, &[(BottomTab::Console, "Console"), (BottomTab::Find, "Find and replace")]);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Close, "Close pane").clicked() { app.ui.console_open = false; }
            if app.ui.bottom_tab == BottomTab::Console && widgets::icon_button(ui, Icon::Export, "Open console in a new window").clicked() { app.ui.console_window = true; app.ui.console_open = false; }
        });
    });
    match app.ui.bottom_tab {
        BottomTab::Console => console::ui(ui, app),
        BottomTab::Find => findreplace::ui(ui, app),
    }
}
