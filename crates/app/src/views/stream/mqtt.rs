//! MQTT: publish, topic subscriptions, connection, last will and MQTT 5 properties.
use super::*;

fn qos_picker(ui: &mut Ui, id: impl egui::AsIdSalt, qos: &mut u8) {
    crate::widgets::combo(id).width(70.0).selected_text(format!("QoS {qos}")).show_ui(ui, |ui| {
        for q in 0..3u8 { ui.selectable_value(qos, q, format!("QoS {q}")); }
    });
}

pub fn address(ui: &mut Ui, cx: &mut Cx) {
    address_frame(ui, |ui| {
        if let Protocol::Mqtt { version, .. } = &mut cx.r.draft.protocol {
            crate::widgets::combo("mqtt-version").width(80.0).selected_text(if matches!(version, 3 | 4) { "3.1.1" } else { "5.0" }).show_ui(ui, |ui| {
                ui.selectable_value(version, 5, "5.0");
                ui.selectable_value(version, 4, "3.1.1");
            });
        }
        separator(ui);
        url_field(ui, cx, "mqtt://host:1883, mqtts://, ws://, wss://");
    });
}

pub fn section(ui: &mut Ui, cx: &mut Cx, sec: Sec) {
    let Protocol::Mqtt { version, mut client_id, mut username, mut password, mut keep_alive_s, mut clean, mut topics, mut publish_topic, mut message, mut qos, mut retain } = cx.r.draft.protocol.clone() else { return };
    let v5 = !matches!(version, 3 | 4);
    match sec {
        Sec::Listen => scrolled(ui, |ui| {
            widgets::hint(ui, "Subscriptions. Wildcards + and # are allowed. Ticked topics are subscribed, also while connected.");
            let before: Vec<(String, u8)> = topics.iter().filter(|t| t.subscribed && !t.topic.is_empty()).map(|t| (t.topic.clone(), t.qos)).collect();
            let mut remove = None;
            let mut editing = false;
            for (i, t) in topics.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut t.subscribed, "");
                    editing |= widgets::input(ui, &mut t.topic, "sensors/+/temperature", (ui.available_width() - 130.0).clamp(120.0, 360.0)).has_focus();
                    qos_picker(ui, ("topic-qos", i), &mut t.qos);
                    if widgets::icon_button(ui, Icon::Trash, "Remove topic").clicked() { remove = Some(i); }
                });
            }
            if let Some(i) = remove { topics.remove(i); }
            if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Plus), "Add topic").clicked() { topics.push(MqttTopic { topic: String::new(), qos: 0, subscribed: true }); }
            // A half-typed topic must not be subscribed, so changes apply once the field is left.
            let key = Id::unique(("mqtt-subs", cx.tab));
            let applied: Vec<(String, u8)> = if cx.page.open() { ui.data(|d| d.get_temp(key)).unwrap_or_else(|| before.clone()) } else { before.clone() };
            let mut now: Vec<(String, u8)> = topics.iter().filter(|t| t.subscribed && !t.topic.is_empty()).map(|t| (t.topic.clone(), t.qos)).collect();
            if !editing && cx.page.open() && now != applied {
                for (t, q) in now.iter().filter(|n| !applied.contains(n)) { cx.page.command(SessionCmd::Subscribe { topic: t.clone(), qos: *q }); }
                for (t, _) in applied.iter().filter(|a| !now.iter().any(|n| n.0 == a.0)) { cx.page.command(SessionCmd::Unsubscribe { topic: t.clone() }); }
            } else if editing {
                now = applied;
            }
            ui.data_mut(|d| d.insert_temp(key, now));
        }),
        Sec::Options => scrolled(ui, |ui| {
            widgets::caption(ui, "Connection");
            widgets::form_row(ui, "Client ID", |ui| widgets::input(ui, &mut client_id, "random", 260.0));
            widgets::form_row(ui, "Username", |ui| widgets::input(ui, &mut username, "", 260.0));
            widgets::form_row(ui, "Password", |ui| widgets::password(ui, &mut password, "{{variable}} or text", 260.0));
            widgets::form_row(ui, "Keep alive (s)", |ui| ui.add(egui::DragValue::new(&mut keep_alive_s)));
            widgets::form_row(ui, if v5 { "Clean start" } else { "Clean session" }, |ui| ui.checkbox(&mut clean, ""));
            transport_options(ui, &mut cx.r.draft);
            ui.add_space(6.0);
            widgets::caption(ui, "Last will");
            option_input(ui, &mut cx.r.draft, "mqtt.will.topic", "Topic", "none");
            option_input(ui, &mut cx.r.draft, "mqtt.will.payload", "Payload", "");
            option_choice(ui, &mut cx.r.draft, "mqtt.will.qos", "QoS", &[("0", "0"), ("1", "1"), ("2", "2")]);
            option_check(ui, &mut cx.r.draft, "mqtt.will.retain", "Retain", false);
            ui.add_space(6.0);
            widgets::caption(ui, "MQTT 5 properties");
            if !v5 { widgets::hint(ui, "These need MQTT 5. Leave them empty for 3.1.1."); }
            option_input(ui, &mut cx.r.draft, "mqtt.session_expiry", "Session expiry (s)", "");
            option_input(ui, &mut cx.r.draft, "mqtt.content_type", "Content type", "");
            option_input(ui, &mut cx.r.draft, "mqtt.response_topic", "Response topic", "");
            option_input(ui, &mut cx.r.draft, "mqtt.message_expiry", "Message expiry (s)", "");
            option_choice(ui, &mut cx.r.draft, "mqtt.payload_format", "Payload format", &[("", "Unspecified"), ("0", "Bytes"), ("1", "UTF-8 text")]);
            option_input(ui, &mut cx.r.draft, "mqtt.user_properties", "User properties (JSON)", "{\"key\": \"value\"}");
        }),
        _ => {
            let open = cx.page.open();
            ui.horizontal(|ui| {
                Field::new(Id::unique(("mqtt-topic", cx.tab))).vars(cx.vars).hint("Publish topic").width((ui.available_width() - 170.0).max(120.0)).show(ui, &mut publish_topic);
                qos_picker(ui, "publish-qos", &mut qos);
                ui.checkbox(&mut retain, "Retain");
            });
            let publish = composer(ui, cx, &mut message, "Publish", open);
            if publish {
                match Format::of(&cx.r.draft).decode(&cx.resolve(&message)) {
                    Ok(binary) => {
                        let (topic, text) = (cx.resolve(&publish_topic), cx.resolve(&message));
                        if topic.is_empty() { cx.app.toasts.error("Enter a publish topic first"); } else { cx.send(topic, text, binary); }
                    }
                    Err(e) => cx.app.toasts.error(format!("{e:#}")),
                }
            }
        }
    }
    cx.r.draft.protocol = Protocol::Mqtt { version, client_id, username, password, keep_alive_s, clean, topics, publish_topic, message, qos, retain };
}
