//! Socket.IO packet codec: `<type>[<attachments>-][<namespace>,][<ack id>]<json>`.
use anyhow::{Context, bail};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind { Connect, Disconnect, Event, Ack, Error, BinaryEvent, BinaryAck }
const KINDS: [Kind; 7] = [Kind::Connect, Kind::Disconnect, Kind::Event, Kind::Ack, Kind::Error, Kind::BinaryEvent, Kind::BinaryAck];

#[derive(Debug)]
pub(super) struct Packet {
    pub kind: Kind,
    pub nsp: String,
    pub id: Option<u64>,
    pub data: Value,
    /// Outgoing attachments.
    pub attachments: Vec<Vec<u8>>,
    /// Attachments announced by an incoming binary packet.
    pub count: usize,
}

impl Packet {
    pub fn control(kind: Kind, nsp: &str) -> Self { Self { kind, nsp: nsp.into(), id: None, data: Value::Null, attachments: vec![], count: 0 } }

    pub fn encode(self) -> (String, Vec<Vec<u8>>) {
        let mut out = (KINDS.iter().position(|k| *k == self.kind).unwrap_or(2)).to_string();
        if matches!(self.kind, Kind::BinaryEvent | Kind::BinaryAck) { out += &format!("{}-", self.attachments.len()); }
        if self.nsp != "/" { out += &self.nsp; out.push(','); }
        if let Some(id) = self.id { out += &id.to_string(); }
        if !self.data.is_null() { out += &self.data.to_string(); }
        (out, self.attachments)
    }

    pub fn decode(s: &str) -> anyhow::Result<Self> {
        let Some(kind) = s.bytes().next().and_then(|b| KINDS.get(b.wrapping_sub(b'0') as usize)) else { bail!("unknown Socket.IO packet {s:?}") };
        let mut rest = &s[1..];
        let mut p = Self::control(*kind, "/");
        if matches!(kind, Kind::BinaryEvent | Kind::BinaryAck) {
            let (n, tail) = rest.split_once('-').context("binary packet without attachment count")?;
            p.count = n.parse().context("bad attachment count")?;
            // Bounds the memory a hostile server can make us hold.
            anyhow::ensure!(p.count <= 64, "too many attachments");
            rest = tail;
        }
        if rest.starts_with('/') {
            let (nsp, tail) = rest.split_once(',').unwrap_or((rest, ""));
            // v2 may echo the connect query as part of the namespace.
            p.nsp = nsp.split('?').next().unwrap_or(nsp).to_string();
            rest = tail;
        }
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if digits > 0 {
            p.id = Some(rest[..digits].parse().context("bad ack id")?);
            rest = &rest[digits..];
        }
        if !rest.is_empty() {
            p.data = serde_json::from_str(rest).unwrap_or_else(|_| Value::String(rest.to_string()));
        }
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Vectors from the socket.io-protocol specification.
    #[test]
    fn spec_vectors() {
        let p = Packet::decode("2/admin,456[\"project:delete\",123]").unwrap();
        assert_eq!((p.kind, p.nsp.as_str(), p.id), (Kind::Event, "/admin", Some(456)));
        assert_eq!(p.data, json!(["project:delete", 123]));
        assert_eq!(p.encode().0, "2/admin,456[\"project:delete\",123]");
        let p = Packet::decode("51-[\"baz\",{\"_placeholder\":true,\"num\":0}]").unwrap();
        assert_eq!((p.kind, p.count, p.id), (Kind::BinaryEvent, 1, None));
        let p = Packet::decode("61-/admin,15[{\"_placeholder\":true,\"num\":0}]").unwrap();
        assert_eq!((p.kind, p.count, p.id, p.nsp.as_str()), (Kind::BinaryAck, 1, Some(15), "/admin"));
        let p = Packet::decode("4{\"message\":\"Not authorized\"}").unwrap();
        assert_eq!(p.kind, Kind::Error);
        assert_eq!(Packet::decode("0/admin").unwrap().nsp, "/admin");
        assert_eq!(Packet::control(Kind::Disconnect, "/admin").encode().0, "1/admin,");
        assert!(Packet::decode("9").is_err());
        assert!(Packet::decode("5999-[]").is_err());
    }
}
