//! AI page layout.
use super::{AppState, Entry, Preview, Quick, base_url, clear, decide, destination, quick, reset_session, send, stop};
use crate::{theme::{self, pal}, views::{git::diff_view, vault}, widgets::{self, Icon, Kind}};
use packet_core::{Item, vault::Secret};
use packet_proto::ai::{PROVIDERS, default_base_url};
use eframe::egui::{self, Frame, Margin, RichText, Stroke, Ui};

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    ui.horizontal(|ui| {
        widgets::title(ui, "AI");
        ui.add_space(8.0);
        let mut chat_only = app.ai.chat_only;
        ui.add_enabled_ui(!app.ai.busy(), |ui| widgets::segmented(ui, &mut chat_only, &[(false, "Assistant with tools"), (true, "Streaming chat")]));
        if chat_only != app.ai.chat_only { app.ai.chat_only = chat_only; reset_session(app); }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !app.ai.entries.is_empty() && widgets::button(ui, Kind::Ghost, Some(Icon::Trash), "Clear").clicked() { clear(app); }
        });
    });
    ui.add_space(8.0);
    let width = if ui.available_width() < 1000.0 { 240.0 } else { 290.0 };
    egui::Panel::left("ai-config").resizable(true).default_size(width).size_range(220.0..=420.0).frame(Frame::new().inner_margin(Margin { left: 0, right: 12, top: 0, bottom: 0 })).show(ui, |ui| {
        ui.take_available_space();
        egui::ScrollArea::vertical().id_salt("ai-config").auto_shrink(false).show(ui, |ui| config(ui, app));
    });
    egui::CentralPanel::default().frame(Frame::new().inner_margin(Margin { left: 12, right: 0, top: 0, bottom: 0 })).show(ui, |ui| {
        egui::Panel::bottom("ai-input").frame(Frame::new().inner_margin(Margin { left: 0, right: 0, top: 8, bottom: 0 })).show_separator_line(false).show(ui, |ui| input(ui, app));
        egui::CentralPanel::default().frame(Frame::new()).show(ui, |ui| transcript(ui, app));
    });
}

fn config(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    let mut changed = false;
    widgets::caption(ui, "Provider");
    crate::widgets::combo("provider").selected_text(&app.settings.ai_provider).width(ui.available_width() - 8.0).show_ui(ui, |ui| {
        for (name, _) in PROVIDERS { changed |= ui.selectable_value(&mut app.settings.ai_provider, name.to_string(), name).changed(); }
    });
    widgets::caption(ui, "Model");
    changed |= widgets::input(ui, &mut app.settings.ai_model, "model name", f32::INFINITY).lost_focus();
    widgets::caption(ui, "Base URL");
    let provider = app.settings.ai_provider.clone();
    let mut base = base_url(app);
    let r = widgets::input(ui, &mut base, default_base_url(&provider).unwrap_or("https://host/v1"), f32::INFINITY);
    if r.changed() {
        if base.is_empty() { app.settings.ai_endpoints.shift_remove(&provider); } else { app.settings.ai_endpoints.insert(provider.clone(), base); }
    }
    changed |= r.lost_focus();
    if changed { app.settings_changed(); reset_session(app); }

    ui.add_space(10.0);
    widgets::caption(ui, "API key");
    let name = format!("ai:{provider}");
    let unlocked = app.engine.vault.lock().is_some();
    let stored = app.engine.api_key(&provider).is_some();
    if !unlocked {
        widgets::hint(ui, "Keys are kept in the vault. Unlock it to use or add one. A local model server may not need a key.");
        if widgets::button(ui, Kind::Secondary, Some(Icon::Lock), "Open vault").clicked() { vault::open(app); }
    } else {
        widgets::chip(ui, if stored { "Key stored in vault" } else { "No key yet" }, if stored { p.success } else { p.warn });
        widgets::password(ui, &mut app.ai.key_input, if stored { "Replace key" } else { "Paste key" }, f32::INFINITY);
        if !app.ai.key_input.trim().is_empty() && widgets::button(ui, Kind::Primary, Some(Icon::Save), "Save to vault").clicked() {
            let value = std::mem::take(&mut app.ai.key_input).trim().to_owned();
            save_key(app, &name, value);
        }
    }

    ui.add_space(14.0);
    widgets::caption(ui, "Quick actions");
    let selected = app.ai.target.as_ref().and_then(|(c, r)| app.collection(c)?.find(r).map(|i| i.name().to_owned()));
    if selected.is_none() {
        // Default to the request open in the editor.
        app.ai.target = app.active_tab().and_then(|t| match &t.kind {
            crate::state::TabKind::Request(r) => Some((r.collection.clone()?, r.saved.as_ref()?.id.clone())),
            _ => None,
        });
    }
    crate::widgets::combo("target").selected_text(selected.unwrap_or_else(|| "Choose a request".into())).width(ui.available_width() - 8.0).truncate().show_ui(ui, |ui| {
        for c in &app.ws.collections {
            ui.label(RichText::new(&c.name).size(11.0).color(p.faint));
            c.walk(&mut |_, i| if let Item::Request(r) = i {
                ui.selectable_value(&mut app.ai.target, Some((c.id.clone(), r.id.clone())), format!("{}  {}", r.method, r.name));
            });
        }
    });
    ui.add_enabled_ui(!app.ai.busy() && app.ai.target.is_some(), |ui| {
        for (label, icon, action) in [("Write tests", Icon::Check, Quick::Tests), ("Explain response", Icon::Search, Quick::Explain), ("Document this", Icon::Spec, Quick::Document)] {
            if widgets::button(ui, Kind::Secondary, Some(icon), label).clicked() { quick(app, action); }
        }
    });
    ui.add_space(14.0);
    widgets::hint(ui, &format!("Messages and attached request data go to {}. Secret variables, vault values and credential-like strings are removed from what you attach.", destination(app)));
}

fn save_key(app: &mut AppState, name: &str, value: String) {
    let result = {
        let mut guard = app.engine.vault.lock();
        let Some(v) = guard.as_mut() else { return };
        match v.secrets.iter_mut().find(|s| s.name == name) {
            Some(s) => { s.value = value; s.enabled = true; }
            None => v.secrets.push(Secret { name: name.into(), value, domains: vec![], enabled: true }),
        }
        v.save()
    };
    match result {
        Ok(()) => { app.toasts.success("Key saved to the vault"); reset_session(app); }
        Err(e) => app.toasts.error(format!("Key not saved: {e:#}")),
    }
}

fn input(ui: &mut Ui, app: &mut AppState) {
    let submit = egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::Enter);
    let mut go = false;
    ui.horizontal(|ui| {
        let w = ui.available_width() - 96.0;
        let r = ui.add(egui::TextEdit::multiline(&mut app.ai.input).hint_text("Ask about your APIs…  (Shift+Enter for a new line)").desired_rows(2).desired_width(w)
            .return_key(egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter)));
        go = r.has_focus() && ui.input_mut(|i| i.consume_shortcut(&submit));
        if app.ai.busy() {
            if widgets::button(ui, Kind::Danger, Some(Icon::Stop), "Stop").clicked() { stop(app); }
        } else {
            go |= widgets::button(ui, Kind::Primary, Some(Icon::Send), "Send").clicked();
        }
    });
    if go && !app.ai.busy() && !app.ai.input.trim().is_empty() {
        let text = std::mem::take(&mut app.ai.input).trim().to_owned();
        send(app, text.clone(), text);
    }
}

fn transcript(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    if app.ai.entries.is_empty() {
        let body = if app.ai.chat_only { "Ask anything about your APIs. Replies stream in as they are written; nothing in the workspace can be changed." } else { "It can read your collections, write tests and docs, and send requests. Anything that sends traffic or changes data waits for your approval." };
        widgets::empty_state(ui, Icon::Ai, "Your own AI, your own key", body);
        return;
    }
    let mut decision = None;
    egui::ScrollArea::vertical().id_salt("transcript").auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
        let cache = &mut app.ai.cache;
        for (i, e) in app.ai.entries.iter().enumerate() {
            ui.push_id(i, |ui| match e {
                Entry::User { label, sent } => {
                    Frame::new().fill(theme::mix(p.bg, p.accent, 0.10)).corner_radius(10).inner_margin(10).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add(egui::Label::new(label).wrap().selectable(true));
                        if label != sent {
                            egui::CollapsingHeader::new(RichText::new("What was sent").size(11.0).color(p.dim)).show(ui, |ui| {
                                egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| ui.add(egui::Label::new(RichText::new(sent).monospace().size(11.0)).wrap().selectable(true)));
                            });
                        }
                    });
                }
                Entry::Assistant(t) => { egui_commonmark::CommonMarkViewer::new().show(ui, cache, t); }
                Entry::Tool { name, summary } => {
                    ui.horizontal(|ui| {
                        widgets::icon_label(ui, Icon::Console, p.faint, 13.0);
                        ui.label(RichText::new(name).monospace().size(11.5).color(p.dim));
                        ui.add(egui::Label::new(RichText::new(summary).size(11.5).color(p.faint)).truncate());
                    });
                }
                Entry::Approval { tool, args, reply, approved, preview } => {
                    let pending = reply.is_some();
                    let edge = if pending { p.warn } else { p.border };
                    Frame::new().fill(p.surface).stroke(Stroke::new(1.0, edge)).corner_radius(10).inner_margin(12).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(theme::semibold(title(tool)).size(14.0));
                            match approved {
                                Some(true) => { widgets::chip(ui, "approved", p.success); }
                                Some(false) => { widgets::chip(ui, "declined", p.error); }
                                None => { widgets::chip(ui, "waiting for you", p.warn); }
                            }
                        });
                        match preview {
                            None => { ui.spinner(); }
                            Some(Preview::Diff(d)) => { ui.allocate_ui(egui::vec2(ui.available_width(), 0.0), |ui| { ui.set_max_height(260.0); diff_view(ui, "approval-diff", d); }); }
                            Some(Preview::Facts(f)) => {
                                for (k, v) in f {
                                    widgets::caption(ui, k);
                                    egui::ScrollArea::vertical().id_salt(k).max_height(140.0).show(ui, |ui| ui.add(egui::Label::new(RichText::new(v).monospace().size(11.5)).wrap().selectable(true)));
                                }
                            }
                        }
                        egui::CollapsingHeader::new(RichText::new("Raw arguments").size(11.0).color(p.dim)).show(ui, |ui| {
                            ui.add(egui::Label::new(RichText::new(serde_json::to_string_pretty(args).unwrap_or_default()).monospace().size(11.0)).wrap().selectable(true));
                        });
                        if pending {
                            ui.horizontal(|ui| {
                                if widgets::button(ui, Kind::Primary, Some(Icon::Check), "Approve").clicked() { decision = Some((i, true)); }
                                if widgets::button(ui, Kind::Secondary, Some(Icon::Close), "Decline").clicked() { decision = Some((i, false)); }
                            });
                        }
                    });
                }
                Entry::Applied(t) => { ui.horizontal(|ui| { widgets::icon_label(ui, Icon::Check, p.success, 13.0); ui.label(RichText::new(t).color(p.success)); }); }
                Entry::Error(t) => {
                    Frame::new().fill(theme::alpha(p.error, 22)).corner_radius(10).inner_margin(10).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add(egui::Label::new(RichText::new(t).color(p.error)).wrap().selectable(true));
                    });
                }
            });
            ui.add_space(6.0);
        }
        if app.ai.busy() && !matches!(app.ai.entries.last(), Some(Entry::Approval { reply: Some(_), .. })) { ui.spinner(); }
    });
    if let Some((i, yes)) = decision { decide(app, i, yes); }
}

fn title(tool: &str) -> &str {
    match tool {
        "create_request" => "Create a request",
        "edit_request" => "Edit a request",
        "set_variable" => "Change a variable",
        "send_request" => "Send a request",
        "run_collection" => "Run a collection",
        other => other,
    }
}
