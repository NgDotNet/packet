use crate::Table;
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, Default)]
pub struct ExportOptions {
    /// Prefix CSV text that a spreadsheet would run as a formula with an apostrophe.
    pub guard_formulas: bool,
}

/// `export` with options. format: csv | json
pub fn export_with(t: &Table, format: &str, options: ExportOptions) -> anyhow::Result<String> {
    match format.to_ascii_lowercase().as_str() {
        "csv" => csv_text(t, options),
        "json" => {
            let keys = crate::files::unique_names(t.columns.iter().cloned());
            let rows: Vec<Value> = t
                .rows
                .iter()
                .map(|r| {
                    let obj: Map<String, Value> = keys.iter().cloned().zip(r.iter().cloned()).collect();
                    Value::Object(obj)
                })
                .collect();
            Ok(serde_json::to_string_pretty(&rows)?)
        }
        other => anyhow::bail!("unknown export format '{other}' (use csv or json)"),
    }
}

fn csv_text(t: &Table, options: ExportOptions) -> anyhow::Result<String> {
    if t.columns.is_empty() {
        return Ok(String::new());
    }
    let guard = |s: &str| {
        let formula = s.starts_with(['=', '+', '-', '@', '\t', '\r', '\n']);
        if options.guard_formulas && formula { format!("'{s}") } else { s.to_string() }
    };
    let mut w = csv::Writer::from_writer(Vec::new());
    w.write_record(t.columns.iter().map(|c| guard(c)))?;
    for row in &t.rows {
        w.write_record(row.iter().map(|v| match v {
            Value::Null => String::new(),
            Value::String(s) => guard(s),
            other => other.to_string(),
        }))?;
    }
    Ok(String::from_utf8(w.into_inner()?)?)
}
