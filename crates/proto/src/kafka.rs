//! Kafka produce/consume over rskafka (no consumer groups; partitions are read directly).
//!
//! `Request::headers` become record headers. Options come from `Request::options` as `kafka.<name>`,
//! else from `Request::params`:
//! `mode` (producer | consumer | both, default both), `security.protocol` (plaintext | ssl |
//! sasl_plaintext | sasl_ssl), `sasl.mechanism` (plain | scram-sha-256 | scram-sha-512 |
//! oauthbearer), `compression.type` (none | gzip | snappy | lz4 | zstd) and
//! `auto.offset.reset` (latest | earliest) and `acks` (always all in practice). Basic auth gives SASL credentials, Bearer a token.
use crate::common::{self, Ctx, msg, payload};
use crate::ws::closed_by_user;
use anyhow::{Context, anyhow, bail};
use packet_core::*;
use rskafka::BackoffConfig;
use rskafka::client::partition::{Compression, OffsetAt, PartitionClient, UnknownTopicHandling};
use rskafka::client::{Client, ClientBuilder, Credentials, OauthBearerCredentials, SaslConfig};
use rskafka::record::{Record, RecordAndOffset};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinSet;

const DEFAULT_DEADLINE: Duration = Duration::from_secs(15);

#[derive(Debug)]
struct Config {
    brokers: Vec<String>,
    tls: bool,
    sasl: Option<(String, String, String)>,
    compression: Compression,
    earliest: bool,
    consume: bool,
    weak_acks: bool,
}

/// `options["kafka.<name>"]`, falling back to the param of the same name.
fn param<'a>(req: &'a Request, name: &str) -> Option<&'a str> {
    if let Some(v) = common::option(req, &format!("kafka.{name}")) { return Some(v); }
    req.params.iter().find(|p| p.enabled && p.key.eq_ignore_ascii_case(name)).map(|p| p.value.trim()).filter(|v| !v.is_empty())
}

fn config(req: &Request, brokers: &str) -> anyhow::Result<Config> {
    let lower = |n: &str| param(req, n).map(str::to_ascii_lowercase);
    let mut tls = false;
    let mut list = vec![];
    let source = if brokers.trim().is_empty() { &req.url } else { brokers };
    for b in source.split(',').map(str::trim).filter(|b| !b.is_empty()) {
        let (scheme, rest) = b.split_once("://").unwrap_or(("", b));
        tls |= matches!(scheme.to_ascii_lowercase().as_str(), "ssl" | "sasl_ssl" | "kafkas");
        let rest = rest.trim_end_matches('/');
        // A bare host or bracketed IPv6 literal gets the default port.
        let has_port = rest.rsplit_once(':').is_some_and(|(h, p)| p.parse::<u16>().is_ok() && (!h.contains(':') || h.ends_with(']')));
        list.push(if has_port { rest.to_string() } else { format!("{rest}:9092") });
    }
    if list.is_empty() { bail!("no bootstrap brokers given"); }

    let protocol = lower("security.protocol");
    match protocol.as_deref() {
        None => {}
        Some("plaintext" | "sasl_plaintext") => tls = false,
        Some("ssl" | "sasl_ssl") => tls = true,
        Some(other) => bail!("unsupported security.protocol {other:?}"),
    }
    let sasl = match &req.auth {
        Auth::Basic { username, password } => Some((lower("sasl.mechanism").unwrap_or_else(|| "plain".into()), username.clone(), password.clone())),
        Auth::Bearer { token } => Some(("oauthbearer".into(), String::new(), token.clone())),
        Auth::None | Auth::Inherit => None,
        _ => bail!("Kafka supports Basic (SASL PLAIN/SCRAM) and Bearer (OAUTHBEARER) auth only"),
    };
    if let Some((m, ..)) = &sasl {
        if !["plain", "scram-sha-256", "scram-sha-512", "oauthbearer"].contains(&m.as_str()) { bail!("unsupported sasl.mechanism {m:?}"); }
    }
    let compression = match lower("compression.type").as_deref() {
        None | Some("none") => Compression::NoCompression,
        Some("gzip") => Compression::Gzip,
        Some("snappy") => Compression::Snappy,
        Some("lz4") => Compression::Lz4,
        Some("zstd") => Compression::Zstd,
        Some(other) => bail!("unsupported compression.type {other:?}"),
    };
    let consume = match lower("mode").as_deref() {
        None | Some("consumer" | "both") => true,
        Some("producer") => false,
        Some(other) => bail!("unsupported mode {other:?}"),
    };
    if !matches!(lower("acks").as_deref(), None | Some("all" | "-1" | "0" | "1" | "none" | "leader")) { bail!("unsupported acks value"); }
    let weak_acks = matches!(lower("acks").as_deref(), Some("0" | "1" | "none" | "leader"));
    let earliest = match lower("auto.offset.reset").as_deref() {
        None | Some("latest") => false,
        Some("earliest") => true,
        Some(other) => bail!("unsupported auto.offset.reset {other:?}"),
    };
    Ok(Config { brokers: list, tls, sasl, compression, earliest, consume, weak_acks })
}

fn sasl_config((mechanism, user, secret): (String, String, String)) -> SaslConfig {
    match mechanism.as_str() {
        "scram-sha-256" => SaslConfig::ScramSha256(Credentials::new(user, secret)),
        "scram-sha-512" => SaslConfig::ScramSha512(Credentials::new(user, secret)),
        "oauthbearer" => SaslConfig::Oauthbearer(OauthBearerCredentials {
            callback: Arc::new(move || {
                let token = secret.clone();
                Box::pin(async move { Ok::<_, Box<dyn std::error::Error + Send + Sync>>(token) })
            }),
            authz_id: None,
            bearer_kvs: vec![],
        }),
        _ => SaslConfig::Plain(Credentials::new(user, secret)),
    }
}

/// An empty value without binary data is a tombstone.
fn record(req: &Request, key: &str, text: String, binary: Option<Vec<u8>>) -> Record {
    let headers: BTreeMap<String, Vec<u8>> = req.headers.iter().filter(|h| h.enabled && !h.key.is_empty())
        .map(|h| (h.key.clone(), h.value.clone().into_bytes())).collect();
    Record {
        key: (!key.is_empty()).then(|| key.as_bytes().to_vec()),
        value: binary.or_else(|| (!text.is_empty()).then(|| text.into_bytes())),
        headers,
        timestamp: chrono::Utc::now(),
    }
}

fn row(topic: &str, partition: i32, offset: i64, r: &Record) -> StreamMsg {
    let (text, binary) = r.value.as_deref().map(payload).unwrap_or_default();
    let mut meta = vec![KeyValue::new("partition", partition.to_string()), KeyValue::new("offset", offset.to_string())];
    if let Some(k) = &r.key { meta.push(KeyValue::new("key", String::from_utf8_lossy(k))); }
    if r.value.is_none() { meta.push(KeyValue::new("tombstone", "true")); }
    meta.extend(r.headers.iter().map(|(k, v)| KeyValue::new(format!("header:{k}"), String::from_utf8_lossy(v))));
    meta.push(KeyValue::new("timestamp", r.timestamp.to_rfc3339()));
    msg(topic, text, binary, meta)
}

async fn consume(client: Arc<PartitionClient>, mut offset: i64, ev: UnboundedSender<SessionEvent>) {
    loop {
        match client.fetch_records(offset, 1..4_000_000, 500).await {
            Ok((records, _)) => {
                for RecordAndOffset { record, offset: at } in records {
                    // Compressed batches may start before the requested offset.
                    if at < offset { continue; }
                    offset = at + 1;
                    if ev.send(SessionEvent::Received(row(client.topic(), client.partition(), at, &record))).is_err() { return; }
                }
            }
            Err(e) => {
                let _ = ev.send(SessionEvent::Error(format!("consuming {}[{}] stopped: {e}", client.topic(), client.partition())));
                return;
            }
        }
    }
}

struct Session {
    client: Client,
    partition: Option<i32>,
    earliest: bool,
    producers: HashMap<(String, i32), Arc<PartitionClient>>,
    /// Dropping a JoinSet aborts its tasks, so leaving `run` stops every consumer.
    consumers: HashMap<String, JoinSet<()>>,
    deadline: Duration,
}

impl Session {
    async fn partition_client(&self, topic: &str, partition: i32) -> anyhow::Result<Arc<PartitionClient>> {
        let c = common::with_timeout(Some(self.deadline), self.client.partition_client(topic.to_string(), partition, UnknownTopicHandling::Error)).await?;
        Ok(Arc::new(c.with_context(|| format!("{topic}[{partition}]"))?))
    }

    async fn partitions(&self, topic: &str) -> anyhow::Result<Vec<i32>> {
        if let Some(p) = self.partition { return Ok(vec![p]); }
        let topics = common::with_timeout(Some(self.deadline), self.client.list_topics()).await??;
        let found = topics.into_iter().find(|t| t.name == topic).with_context(|| format!("topic {topic:?} does not exist"))?;
        Ok(found.partitions.into_iter().collect())
    }

    async fn subscribe(&mut self, ctx: &Ctx, topic: String) -> anyhow::Result<()> {
        if self.consumers.contains_key(&topic) { return Ok(()); }
        let mut set = JoinSet::new();
        for p in self.partitions(&topic).await? {
            let client = self.partition_client(&topic, p).await?;
            let at = if self.earliest { OffsetAt::Earliest } else { OffsetAt::Latest };
            let offset = common::with_timeout(Some(self.deadline), client.get_offset(at)).await??;
            set.spawn(consume(client, offset, ctx.ev.clone()));
        }
        ctx.info(format!("consuming {topic} ({} partition(s))", set.len()));
        self.consumers.insert(topic, set);
        Ok(())
    }

    async fn produce(&mut self, topic: &str, record: Record, compression: Compression) -> anyhow::Result<(i32, i64)> {
        anyhow::ensure!(!topic.is_empty(), "no topic to produce to");
        let partition = match self.partition {
            Some(p) => p,
            None => {
                let all = self.partitions(topic).await?;
                // Same key, same partition. This is a stable hash, not the Java client's murmur2.
                let h = record.key.as_deref().map_or(0, |k| k.iter().fold(0x811c9dc5u32, |h, b| (h ^ u32::from(*b)).wrapping_mul(0x01000193)));
                *all.get(h as usize % all.len().max(1)).context("topic has no partitions")?
            }
        };
        let key = (topic.to_string(), partition);
        if !self.producers.contains_key(&key) {
            let c = self.partition_client(topic, partition).await?;
            self.producers.insert(key.clone(), c);
        }
        let offsets = common::with_timeout(Some(self.deadline), self.producers[&key].produce(vec![record], compression)).await??;
        Ok((partition, offsets.first().copied().unwrap_or(-1)))
    }
}

pub async fn run(mut ctx: Ctx) -> anyhow::Result<()> {
    let Protocol::Kafka { brokers, topic, group, key, partition, .. } = ctx.req.protocol.clone() else { bail!("not a Kafka request") };
    let cfg = config(&ctx.req, &brokers)?;
    let deadline = ctx.handshake_timeout()?.unwrap_or(DEFAULT_DEADLINE);

    let mut builder = ClientBuilder::new(cfg.brokers.clone())
        .client_id("packet")
        // The default has no deadline and would retry an unreachable broker forever.
        .backoff_config(BackoffConfig { deadline: Some(deadline), max_backoff: Duration::from_secs(2), ..Default::default() });
    if cfg.tls {
        let host = cfg.brokers[0].rsplit_once(':').map_or(cfg.brokers[0].as_str(), |(h, _)| h);
        builder = builder.tls_config(crate::tls::client_config(&ctx.rs, &ctx.app, host.trim_matches(['[', ']']), &[])?);
    }
    if let Some(s) = cfg.sasl.clone() { builder = builder.sasl_config(sasl_config(s)); }

    let client = tokio::select! {
        r = common::with_timeout(Some(deadline), builder.build()) => r.and_then(|r| Ok(r?)).map_err(|e| anyhow!("cannot reach Kafka: {e}"))?,
        _ = closed_by_user(&mut ctx.cmd) => { ctx.closed("cancelled while connecting"); return Ok(()) }
    };
    ctx.connected(format!("{} ({})", cfg.brokers.join(","), if cfg.tls { "TLS" } else { "plaintext" }));
    if cfg.weak_acks { ctx.info("the Kafka client library always waits for all in-sync replicas (acks=all)"); }
    if !group.is_empty() { ctx.info("consumer groups are not supported; partitions are read directly and no offsets are committed"); }

    let mut s = Session { client, partition, earliest: cfg.earliest, producers: HashMap::new(), consumers: HashMap::new(), deadline };
    if cfg.consume && !topic.is_empty() {
        if let Err(e) = s.subscribe(&ctx, topic.clone()).await { ctx.error(format!("{e:#}")); }
    }
    while let Some(cmd) = ctx.cmd.recv().await {
        match cmd {
            SessionCmd::Send { label, text, binary } => {
                let to = if label.is_empty() { topic.clone() } else { label };
                let rec = record(&ctx.req, &key, text, binary);
                match s.produce(&to, rec.clone(), cfg.compression).await {
                    Ok((p, offset)) => ctx.sent(row(&to, p, offset, &rec)),
                    Err(e) => ctx.error(format!("produce to {to} failed: {e:#}")),
                }
            }
            SessionCmd::Subscribe { topic, .. } => if let Err(e) = s.subscribe(&ctx, topic).await { ctx.error(format!("{e:#}")) },
            SessionCmd::Unsubscribe { topic } => if s.consumers.remove(&topic).is_some() { ctx.info(format!("stopped consuming {topic}")) },
            SessionCmd::EndStream => {}
            SessionCmd::Close => break,
        }
    }
    ctx.closed("disconnected");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(params: &[(&str, &str)], auth: Auth) -> Request {
        Request { params: params.iter().map(|(k, v)| KeyValue::new(*k, *v)).collect(), auth, ..Default::default() }
    }

    #[test]
    fn broker_list_and_options() {
        let c = config(&req(&[], Auth::None), "a, b:1234 ,[::1]").unwrap();
        assert_eq!(c.brokers, ["a:9092", "b:1234", "[::1]:9092"]);
        assert!(!c.tls && c.consume && !c.earliest && c.sasl.is_none());
        assert!(config(&req(&[], Auth::None), "sasl_ssl://a:1").unwrap().tls);
        let c = config(
            &req(&[("sasl.mechanism", "SCRAM-SHA-512"), ("compression.type", "zstd"), ("mode", "producer")], Auth::Basic { username: "u".into(), password: "p".into() }),
            "a",
        ).unwrap();
        assert_eq!(c.sasl.unwrap().0, "scram-sha-512");
        assert_eq!(c.compression, Compression::Zstd);
        assert!(!c.consume);
        assert!(config(&req(&[], Auth::None), "").is_err());
        assert!(config(&req(&[("compression.type", "xz")], Auth::None), "a").is_err());
    }

    #[test]
    fn options_override_params() {
        let mut r = req(&[("compression.type", "gzip"), ("mode", "producer")], Auth::None);
        r.options.insert("kafka.compression.type".into(), "lz4".into());
        r.options.insert("kafka.acks".into(), "1".into());
        let c = config(&r, "a").unwrap();
        assert_eq!(c.compression, Compression::Lz4);
        assert!(c.weak_acks && !c.consume);
        r.options.insert("kafka.acks".into(), "two".into());
        assert!(config(&r, "a").is_err());
    }

    #[test]
    fn records_and_rows() {
        let mut r = req(&[], Auth::None);
        r.headers = vec![KeyValue::new("h", "v")];
        let rec = record(&r, "k", String::new(), None);
        assert_eq!((rec.key.as_deref(), rec.value.as_deref()), (Some(&b"k"[..]), None));
        let m = row("t", 2, 7, &rec);
        for (k, v) in [("partition", "2"), ("offset", "7"), ("key", "k"), ("tombstone", "true"), ("header:h", "v")] {
            assert!(m.meta.contains(&KeyValue::new(k, v)), "{k}");
        }
        assert_eq!(row("t", 0, 0, &record(&r, "", "hi".into(), None)).text, "hi");
    }
}
