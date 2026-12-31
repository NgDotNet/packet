//! `text/event-stream` parsing.
use packet_core::{KeyValue, StreamMsg};

#[derive(Default)]
pub(crate) struct Parser { buf: Vec<u8>, data: String, event: String, id: String, retry: String, has_data: bool, started: bool, last_cr: bool }

impl Parser {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<StreamMsg> {
        let mut out = vec![];
        for &b in bytes {
            // Lines end with CR, LF or CRLF.
            if b == b'\n' && self.last_cr { self.last_cr = false; continue; }
            self.last_cr = b == b'\r';
            if b == b'\n' || b == b'\r' {
                let line = std::mem::take(&mut self.buf);
                self.line(&String::from_utf8_lossy(&line), &mut out);
            } else if self.buf.len() < 16 << 20 {
                self.buf.push(b);
            }
        }
        out
    }

    fn line(&mut self, line: &str, out: &mut Vec<StreamMsg>) {
        let line = if self.started { line } else { line.trim_start_matches('\u{feff}') };
        self.started = true;
        if line.is_empty() {
            if self.has_data {
                let mut meta = vec![];
                if !self.id.is_empty() { meta.push(KeyValue::new("id", self.id.clone())); }
                if !self.retry.is_empty() { meta.push(KeyValue::new("retry", self.retry.clone())); }
                let mut text = std::mem::take(&mut self.data);
                text.pop();
                out.push(StreamMsg { at_ms: chrono::Utc::now().timestamp_millis(), label: if self.event.is_empty() { "message".into() } else { self.event.clone() }, text, binary: None, meta });
            }
            self.has_data = false;
            self.event.clear();
            return;
        }
        if line.starts_with(':') { return; }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "data" => { self.has_data = true; self.data.push_str(value); self.data.push('\n'); }
            "event" => self.event = value.into(),
            "id" => self.id = value.into(),
            "retry" => self.retry = value.into(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn events_split_across_reads() {
        let mut p = super::Parser::default();
        let mut got = p.push(b"\xef\xbb\xbf: hi\r\nevent: add\r\ndata: a\r");
        got.extend(p.push(b"\ndata:b\nid: 7\n\ndata: c\n\nevent: x\n\n"));
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].label.as_str(), got[0].text.as_str()), ("add", "a\nb"));
        assert_eq!((got[1].label.as_str(), got[1].text.as_str()), ("message", "c"));
    }
}
