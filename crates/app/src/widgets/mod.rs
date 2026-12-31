//! Reusable controls in the Packet look.
pub mod bigtext;
pub mod code;
pub mod confirm;
pub mod editing;
pub mod folding;
pub mod highlight;
pub mod icons;
pub mod kvtable;
pub mod toast;
pub mod varfield;

use crate::theme::{self, Palette, pal};
use eframe::egui::{self, Color32, CornerRadius, Response, RichText, Sense, Stroke, Ui, epaint::StrokeKind, vec2};
pub use icons::Icon;

pub fn icon_label(ui: &mut Ui, icon: Icon, color: Color32, size: f32) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    icons::paint(ui.painter(), rect, icon, color);
    r
}

pub fn icon_button(ui: &mut Ui, icon: Icon, tip: &str) -> Response { icon_button_sized(ui, icon, tip, 26.0, false) }

pub fn icon_button_sized(ui: &mut Ui, icon: Icon, tip: &str, size: f32, active: bool) -> Response {
    let p = pal(ui.ctx());
    let (rect, r) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    let hot = r.hovered() && ui.is_enabled();
    if hot || active {
        ui.painter().rect_filled(rect, theme::RADIUS_SMALL, if active { theme::mix(p.hover, p.accent, 0.14) } else { p.hover });
    }
    let color = if !ui.is_enabled() { p.faint } else if active { p.accent } else if hot { p.text } else { p.dim };
    icons::paint(ui.painter(), rect.shrink((size - 15.0) / 2.0), icon, color);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    if tip.is_empty() { r } else { r.on_hover_text(tip) }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind { Primary, Secondary, Ghost, Danger }

pub fn button(ui: &mut Ui, kind: Kind, icon: Option<Icon>, label: &str) -> Response {
    let p = pal(ui.ctx());
    let font = theme::ui_font(13.0);
    let galley = ui.painter().layout_job({
        let mut job = egui::text::LayoutJob::default();
        let mut f = egui::TextFormat::simple(font, Color32::PLACEHOLDER);
        if matches!(kind, Kind::Primary | Kind::Danger) { f.coords.push(b"wght", 600.0); }
        job.append(label, 0.0, f);
        job
    });
    let iw = if icon.is_some() { 14.0 + if label.is_empty() { 0.0 } else { 7.0 } } else { 0.0 };
    let size = vec2((galley.size().x + iw + 26.0).max(30.0), 30.0);
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    let enabled = ui.is_enabled();
    let hot = r.hovered() && enabled;
    let (mut fill, mut fg, stroke) = match kind {
        Kind::Primary => (p.accent, p.on_accent, Stroke::NONE),
        Kind::Danger => (p.error, Color32::WHITE, Stroke::NONE),
        Kind::Secondary => (p.raised, p.text, Stroke::new(1.0, p.border_strong)),
        Kind::Ghost => (Color32::TRANSPARENT, p.dim, Stroke::NONE),
    };
    if hot {
        fill = match kind { Kind::Primary | Kind::Danger => theme::mix(fill, p.text, 0.12), _ => p.hover };
        if kind == Kind::Ghost { fg = p.text; }
    }
    if !enabled {
        fg = p.faint;
        if kind != Kind::Ghost { fill = p.hover; }
    }
    ui.painter().rect(rect, theme::RADIUS_SMALL, fill, stroke, StrokeKind::Inside);
    if r.has_focus() { ui.painter().rect_stroke(rect.expand(2.0), theme::RADIUS, Stroke::new(1.5, p.accent), StrokeKind::Outside); }
    let mut x = rect.center().x - (galley.size().x + iw) / 2.0;
    if let Some(i) = icon {
        icons::paint(ui.painter(), egui::Rect::from_min_size(egui::pos2(x, rect.center().y - 7.0), vec2(14.0, 14.0)), i, fg);
        x += iw;
    }
    ui.painter().galley(egui::pos2(x, rect.center().y - galley.size().y / 2.0), galley, fg);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    r
}
pub fn primary(ui: &mut Ui, label: &str) -> Response { button(ui, Kind::Primary, None, label) }
pub fn secondary(ui: &mut Ui, label: &str) -> Response { button(ui, Kind::Secondary, None, label) }
pub fn ghost(ui: &mut Ui, label: &str) -> Response { button(ui, Kind::Ghost, None, label) }

/// Underlined tab strip. `badge` is a short count or marker after the label.
pub fn tabs<T: PartialEq + Copy>(ui: &mut Ui, current: &mut T, items: &[(T, &str, String)]) -> bool {
    let p = pal(ui.ctx());
    let mut changed = false;
    let resp = ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let pad = if ui.available_width() < 620.0 { 11.0 } else { 20.0 };
        for (value, label, badge) in items {
            let on = *current == *value;
            let mut job = egui::text::LayoutJob::default();
            let mut f = egui::TextFormat::simple(theme::ui_font(13.0), if on { p.text } else { p.dim });
            if on { f.coords.push(b"wght", 600.0); }
            job.append(label, 0.0, f);
            if !badge.is_empty() {
                let mut b = egui::TextFormat::simple(theme::ui_font(11.0), p.success);
                b.valign = egui::Align::Center;
                job.append(badge, 5.0, b);
            }
            let galley = ui.painter().layout_job(job);
            let (rect, r) = ui.allocate_exact_size(vec2(galley.size().x + pad, 32.0), Sense::click());
            if r.hovered() && !on { ui.painter().rect_filled(rect.shrink2(vec2(1.0, 4.0)), theme::RADIUS_SMALL, p.hover); }
            ui.painter().galley(rect.center() - galley.size() / 2.0, galley, p.text);
            if on {
                let y = rect.bottom() - 1.0;
                ui.painter().line_segment([egui::pos2(rect.left() + 8.0, y), egui::pos2(rect.right() - 8.0, y)], Stroke::new(2.0, p.accent));
            }
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, *label));
            if r.clicked() { *current = *value; changed = true; }
        }
    });
    let y = resp.response.rect.bottom() + 0.5;
    ui.painter().line_segment([egui::pos2(ui.max_rect().left(), y), egui::pos2(ui.max_rect().right(), y)], Stroke::new(1.0, p.border));
    ui.add_space(4.0);
    changed
}

/// Compact pill selector.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, current: &mut T, items: &[(T, &str)]) -> bool {
    let p = pal(ui.ctx());
    let mut changed = false;
    egui::Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.border)).corner_radius(theme::RADIUS).inner_margin(2).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (value, label) in items {
                let on = *current == *value;
                let galley = ui.painter().layout_no_wrap(label.to_string(), theme::ui_font(12.0), if on { p.text } else { p.dim });
                let (rect, r) = ui.allocate_exact_size(vec2(galley.size().x + 18.0, 22.0), Sense::click());
                if on { ui.painter().rect(rect, theme::RADIUS_SMALL, p.raised, Stroke::new(1.0, p.border_strong), StrokeKind::Inside); }
                else if r.hovered() { ui.painter().rect_filled(rect, theme::RADIUS_SMALL, p.hover); }
                ui.painter().galley(rect.center() - galley.size() / 2.0, galley, p.text);
                r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, *label));
                if r.clicked() { *current = *value; changed = true; }
            }
        });
    });
    changed
}

pub fn search_field(ui: &mut Ui, text: &mut String, hint: &str, id: egui::Id) -> Response {
    let p = pal(ui.ctx());
    egui::Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.border)).corner_radius(theme::RADIUS).inner_margin(egui::Margin::symmetric(8, 3)).show(ui, |ui| {
        ui.horizontal(|ui| {
            icon_label(ui, Icon::Search, p.faint, 13.0);
            let width = ui.available_width() - if text.is_empty() { 0.0 } else { 26.0 };
            let r = ui.add(egui::TextEdit::singleline(text).id(id).hint_text(RichText::new(hint.to_owned()).color(p.faint)).frame(egui::Frame::NONE)
                .align(egui::Align2::LEFT_CENTER).min_size(vec2(0.0, 24.0)).desired_width(width));
            if !text.is_empty() && icon_button_sized(ui, Icon::Close, "Clear", 18.0, false).clicked() { text.clear(); }
            r
        }).inner
    }).inner
}

/// Bordered single-line input with the standard height.
pub fn input(ui: &mut Ui, text: &mut String, hint: &str, width: f32) -> Response {
    let p = pal(ui.ctx());
    ui.add(egui::TextEdit::singleline(text).hint_text(RichText::new(hint.to_owned()).color(p.faint)).margin(egui::Margin::symmetric(9, 6)).desired_width(width))
}
pub fn password(ui: &mut Ui, text: &mut String, hint: &str, width: f32) -> Response {
    let p = pal(ui.ctx());
    ui.add(egui::TextEdit::singleline(text).password(true).hint_text(RichText::new(hint.to_owned()).color(p.faint)).margin(egui::Margin::symmetric(9, 6)).desired_width(width))
}

pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = pal(ui.ctx());
    egui::Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.border)).corner_radius(CornerRadius::same(10)).inner_margin(14).show(ui, add).inner
}

pub fn chip(ui: &mut Ui, text: &str, color: Color32) -> Response {
    let galley = ui.painter().layout_no_wrap(text.to_owned(), theme::ui_font(11.5), color);
    let (rect, r) = ui.allocate_exact_size(galley.size() + vec2(14.0, 6.0), Sense::hover());
    ui.painter().rect_filled(rect, 10, theme::alpha(color, 30));
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
    r
}

pub fn caption(ui: &mut Ui, text: &str) {
    let p = pal(ui.ctx());
    ui.label(theme::semibold(text.to_uppercase()).size(10.5).color(p.faint).extra_letter_spacing(0.6));
}
pub fn hint(ui: &mut Ui, text: &str) {
    let p = pal(ui.ctx());
    ui.add(egui::Label::new(RichText::new(text).size(12.0).color(p.dim)).wrap());
}
pub fn title(ui: &mut Ui, text: &str) { ui.label(theme::semibold(text).size(19.0)); }

pub fn empty_state(ui: &mut Ui, icon: Icon, heading: &str, body: &str) {
    let p: Palette = pal(ui.ctx());
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.22).clamp(12.0, 160.0));
        let (rect, _) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
        ui.painter().rect(rect, 16, p.surface, Stroke::new(1.0, p.border), StrokeKind::Inside);
        icons::paint(ui.painter(), rect.shrink(16.0), icon, p.dim);
        ui.add_space(10.0);
        ui.label(theme::semibold(heading).size(15.0));
        ui.add(egui::Label::new(RichText::new(body).color(p.dim)).wrap());
    });
}

/// Fixed-width coloured method tag used in trees, tabs and history.
pub fn paint_method(painter: &egui::Painter, rect: egui::Rect, p: &Palette, method: &str) {
    let short = match method { "DELETE" => "DEL", "OPTIONS" => "OPT", "PATCH" => "PAT", m => m };
    let mut job = egui::text::LayoutJob::default();
    let mut f = egui::TextFormat::simple(theme::mono(10.0), theme::method_color(p, method));
    f.coords.push(b"wght", 700.0);
    job.append(&short.chars().take(5).collect::<String>(), 0.0, f);
    let g = painter.layout_job(job);
    painter.galley(egui::pos2(rect.right() - g.size().x, rect.center().y - g.size().y / 2.0), g, p.text);
}

/// Label + control row for forms.
pub fn form_row<R>(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = pal(ui.ctx());
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(170.0, 30.0), Sense::hover());
        ui.painter().text(egui::pos2(rect.left(), rect.center().y), egui::Align2::LEFT_CENTER, label, theme::ui_font(13.0), p.dim);
        add(ui)
    }).inner
}

/// Right-aligned button row that only takes its own height.
pub fn right_row<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 32.0), egui::Layout::right_to_left(egui::Align::Center), add).inner
}

/// Full-width selectable list row; returns the response and the content rect.
pub fn row(ui: &mut Ui, height: f32, selected: bool) -> (egui::Rect, Response) {
    let p = pal(ui.ctx());
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click_and_drag());
    if selected { ui.painter().rect_filled(rect, theme::RADIUS_SMALL, theme::mix(p.sidebar, p.accent, 0.15)); }
    else if r.hovered() || r.context_menu_opened() { ui.painter().rect_filled(rect, theme::RADIUS_SMALL, p.hover); }
    (rect, r)
}

/// Text clipped with an ellipsis to `max_width`, vertically centred at `pos`.
pub fn paint_text(painter: &egui::Painter, pos: egui::Pos2, max_width: f32, text: &str, font: egui::FontId, color: Color32) -> f32 {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping { max_width: max_width.max(1.0), max_rows: 1, break_anywhere: true, ..Default::default() };
    let g = painter.layout_job(job);
    let w = g.size().x;
    painter.galley(egui::pos2(pos.x, pos.y - g.size().y / 2.0), g, color);
    w
}

/// Combo box with the same chevron as the rest of the app.
pub fn combo(salt: impl std::hash::Hash + std::fmt::Debug) -> egui::ComboBox<'static> {
    egui::ComboBox::from_id_salt(salt).icon(|ui, rect, visuals, _| {
        icons::paint(ui.painter(), egui::Rect::from_center_size(rect.center(), vec2(12.0, 12.0)), Icon::ChevronDown, visuals.fg_stroke.color);
    })
}
