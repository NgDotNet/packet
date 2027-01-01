use super::{Kind, button};
use crate::{state::AppState, theme::{self, pal}};
use eframe::egui::{self, RichText};

pub type Callback = Box<dyn FnOnce(&mut AppState)>;

pub struct Confirm {
    pub title: String,
    pub body: String,
    pub ok: String,
    pub danger: bool,
    pub on_ok: Callback,
    /// Optional third choice, e.g. "Discard".
    pub alt: Option<(String, Callback)>,
}

impl Confirm {
    pub fn new(title: impl Into<String>, body: impl Into<String>, ok: impl Into<String>, on_ok: impl FnOnce(&mut AppState) + 'static) -> Self {
        Self { title: title.into(), body: body.into(), ok: ok.into(), danger: false, on_ok: Box::new(on_ok), alt: None }
    }
    pub fn danger(mut self) -> Self { self.danger = true; self }
    pub fn alt(mut self, label: impl Into<String>, f: impl FnOnce(&mut AppState) + 'static) -> Self { self.alt = Some((label.into(), Box::new(f))); self }
}

pub fn show(ctx: &egui::Context, app: &mut AppState) {
    let Some(c) = &app.confirm else { return };
    let p = pal(ctx);
    let (mut ok, mut alt, mut cancel) = (false, false, false);
    let modal = egui::Modal::new(egui::Id::unique("confirm")).frame(crate::views::dialogs::frame(ctx)).show(ctx, |ui| {
        ui.set_width(380.0);
        ui.label(theme::semibold(&c.title).size(16.0));
        ui.add_space(6.0);
        ui.add(egui::Label::new(RichText::new(&c.body).color(p.dim)).wrap());
        ui.add_space(16.0);
        super::right_row(ui, |ui| {
            ok = button(ui, if c.danger { Kind::Danger } else { Kind::Primary }, None, &c.ok).clicked();
            if let Some((l, _)) = &c.alt { alt = button(ui, Kind::Secondary, None, l).clicked(); }
            cancel = button(ui, Kind::Ghost, None, "Cancel").clicked();
        });
        ok |= ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    });
    if ok || alt || cancel || modal.should_close() {
        let c = app.confirm.take().unwrap();
        if ok { (c.on_ok)(app) } else if alt && let Some((_, f)) = c.alt { f(app) }
    }
}
