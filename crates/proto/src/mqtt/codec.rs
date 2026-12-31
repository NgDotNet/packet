//! Version-neutral view of the MQTT packets a client needs, over rumqttc's 3.1.1 and 5 codecs.
use anyhow::{anyhow, bail};
use packet_core::KeyValue;
use bytes::{Bytes, BytesMut};
use rumqttc::mqttbytes as m4;
use rumqttc::mqttbytes::v4;
use rumqttc::v5::mqttbytes as m5;
use rumqttc::v5::mqttbytes::v5;

pub(super) const MAX_PACKET: usize = 64 << 20;

pub(super) struct Hello { pub client_id: String, pub keep_alive: u16, pub clean: bool, pub username: String, pub password: String, pub will: Option<Will>, pub session_expiry: Option<u32> }
pub(super) struct Will { pub topic: String, pub payload: Vec<u8>, pub qos: u8, pub retain: bool }
/// MQTT 5 properties attached to every publish.
#[derive(Default)]
pub(super) struct PublishProps {
    pub content_type: Option<String>,
    pub response_topic: Option<String>,
    pub message_expiry: Option<u32>,
    pub payload_format: Option<u8>,
    pub user_properties: Vec<(String, String)>,
}

#[derive(Debug)]
pub(super) enum Incoming {
    ConnAck { refused: Option<String>, session_present: bool, server_keep_alive: Option<u16> },
    Publish { topic: String, payload: Bytes, qos: u8, retain: bool, dup: bool, pkid: u16, meta: Vec<KeyValue> },
    PubAck { pkid: u16, error: Option<String> },
    PubRec { pkid: u16, error: Option<String> },
    PubRel(u16),
    PubComp(u16),
    SubAck { pkid: u16, result: Result<Vec<u8>, String> },
    UnsubAck(u16),
    PingReq,
    PingResp,
    Disconnect(String),
}

pub(super) enum Outgoing<'a> {
    Connect(&'a Hello),
    Publish { topic: &'a str, payload: &'a [u8], qos: u8, retain: bool, pkid: u16, props: &'a PublishProps },
    PubAck(u16),
    PubRec(u16),
    PubRel(u16),
    PubComp(u16),
    Subscribe { topic: &'a str, qos: u8, pkid: u16 },
    Unsubscribe { topic: &'a str, pkid: u16 },
    PingReq,
    Disconnect,
}

fn qos4(q: u8) -> m4::QoS { match q { 0 => m4::QoS::AtMostOnce, 1 => m4::QoS::AtLeastOnce, _ => m4::QoS::ExactlyOnce } }
fn qos5(q: u8) -> m5::QoS { match q { 0 => m5::QoS::AtMostOnce, 1 => m5::QoS::AtLeastOnce, _ => m5::QoS::ExactlyOnce } }

pub(super) fn encode(v5_wire: bool, p: Outgoing) -> anyhow::Result<BytesMut> {
    let mut buf = BytesMut::new();
    let written = if v5_wire { encode5(p, &mut buf).map_err(|e| anyhow!("{e:?}")) } else { encode4(p, &mut buf).map_err(|e| anyhow!("{e:?}")) };
    written.map_err(|e| anyhow!("cannot encode MQTT packet: {e}"))?;
    Ok(buf)
}

fn encode4(p: Outgoing, buf: &mut BytesMut) -> Result<usize, m4::Error> {
    let packet = match p {
        Outgoing::Connect(h) => {
            let mut c = v4::Connect::new(h.client_id.clone());
            c.keep_alive = h.keep_alive;
            c.clean_session = h.clean;
            if !h.username.is_empty() || !h.password.is_empty() { c.set_login(h.username.clone(), h.password.clone()); }
            c.last_will = h.will.as_ref().map(|w| v4::LastWill { topic: w.topic.clone(), message: Bytes::from(w.payload.clone()), qos: qos4(w.qos), retain: w.retain });
            v4::Packet::Connect(c)
        }
        Outgoing::Publish { topic, payload, qos, retain, pkid, .. } => {
            let mut m = v4::Publish::from_bytes(topic, qos4(qos), Bytes::copy_from_slice(payload));
            m.retain = retain;
            m.pkid = pkid;
            v4::Packet::Publish(m)
        }
        Outgoing::PubAck(id) => v4::Packet::PubAck(v4::PubAck::new(id)),
        Outgoing::PubRec(id) => v4::Packet::PubRec(v4::PubRec::new(id)),
        Outgoing::PubRel(id) => v4::Packet::PubRel(v4::PubRel { pkid: id }),
        Outgoing::PubComp(id) => v4::Packet::PubComp(v4::PubComp { pkid: id }),
        Outgoing::Subscribe { topic, qos, pkid } => {
            let mut s = v4::Subscribe::new(topic, qos4(qos));
            s.pkid = pkid;
            v4::Packet::Subscribe(s)
        }
        Outgoing::Unsubscribe { topic, pkid } => {
            let mut u = v4::Unsubscribe::new(topic);
            u.pkid = pkid;
            v4::Packet::Unsubscribe(u)
        }
        Outgoing::PingReq => v4::Packet::PingReq,
        Outgoing::Disconnect => v4::Packet::Disconnect,
    };
    packet.write(buf, MAX_PACKET)
}

fn encode5(p: Outgoing, buf: &mut BytesMut) -> Result<usize, m5::Error> {
    let packet = match p {
        Outgoing::Connect(h) => {
            // MQTT 5 ends the session at disconnect unless an expiry is given.
            let properties = h.session_expiry.or((!h.clean).then_some(u32::MAX)).map(|expiry| {
                let mut p = v5::ConnectProperties::new();
                p.session_expiry_interval = Some(expiry);
                p
            });
            let will = h.will.as_ref().map(|w| v5::LastWill { topic: Bytes::from(w.topic.clone()), message: Bytes::from(w.payload.clone()), qos: qos5(w.qos), retain: w.retain, properties: None });
            let login = (!h.username.is_empty() || !h.password.is_empty()).then(|| v5::Login::new(h.username.clone(), h.password.clone()));
            v5::Packet::Connect(v5::Connect { keep_alive: h.keep_alive, client_id: h.client_id.clone(), clean_start: h.clean, properties }, will, login)
        }
        Outgoing::Publish { topic, payload, qos, retain, pkid, props } => {
            let any = props.content_type.is_some() || props.response_topic.is_some() || props.message_expiry.is_some() || props.payload_format.is_some() || !props.user_properties.is_empty();
            let properties = any.then(|| v5::PublishProperties {
                content_type: props.content_type.clone(),
                response_topic: props.response_topic.clone(),
                message_expiry_interval: props.message_expiry,
                payload_format_indicator: props.payload_format,
                user_properties: props.user_properties.clone(),
                ..Default::default()
            });
            let mut m = v5::Publish::new(topic, qos5(qos), Bytes::copy_from_slice(payload), properties);
            m.retain = retain;
            m.pkid = pkid;
            v5::Packet::Publish(m)
        }
        Outgoing::PubAck(id) => v5::Packet::PubAck(v5::PubAck::new(id, None)),
        Outgoing::PubRec(id) => v5::Packet::PubRec(v5::PubRec::new(id, None)),
        Outgoing::PubRel(id) => v5::Packet::PubRel(v5::PubRel::new(id, None)),
        Outgoing::PubComp(id) => v5::Packet::PubComp(v5::PubComp { pkid: id, reason: v5::PubCompReason::Success, properties: None }),
        Outgoing::Subscribe { topic, qos, pkid } => {
            let mut s = v5::Subscribe::new(v5::Filter::new(topic, qos5(qos)), None);
            s.pkid = pkid;
            v5::Packet::Subscribe(s)
        }
        Outgoing::Unsubscribe { topic, pkid } => {
            let mut u = v5::Unsubscribe::new(topic, None);
            u.pkid = pkid;
            v5::Packet::Unsubscribe(u)
        }
        Outgoing::PingReq => v5::Packet::PingReq(v5::PingReq),
        Outgoing::Disconnect => v5::Packet::Disconnect(v5::Disconnect::new(v5::DisconnectReasonCode::NormalDisconnection)),
    };
    packet.write(buf, None)
}

/// Takes one packet off the front of `buf`; `None` while it is still incomplete.
pub(super) fn decode(v5_wire: bool, buf: &mut BytesMut, max: usize) -> anyhow::Result<Option<Incoming>> {
    if v5_wire {
        match v5::Packet::read(buf, Some(max as u32)) {
            Ok(p) => from5(p).map(Some),
            Err(m5::Error::InsufficientBytes(_)) => Ok(None),
            Err(e) => Err(anyhow!("malformed MQTT packet: {e:?}")),
        }
    } else {
        match v4::Packet::read(buf, max) {
            Ok(p) => from4(p).map(Some),
            Err(m4::Error::InsufficientBytes(_)) => Ok(None),
            Err(e) => Err(anyhow!("malformed MQTT packet: {e:?}")),
        }
    }
}

fn from4(p: v4::Packet) -> anyhow::Result<Incoming> {
    Ok(match p {
        v4::Packet::ConnAck(a) => Incoming::ConnAck {
            refused: (a.code != v4::ConnectReturnCode::Success).then(|| format!("{:?}", a.code)),
            session_present: a.session_present,
            server_keep_alive: None,
        },
        v4::Packet::Publish(m) => Incoming::Publish { topic: m.topic, payload: m.payload, qos: m.qos as u8, retain: m.retain, dup: m.dup, pkid: m.pkid, meta: vec![] },
        v4::Packet::PubAck(a) => Incoming::PubAck { pkid: a.pkid, error: None },
        v4::Packet::PubRec(a) => Incoming::PubRec { pkid: a.pkid, error: None },
        v4::Packet::PubRel(a) => Incoming::PubRel(a.pkid),
        v4::Packet::PubComp(a) => Incoming::PubComp(a.pkid),
        v4::Packet::SubAck(a) => {
            let granted: Option<Vec<u8>> = a.return_codes.iter().map(|c| match c { v4::SubscribeReasonCode::Success(q) => Some(*q as u8), _ => None }).collect();
            Incoming::SubAck { pkid: a.pkid, result: granted.ok_or_else(|| "broker refused the subscription".into()) }
        }
        v4::Packet::UnsubAck(a) => Incoming::UnsubAck(a.pkid),
        v4::Packet::PingReq => Incoming::PingReq,
        v4::Packet::PingResp => Incoming::PingResp,
        v4::Packet::Disconnect => Incoming::Disconnect("disconnected by broker".into()),
        other => bail!("unexpected packet from broker: {other:?}"),
    })
}

fn from5(p: v5::Packet) -> anyhow::Result<Incoming> {
    Ok(match p {
        v5::Packet::ConnAck(a) => {
            let detail = a.properties.as_ref().and_then(|p| p.reason_string.clone()).map(|r| format!(" ({r})")).unwrap_or_default();
            Incoming::ConnAck {
                refused: (a.code != v5::ConnectReturnCode::Success).then(|| format!("{:?}{detail}", a.code)),
                session_present: a.session_present,
                server_keep_alive: a.properties.and_then(|p| p.server_keep_alive),
            }
        }
        v5::Packet::Publish(m) => {
            let mut meta = vec![];
            if let Some(p) = m.properties {
                let mut add = |k: &str, v: String| meta.push(KeyValue::new(k, v));
                if let Some(v) = p.content_type { add("contentType", v); }
                if let Some(v) = p.response_topic { add("responseTopic", v); }
                if let Some(v) = p.correlation_data { add("correlationData", String::from_utf8_lossy(&v).into_owned()); }
                if let Some(v) = p.payload_format_indicator { add("payloadFormatIndicator", v.to_string()); }
                if let Some(v) = p.message_expiry_interval { add("messageExpiryInterval", v.to_string()); }
                for v in p.subscription_identifiers { add("subscriptionIdentifier", v.to_string()); }
                for (k, v) in p.user_properties { add(&format!("user:{k}"), v); }
            }
            Incoming::Publish { topic: String::from_utf8_lossy(&m.topic).into_owned(), payload: m.payload, qos: m.qos as u8, retain: m.retain, dup: m.dup, pkid: m.pkid, meta }
        }
        v5::Packet::PubAck(a) => Incoming::PubAck {
            pkid: a.pkid,
            error: (!matches!(a.reason, v5::PubAckReason::Success | v5::PubAckReason::NoMatchingSubscribers)).then(|| format!("{:?}", a.reason)),
        },
        v5::Packet::PubRec(a) => Incoming::PubRec {
            pkid: a.pkid,
            error: (!matches!(a.reason, v5::PubRecReason::Success | v5::PubRecReason::NoMatchingSubscribers)).then(|| format!("{:?}", a.reason)),
        },
        v5::Packet::PubRel(a) => Incoming::PubRel(a.pkid),
        v5::Packet::PubComp(a) => Incoming::PubComp(a.pkid),
        v5::Packet::SubAck(a) => {
            let granted: Result<Vec<u8>, String> = a.return_codes.iter().map(|c| match c {
                v5::SubscribeReasonCode::Success(q) => Ok(*q as u8),
                other => Err(format!("broker refused the subscription: {other:?}")),
            }).collect();
            Incoming::SubAck { pkid: a.pkid, result: granted }
        }
        v5::Packet::UnsubAck(a) => Incoming::UnsubAck(a.pkid),
        v5::Packet::PingReq(_) => Incoming::PingReq,
        v5::Packet::PingResp(_) => Incoming::PingResp,
        v5::Packet::Disconnect(d) => {
            let why = d.properties.and_then(|p| p.reason_string).map(|r| format!(": {r}")).unwrap_or_default();
            Incoming::Disconnect(format!("disconnected by broker: {:?}{why}", d.reason_code))
        }
        other => bail!("unexpected packet from broker: {other:?}"),
    })
}
