//! gRPC: schema loading, method picker, message editor and request streaming.
use super::*;
use packet_proto::grpc::Method;

#[derive(Default)]
pub struct View {
    pub methods: Vec<Method>,
    pub loading: bool,
    pub error: Option<String>,
}

pub fn kind_text(client: bool, server: bool) -> &'static str {
    match (client, server) {
        (false, false) => "Unary",
        (true, false) => "Client streaming",
        (false, true) => "Server streaming",
        (true, true) => "Bidirectional",
    }
}

/// Lists services off the UI thread, from .proto files or server reflection.
pub fn load_methods(cx: &mut Cx) {
    let located = cx.app.located(cx.r.collection.as_deref(), &cx.r.draft);
    let scopes = cx.app.scopes_of(cx.r.collection.as_deref(), &cx.r.draft.url);
    let prepared = match cx.app.engine.prepare(&located, &scopes) {
        Ok(p) => p,
        Err(e) => return cx.page.grpc.error = Some(format!("{e:#}")),
    };
    cx.page.grpc.loading = true;
    cx.page.grpc.error = None;
    let app_settings = cx.app.engine.client.settings.clone();
    let rs = located.settings.over(&app_settings.request);
    let tab = cx.tab;
    cx.app.bg.spawn(
        async move { packet_proto::grpc::list_methods(&prepared, &rs, &app_settings).await },
        move |app, result| {
            let Some(page) = app.stream.pages.get_mut(&tab) else { return };
            page.grpc.loading = false;
            match result {
                Ok(m) => {
                    if m.is_empty() { page.grpc.error = Some("The service definition has no methods.".into()); }
                    page.grpc.methods = m;
                }
                Err(e) => page.grpc.error = Some(format!("{e:#}")),
            }
        },
    );
}

fn pick(cx: &mut Cx, full: &str, sample: &str) {
    if let Protocol::Grpc { method, message, .. } = &mut cx.r.draft.protocol {
        *method = full.into();
        if matches!(message.trim(), "" | "{}") { *message = sample.into(); }
    }
}

pub fn address(ui: &mut Ui, cx: &mut Cx) {
    let p = pal(ui.ctx());
    address_frame(ui, |ui| {
        if let Protocol::Grpc { tls, .. } = &mut cx.r.draft.protocol {
            ui.checkbox(tls, "TLS");
        }
        separator(ui);
        // The method name sits at the right end; the address takes the rest.
        let Protocol::Grpc { method, .. } = &cx.r.draft.protocol else { return };
        let label = if method.is_empty() { "Select a method" } else { method };
        let wanted = ui.painter().layout_no_wrap(format!("{label}  ▾"), theme::ui_font(13.0), p.text).size().x + 8.0;
        let host = (ui.available_width() - wanted.min(ui.available_width() * 0.6)).max(90.0);
        Field::new(Id::unique("url")).vars(cx.vars).hint("localhost:50051").bare().size(13.0).width(host).show(ui, &mut cx.r.draft.url);
        separator(ui);
        let Protocol::Grpc { method, .. } = &cx.r.draft.protocol else { return };
        let current = method.clone();
        let shown = if current.is_empty() { "Select a method".to_string() } else { current.clone() };
        let b = ui.add(egui::Button::new(RichText::new(format!("{shown}  ▾")).color(if current.is_empty() { p.faint } else { p.text })).frame(false).truncate());
        let mut chosen = None;
        egui::Popup::menu(&b).show(|ui| {
            ui.set_min_width(340.0);
            if cx.page.grpc.loading { ui.spinner(); }
            for m in &cx.page.grpc.methods {
                let text = format!("{}   {}", m.full, kind_text(m.client_streaming, m.server_streaming));
                if ui.selectable_label(m.full == current, text).clicked() { chosen = Some((m.full.clone(), m.sample.clone())); ui.close(); }
            }
            if let Some(e) = &cx.page.grpc.error { ui.label(RichText::new(e).color(p.error)); }
            if !cx.page.grpc.loading && ui.button("Load methods").clicked() { load_methods(cx); }
        });
        if let Some((full, sample)) = chosen { pick(cx, &full, &sample); }
    });
}

pub fn section(ui: &mut Ui, cx: &mut Cx, sec: Sec) {
    let p = pal(ui.ctx());
    let Protocol::Grpc { use_reflection, method, .. } = cx.r.draft.protocol.clone() else { return };
    let info = cx.page.grpc.methods.iter().find(|m| m.full == method).cloned();
    match sec {
        Sec::Define => scrolled(ui, |ui| {
            let Protocol::Grpc { use_reflection: reflect, proto_files: files, import_paths: imports, method, .. } = &mut cx.r.draft.protocol else { return };
            widgets::form_row(ui, "Source", |ui| widgets::segmented(ui, reflect, &[(true, "Server reflection"), (false, ".proto files")]));
            if !use_reflection {
                let mut remove = None;
                for (list, caption, key) in [(&*files, "Proto files", 0), (&*imports, "Import paths", 1)] {
                    widgets::caption(ui, caption);
                    for (i, f) in list.iter().enumerate() {
                        ui.horizontal(|ui| {
                            if widgets::icon_button(ui, Icon::Close, "Remove").clicked() { remove = Some((key, i)); }
                            ui.add(egui::Label::new(RichText::new(f).monospace().size(12.0)).truncate()).on_hover_text(f);
                        });
                    }
                    if list.is_empty() { widgets::hint(ui, if key == 0 { "No files added." } else { "The folder of each file is searched automatically." }); }
                }
                if let Some((key, i)) = remove { if key == 0 { files.remove(i); } else { imports.remove(i); } }
                let tab = cx.tab;
                ui.horizontal(|ui| {
                    if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Import), "Add .proto files").clicked() {
                        cx.app.bg.pick_files(move |app, picked| {
                            if let Some(r) = app.request_tab_mut(tab) && let Protocol::Grpc { proto_files, .. } = &mut r.draft.protocol {
                                for f in picked { if !proto_files.contains(&f) { proto_files.push(f); } }
                            }
                        });
                    }
                    if widgets::button(ui, widgets::Kind::Ghost, Some(Icon::Folder), "Add import path").clicked() {
                        cx.app.bg.pick_folder(move |app, dir| {
                            if let Some(r) = app.request_tab_mut(tab) && let Protocol::Grpc { import_paths, .. } = &mut r.draft.protocol { import_paths.push(dir.display().to_string()); }
                        });
                    }
                });
            }
            ui.add_space(6.0);
            widgets::form_row(ui, "Method", |ui| widgets::input(ui, method, "package.Service/Method", ui.available_width().min(340.0)));
            ui.horizontal(|ui| {
                let label = if cx.page.grpc.methods.is_empty() { "Load methods" } else { "Reload methods" };
                if cx.page.grpc.loading { ui.spinner(); } else if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Refresh), label).clicked() { load_methods(cx); }
            });
            if let Some(e) = &cx.page.grpc.error { ui.add(egui::Label::new(RichText::new(e).color(p.error)).wrap()); }
            let mut chosen = None;
            for m in &cx.page.grpc.methods {
                ui.horizontal(|ui| {
                    widgets::chip(ui, kind_text(m.client_streaming, m.server_streaming), p.info);
                    if ui.add(egui::Button::selectable(m.full == method_of(&cx.r.draft), RichText::new(&m.full).monospace().size(12.0))).clicked() { chosen = Some((m.full.clone(), m.sample.clone())); }
                });
            }
            if let Some((full, sample)) = chosen { pick(cx, &full, &sample); }
        }),
        Sec::Headers => scrolled(ui, |ui| {
            widgets::caption(ui, "Metadata");
            if let Protocol::Grpc { metadata, .. } = &mut cx.r.draft.protocol { Table::new(Id::unique(("grpc-meta", cx.tab))).vars(cx.vars).show_tight(ui, metadata); }
            widgets::hint(ui, "Keys ending in -bin take Base64 values.");
        }),
        Sec::Options => scrolled(ui, |ui| {
            option_input(ui, &mut cx.r.draft, "grpc.server_name", "Server name override", "from the address");
            option_input(ui, &mut cx.r.draft, "grpc.max_message_mb", "Largest response (MB)", "0 = no limit");
            option_check(ui, &mut cx.r.draft, "grpc.include_defaults", "Show default fields", true);
            option_input(ui, &mut cx.r.draft, "handshake_timeout_ms", "Connection timeout (ms)", "request timeout");
        }),
        _ => {
            let Protocol::Grpc { message, .. } = &cx.r.draft.protocol else { return };
            let mut message = message.clone();
            let client_streaming = info.as_ref().is_some_and(|m| m.client_streaming);
            let open = cx.page.open();
            let mut send = false;
            ui.horizontal(|ui| {
                match &info {
                    Some(m) => { widgets::chip(ui, kind_text(m.client_streaming, m.server_streaming), p.info); }
                    None if cx.page.grpc.loading => { ui.spinner(); }
                    None => if widgets::ghost(ui, "Load methods").clicked() { load_methods(cx); },
                }
            });
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // Unary and server streaming send their one message with Invoke.
                    if client_streaming || info.is_none() && open {
                        ui.add_enabled_ui(open, |ui| {
                            send = widgets::button(ui, widgets::Kind::Primary, Some(Icon::Send), "Send").clicked();
                            if widgets::secondary(ui, "End streaming").clicked() { cx.page.command(SessionCmd::EndStream); }
                        });
                    }
                    if let Some(s) = messages::saved_menu(ui, &mut cx.r.draft, "", &message) { message = s.text; }
                    if widgets::ghost(ui, "Format").clicked() { message = crate::widgets::code::format_json(&message, "  "); }
                    ui.add_enabled_ui(info.is_some(), |ui| {
                        if widgets::ghost(ui, "Example").on_hover_text("Replace with an example message").clicked() && let Some(m) = &info { message = m.sample.clone(); }
                    });
                });
            });
            if let Some(e) = &cx.page.grpc.error { ui.add(egui::Label::new(RichText::new(e).color(p.error)).wrap()); }
            Code::new(Id::unique(("grpc-msg", cx.tab)), Lang::Json).vars(cx.vars).wrap(cx.app.settings.wrap_lines).hint("{ }").show(ui, &mut message);
            if send {
                let text = cx.resolve(&message);
                cx.send("", text, None);
            }
            if let Protocol::Grpc { message: m, .. } = &mut cx.r.draft.protocol { *m = message; }
        }
    }
}

fn method_of(r: &Request) -> &str { match &r.protocol { Protocol::Grpc { method, .. } => method, _ => "" } }
