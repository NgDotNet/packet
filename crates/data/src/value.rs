use base64::Engine as _;
use serde_json::{Number, Value};

/// Result rows are held in memory; stop collecting past this many bytes.
pub(crate) const RESULT_BYTES: usize = 128 << 20;

pub(crate) fn float(f: f64) -> Value {
    Number::from_f64(f).map_or_else(|| Value::String(f.to_string()), Value::Number)
}

pub(crate) fn binary(b: &[u8]) -> Value {
    Value::String(format!("base64:{}", base64::engine::general_purpose::STANDARD.encode(b)))
}

pub(crate) fn size(v: &Value) -> usize {
    match v {
        Value::String(s) => s.len() + 16,
        Value::Array(a) => a.iter().map(size).sum::<usize>() + 16,
        Value::Object(o) => o.iter().map(|(k, v)| k.len() + size(v)).sum::<usize>() + 16,
        _ => 16,
    }
}

/// Collects rows up to the row limit and the byte budget.
pub(crate) struct Rows {
    pub rows: Vec<Vec<Value>>,
    pub truncated: bool,
    limit: usize,
    bytes: usize,
}

impl Rows {
    pub fn new(limit: usize) -> Self {
        Self { rows: Vec::new(), truncated: false, limit, bytes: 0 }
    }

    /// False once the row did not fit; no further rows are wanted.
    pub fn push(&mut self, row: Vec<Value>) -> bool {
        if self.truncated || self.rows.len() >= self.limit || self.bytes >= RESULT_BYTES {
            self.truncated = true;
            return false;
        }
        self.bytes += row.iter().map(size).sum::<usize>();
        self.rows.push(row);
        true
    }

    pub fn into_table(self, columns: Vec<String>) -> crate::Table {
        crate::Table { columns, rows: self.rows, truncated: self.truncated, elapsed_ms: 0.0 }
    }
}

pub(crate) fn affected(n: u64) -> crate::Table {
    crate::Table {
        columns: vec!["rows_affected".into()],
        rows: vec![vec![n.into()]],
        ..Default::default()
    }
}
