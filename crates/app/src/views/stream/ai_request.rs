//! AI request: provider and prompts on one side, the streamed conversation on the other.
use super::*;
use crate::state::Section;
use packet_proto::ai::{PROVIDERS, default_base_url};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};

const MAX_TURNS: usize = 100;

#[derive(Default)]
pub struct Turn { pub prompt: String, pub thinking: String, pub reply: String, pub usage: Vec<KeyValue>, pub done: bool, pub error: Option<String> }

#[derive(Default)]
pub struct View {
    pub turns: Vec<Turn>,
    pub follow_up: String,
    pub show_events: bool,
}

impl View {
    pub fn reset(&mut self) { self.turns.clear(); }
    /// A reply is still on its way.
    pub fn busy(&self) -> bool { self.turns.last().is_none_or(|t| !t.done) }

    pub fn on_event(&mut self, event: &SessionEvent) {
        if let SessionEvent::Sent(m) = event && m.label == "prompt" {
            self.turns.push(Turn { prompt: m.text.clone(), ..Default::default() });
            if self.turns.len() > MAX_TURNS { self.turns.remove(0); }
            return;
        }
        let Some(turn) = self.turns.last_mut() else { return };
        match event {
            SessionEvent::Received(m) => match m.label.as_str() {
                "delta" => turn.reply.push_str(&m.text),
                "thinking" => turn.thinking.push_str(&m.text),
                "message" => {
                    turn.reply = m.text.clone();
                    turn.usage = m.meta.clone();
                    turn.done = true;
                }
                _ => {}
            },
            SessionEvent::Error(e) if !turn.done => { turn.error = Some(e.clone()); turn.done = true; }
            SessionEvent::Closed { .. } => turn.done = true,
            _ => {}
        }
    }
}

pub fn address(ui: &mut Ui, cx: &mut Cx) {
    let default_provider = cx.app.settings.ai_provider.clone();
    address_frame(ui, |ui| {
        let Protocol::Ai { provider, model, .. } = &mut cx.r.draft.protocol else { return };
        if provider.is_empty() { *provider = default_provider; }
        crate::widgets::combo("ai-provider").width(130.0).selected_text(provider.clone()).show_ui(ui, |ui| {
            for (name, _) in PROVIDERS { ui.selectable_value(provider, name.to_string(), name); }
        });
        separator(ui);
        let width = (ui.available_width() * 0.4).clamp(80.0, 240.0);
        Field::new(Id::unique(("ai-model", cx.tab))).vars(cx.vars).hint("Model").bare().size(13.0).width(width).show(ui, model);
        separator(ui);
        let hint = default_base_url(provider).unwrap_or("Base URL (required for this provider)");
        let width = (ui.available_width() - 4.0).max(80.0);
        Field::new(Id::unique("url")).vars(cx.vars).hint(hint).bare().size(13.0).width(width).show(ui, &mut cx.r.draft.url);
    });
}

fn key_status(ui: &mut Ui, cx: &mut Cx, provider: &str) {
    let p = pal(ui.ctx());
    ui.horizontal_wrapped(|ui| {
        if cx.app.engine.api_key(provider).is_some() {
            widgets::chip(ui, "API key from vault", p.success);
        } else {
            let locked = cx.app.engine.vault.lock().is_none();
            let text = if locked { format!("Unlock the vault to use the secret ai:{provider}") } else { format!("No secret named ai:{provider} in the vault") };
            ui.label(RichText::new(text).size(12.0).color(p.warn));
            if widgets::ghost(ui, "Open vault").clicked() { cx.app.section = Section::Vault; }
        }
    });
}

fn optional_number<T: egui::emath::Numeric>(ui: &mut Ui, label: &str, value: &mut Option<T>, default: T, range: std::ops::RangeInclusive<f64>, speed: f64) {
    widgets::form_row(ui, label, |ui| {
        let mut on = value.is_some();
        if ui.checkbox(&mut on, "").changed() { *value = on.then_some(default); }
        match value {
            Some(v) => { ui.add(egui::DragValue::new(v).range(range).speed(speed)); }
            None => { ui.label(RichText::new("provider default").size(12.0).color(pal(ui.ctx()).faint)); }
        }
    });
}

fn option_number(ui: &mut Ui, r: &mut Request, key: &str, label: &str, default: f64, range: std::ops::RangeInclusive<f64>, speed: f64) {
    let mut v: Option<f64> = opt(r, key).parse().ok();
    let before = v;
    optional_number(ui, label, &mut v, default, range, speed);
    if v != before { set_opt(r, key, &v.map(|x| x.to_string()).unwrap_or_default()); }
}

pub fn section(ui: &mut Ui, cx: &mut Cx, sec: Sec) {
    let Protocol::Ai { provider, model, mut system, mut prompt, mut temperature, mut max_tokens } = cx.r.draft.protocol.clone() else { return };
    if sec == Sec::Options {
        scrolled(ui, |ui| {
            optional_number(ui, "Temperature", &mut temperature, 0.7, 0.0..=2.0, 0.01);
            optional_number(ui, "Max output tokens", &mut max_tokens, 1024, 1.0..=1_000_000.0, 16.0);
            option_number(ui, &mut cx.r.draft, "ai.top_p", "Top P", 0.9, 0.0..=1.0, 0.01);
            option_number(ui, &mut cx.r.draft, "ai.top_k", "Top K", 40.0, 1.0..=1000.0, 1.0);
            option_number(ui, &mut cx.r.draft, "ai.seed", "Seed", 1.0, 0.0..=1e12, 1.0);
            option_check(ui, &mut cx.r.draft, "ai.stream", "Stream the reply", true);
            option_check(ui, &mut cx.r.draft, "ai.json", "Ask for JSON", false);
            widgets::hint(ui, "Parameters a provider does not accept are not sent; the Events view says which.");
        });
    } else {
        scrolled(ui, |ui| {
            key_status(ui, cx, &provider);
            ui.add_space(4.0);
            widgets::caption(ui, "System prompt");
            Code::new(Id::unique(("ai-system", cx.tab)), Lang::Markdown).vars(cx.vars).height((ui.available_height() * 0.2).clamp(46.0, 110.0)).hint("Optional instructions for the model").show(ui, &mut system);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                widgets::caption(ui, "User prompt");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(s) = messages::saved_menu(ui, &mut cx.r.draft, "", &prompt) { prompt = s.text; }
                });
            });
            let height = ui.available_height().max(140.0);
            Code::new(Id::unique(("ai-prompt", cx.tab)), Lang::Markdown).vars(cx.vars).height(height).hint("Ask something").show(ui, &mut prompt);
        });
    }
    cx.r.draft.protocol = Protocol::Ai { provider, model, system, prompt, temperature, max_tokens };
}

fn markdown(ui: &mut Ui, text: &str) {
    thread_local!(static CACHE: std::cell::RefCell<CommonMarkCache> = Default::default());
    CACHE.with_borrow_mut(|c| { CommonMarkViewer::new().show(ui, c, text); });
}

fn turn_view(ui: &mut Ui, cx: &mut Cx, i: usize) {
    let p = pal(ui.ctx());
    let turn = &cx.page.ai.turns[i];
    widgets::card(ui, |ui| {
        ui.set_min_width(ui.available_width());
        widgets::caption(ui, "You");
        ui.add(egui::Label::new(&turn.prompt).wrap().selectable(true));
    });
    if !turn.thinking.is_empty() {
        egui::CollapsingHeader::new(RichText::new("Thinking").color(p.dim)).id_salt(("thinking", i)).show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(&turn.thinking).size(12.0).color(p.dim)).wrap().selectable(true));
        });
    }
    if !turn.reply.is_empty() { ui.push_id(("reply", i), |ui| markdown(ui, &turn.reply)); }
    if !turn.done {
        ui.horizontal(|ui| { ui.spinner(); ui.label(RichText::new("Generating…").size(12.0).color(p.faint)); });
    }
    if let Some(e) = &turn.error { ui.add(egui::Label::new(RichText::new(e).color(p.error)).wrap().selectable(true)); }
    if turn.done && !turn.reply.is_empty() {
        let mut copy = false;
        ui.horizontal_wrapped(|ui| {
            for (key, label) in [("input_tokens", "input"), ("output_tokens", "output")] {
                if let Some(v) = turn.usage.iter().find(|m| m.key == key) { widgets::chip(ui, &format!("{} {label} tokens", v.value), p.info); }
            }
            if let Some(v) = turn.usage.iter().find(|m| m.key == "stop_reason") { widgets::chip(ui, &v.value, p.dim); }
            copy = widgets::button(ui, widgets::Kind::Ghost, Some(Icon::Copy), "Copy reply").clicked();
        });
        if copy { ui.ctx().copy_text(turn.reply.clone()); cx.app.toasts.info("Reply copied"); }
    }
    ui.add_space(8.0);
}

pub fn output(ui: &mut Ui, cx: &mut Cx) {
    let mut events = cx.page.ai.show_events;
    widgets::segmented(ui, &mut events, &[(false, "Conversation"), (true, "Events")]);
    cx.page.ai.show_events = events;
    if events {
        return messages::show(ui, cx.app, &mut cx.page.log, Id::unique(("timeline", cx.tab)), ("No events yet", "Send a prompt to see the raw stream."));
    }
    if cx.page.ai.turns.is_empty() {
        let body = cx.page.error.clone().unwrap_or_else(|| "Write a prompt and press Send. The reply streams in here, rendered as Markdown.".into());
        return widgets::empty_state(ui, Icon::Ai, "No reply yet", &body);
    }
    if cx.page.live() {
        egui::Panel::bottom(Id::unique(("follow-up", cx.tab))).frame(Frame::new().inner_margin(Margin { left: 0, right: 0, top: 6, bottom: 0 })).show_separator_line(false).show(ui, |ui| {
            ui.horizontal(|ui| {
                let r = widgets::input(ui, &mut cx.page.ai.follow_up, "Follow-up message", (ui.available_width() - 90.0).max(120.0));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (widgets::button(ui, widgets::Kind::Primary, Some(Icon::Send), "Send").clicked() || enter) && !cx.page.ai.follow_up.trim().is_empty() {
                    let text = std::mem::take(&mut cx.page.ai.follow_up);
                    let text = cx.resolve(&text);
                    cx.send("", text, None);
                }
            });
        });
    }
    egui::ScrollArea::vertical().id_salt(("conversation", cx.tab)).stick_to_bottom(true).auto_shrink(false).show(ui, |ui| {
        ui.add_space(4.0);
        for i in 0..cx.page.ai.turns.len() { turn_view(ui, cx, i); }
    });
}
