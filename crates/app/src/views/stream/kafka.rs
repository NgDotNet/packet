//! Kafka producer and consumer.
use super::*;

pub fn address(ui: &mut Ui, cx: &mut Cx) {
    address_frame(ui, |ui| {
        let Protocol::Kafka { brokers, .. } = &mut cx.r.draft.protocol else { return };
        ui.label(RichText::new("Brokers").size(12.0).color(pal(ui.ctx()).dim));
        separator(ui);
        let width = (ui.available_width() - 4.0).max(100.0);
        Field::new(Id::unique("url")).vars(cx.vars).hint("host:9092, host:9092").bare().size(13.0).width(width).show(ui, brokers);
    });
}

pub fn section(ui: &mut Ui, cx: &mut Cx, sec: Sec) {
    let Protocol::Kafka { brokers, mut topic, mut group, mut key, mut message, mut partition } = cx.r.draft.protocol.clone() else { return };
    match sec {
        Sec::Listen => scrolled(ui, |ui| {
            widgets::form_row(ui, "Topic", |ui| widgets::input(ui, &mut topic, "orders", 260.0));
            option_choice(ui, &mut cx.r.draft, "kafka.mode", "Mode", &[("both", "Consume and produce"), ("consumer", "Consumer"), ("producer", "Producer")]);
            option_choice(ui, &mut cx.r.draft, "kafka.auto.offset.reset", "Start from", &[("latest", "Latest"), ("earliest", "Earliest")]);
            widgets::form_row(ui, "Partition", |ui| partition_picker(ui, &mut partition));
            widgets::form_row(ui, "Group", |ui| widgets::input(ui, &mut group, "not used", 260.0));
            widgets::hint(ui, "Partitions are read directly: consumer groups are not supported and no offsets are committed.");
            ui.add_space(8.0);
            widgets::caption(ui, "While connected");
            let id = Id::unique(("kafka-extra", cx.tab));
            let mut extra: String = ui.data(|d| d.get_temp(id)).unwrap_or_default();
            let open = cx.page.open();
            ui.horizontal(|ui| {
                widgets::input(ui, &mut extra, "Another topic", 220.0);
                ui.add_enabled_ui(open && !extra.is_empty(), |ui| {
                    if widgets::secondary(ui, "Start consuming").clicked() { cx.page.command(SessionCmd::Subscribe { topic: extra.clone(), qos: 0 }); }
                    if widgets::ghost(ui, "Stop").clicked() { cx.page.command(SessionCmd::Unsubscribe { topic: extra.clone() }); }
                });
            });
            ui.data_mut(|d| d.insert_temp(id, extra));
        }),
        Sec::Options => scrolled(ui, |ui| {
            option_choice(ui, &mut cx.r.draft, "kafka.security.protocol", "Security protocol", &[("", "From broker address"), ("plaintext", "PLAINTEXT"), ("ssl", "SSL"), ("sasl_plaintext", "SASL_PLAINTEXT"), ("sasl_ssl", "SASL_SSL")]);
            option_choice(ui, &mut cx.r.draft, "kafka.sasl.mechanism", "SASL mechanism", &[("plain", "PLAIN"), ("scram-sha-256", "SCRAM-SHA-256"), ("scram-sha-512", "SCRAM-SHA-512")]);
            option_choice(ui, &mut cx.r.draft, "kafka.compression.type", "Compression", &[("none", "None"), ("gzip", "gzip"), ("snappy", "Snappy"), ("lz4", "LZ4"), ("zstd", "Zstandard")]);
            option_input(ui, &mut cx.r.draft, "handshake_timeout_ms", "Request timeout (ms)", "15000");
            widgets::hint(ui, "SASL credentials come from the Authorization tab: Basic auth, or a Bearer token for OAUTHBEARER. Records are always acknowledged by all in-sync replicas.");
        }),
        _ => {
            let open = cx.page.open();
            ui.horizontal(|ui| {
                let w = ((ui.available_width() - 150.0) / 2.0).clamp(90.0, 260.0);
                widgets::input(ui, &mut topic, "Topic", w);
                Field::new(Id::unique(("kafka-key", cx.tab))).vars(cx.vars).hint("Key").width(w).show(ui, &mut key);
                partition_picker(ui, &mut partition);
            });
            if composer(ui, cx, &mut message, "Produce", open) {
                let text = cx.resolve(&message);
                match Format::of(&cx.r.draft).decode(&text) {
                    Ok(binary) => cx.send(topic.clone(), text, binary),
                    Err(e) => cx.app.toasts.error(format!("{e:#}")),
                }
            }
        }
    }
    cx.r.draft.protocol = Protocol::Kafka { brokers, topic, group, key, message, partition };
}

fn partition_picker(ui: &mut Ui, partition: &mut Option<i32>) {
    let mut fixed = partition.is_some();
    if ui.checkbox(&mut fixed, "Partition").changed() { *partition = fixed.then_some(0); }
    if let Some(p) = partition { ui.add(egui::DragValue::new(p).range(0..=i32::MAX)); }
}
