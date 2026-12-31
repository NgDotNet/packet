//! CSV, JSON and XLSX sources loaded into an in-memory SQLite with inferred column types.
use crate::{Kind, Source};
use anyhow::{Context, bail};
use calamine::{Data, Reader};
use jsonpath_rust::JsonPath;
use rusqlite::{Connection, types::Value as Sql};
use serde_json::Value;
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;

const MAX_FILE_BYTES: u64 = 256 << 20;
const MAX_COLUMNS: usize = 2000;

enum Cell {
    Null,
    Int(i64),
    Real(f64),
    Bool(bool),
    Text(String),
}

struct Loaded {
    names: Vec<String>,
    rows: Vec<Vec<Cell>>,
}

/// Returns (table name, column types) per source.
pub(crate) fn load(
    db: &mut Connection,
    sources: &[Source],
    stop: &dyn Fn() -> bool,
) -> anyhow::Result<()> {
    let mut used = HashSet::new();
    for s in sources {
        let name = table_name(s);
        if !used.insert(name.to_lowercase()) {
            bail!("two sources use the table name '{name}'; give one of them a different table name");
        }
        let what = || format!("source '{}'", if s.name.is_empty() { &name } else { &s.name });
        let data = match s.kind {
            Kind::Csv => read_csv(s),
            Kind::Json => read_json(s),
            Kind::Xlsx => read_xlsx(s),
            _ => bail!("not a file source"),
        }
        .with_context(what)?;
        store(db, &name, data, stop).with_context(what)?;
    }
    Ok(())
}

pub(crate) fn table_name(s: &Source) -> String {
    if !s.table.trim().is_empty() {
        return s.table.trim().to_string();
    }
    let base = if s.name.trim().is_empty() {
        Path::new(&s.url).file_stem().and_then(|x| x.to_str()).unwrap_or("").to_string()
    } else {
        s.name.trim().to_string()
    };
    let mut out: String = base.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
    if out.is_empty() {
        out = "data".into();
    }
    if out.starts_with(|c: char| c.is_ascii_digit()) || out.to_ascii_lowercase().starts_with("sqlite_") {
        out.insert_str(0, "t_");
    }
    out
}

pub(crate) fn quote(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

/// Non-empty names, unique ignoring case.
pub(crate) fn unique_names(names: impl Iterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    names
        .enumerate()
        .map(|(i, n)| {
            let base = if n.trim().is_empty() { format!("column_{}", i + 1) } else { n.trim().to_string() };
            let mut name = base.clone();
            let mut k = 2;
            while !seen.insert(name.to_lowercase()) {
                name = format!("{base}_{k}");
                k += 1;
            }
            name
        })
        .collect()
}

fn read_bytes(path: &str) -> anyhow::Result<Vec<u8>> {
    let meta = std::fs::metadata(path).with_context(|| format!("cannot open {path}"))?;
    if !meta.is_file() {
        bail!("{path} is not a regular file");
    }
    let mut out = Vec::new();
    std::fs::File::open(path)?.take(MAX_FILE_BYTES + 1).read_to_end(&mut out)?;
    if out.len() as u64 > MAX_FILE_BYTES {
        bail!("{path} is larger than {} MB", MAX_FILE_BYTES >> 20);
    }
    Ok(out)
}

fn delimiter(s: &Source) -> anyhow::Result<u8> {
    match s.delimiter.as_str() {
        "" if s.url.to_ascii_lowercase().ends_with(".tsv") => Ok(b'\t'),
        "" => Ok(b','),
        "\\t" | "tab" => Ok(b'\t'),
        d if d.len() == 1 && d.is_ascii() => Ok(d.as_bytes()[0]),
        _ => bail!("delimiter must be a single ASCII character"),
    }
}

/// Plain decimal numbers only: "007", "+1", "nan" and oversized integers stay text.
fn parse_number(s: &str) -> Option<Cell> {
    let digits = s.strip_prefix('-').unwrap_or(s);
    if !digits.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    if digits.len() > 1 && digits.starts_with('0') && digits.as_bytes()[1].is_ascii_digit() {
        return None;
    }
    if digits.bytes().all(|b| b.is_ascii_digit()) {
        return s.parse().ok().map(Cell::Int);
    }
    if !digits.bytes().all(|b| b.is_ascii_digit() || b".eE+-".contains(&b)) {
        return None;
    }
    s.parse::<f64>().ok().filter(|f| f.is_finite()).map(Cell::Real)
}

fn read_csv(s: &Source) -> anyhow::Result<Loaded> {
    let bytes = read_bytes(&s.url)?;
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter(s)?)
        .flexible(true)
        .from_reader(bytes);
    let names = unique_names(reader.headers()?.iter().map(String::from));
    let mut text = Vec::new();
    for (i, record) in reader.records().enumerate() {
        let record = record?;
        if record.len() > names.len() {
            bail!("row {} has {} fields but the header has {}", i + 2, record.len(), names.len());
        }
        let row: Vec<Option<String>> = (0..names.len()).map(|c| record.get(c).map(String::from)).collect();
        text.push(row);
    }
    // A column is typed only if every non-empty value agrees.
    let kinds: Vec<u8> = (0..names.len())
        .map(|c| {
            let mut values = text.iter().filter_map(|r| r[c].as_deref()).filter(|v| !v.is_empty()).peekable();
            if values.peek().is_none() {
                return b't';
            }
            let (mut num, mut boolean) = (true, true);
            for v in values {
                num &= parse_number(v).is_some();
                boolean &= v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("false");
            }
            if num { b'n' } else if boolean { b'b' } else { b't' }
        })
        .collect();
    let rows = text
        .into_iter()
        .map(|r| {
            r.into_iter()
                .zip(&kinds)
                .map(|(v, kind)| match (v, kind) {
                    (None, _) => Cell::Null,
                    (Some(v), b't') => Cell::Text(v),
                    (Some(v), _) if v.is_empty() => Cell::Null,
                    (Some(v), b'b') => Cell::Bool(v.eq_ignore_ascii_case("true")),
                    (Some(v), _) => parse_number(&v).unwrap_or(Cell::Text(v)),
                })
                .collect()
        })
        .collect();
    Ok(Loaded { names, rows })
}

fn read_json(s: &Source) -> anyhow::Result<Loaded> {
    let bytes = read_bytes(&s.url)?;
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let root: Value = serde_json::from_slice(bytes).context("invalid JSON")?;
    let path = s.json_path.trim();
    let mut items: Vec<Value> = if path.is_empty() || path == "$" {
        vec![root]
    } else {
        let found = root.query(path).map_err(|e| anyhow::anyhow!("invalid JSON path: {e}"))?;
        if found.is_empty() {
            bail!("JSON path '{path}' matched nothing");
        }
        found.into_iter().cloned().collect()
    };
    if items.len() == 1 && items[0].is_array() {
        let Some(Value::Array(a)) = items.pop() else { unreachable!() };
        items = a;
    }
    let mut names: Vec<String> = Vec::new();
    let mut index = std::collections::HashMap::new();
    let mut scalar = false;
    for item in &items {
        match item {
            Value::Object(o) => {
                for k in o.keys() {
                    index.entry(k.clone()).or_insert_with(|| {
                        names.push(k.clone());
                        names.len() - 1
                    });
                }
            }
            _ => scalar = true,
        }
        if names.len() > MAX_COLUMNS {
            bail!("more than {MAX_COLUMNS} columns");
        }
    }
    // Non-object rows go into a "value" column.
    let value_column = (scalar || names.is_empty()).then(|| {
        *index.entry("value".into()).or_insert_with(|| {
            names.push("value".into());
            names.len() - 1
        })
    });
    let rows = items
        .into_iter()
        .map(|item| {
            let mut row: Vec<Cell> = names.iter().map(|_| Cell::Null).collect();
            match item {
                Value::Object(o) => {
                    for (k, v) in o {
                        row[index[&k]] = json_cell(v);
                    }
                }
                other => {
                    if let Some(c) = value_column {
                        row[c] = json_cell(other);
                    }
                }
            }
            row
        })
        .collect();
    Ok(Loaded { names: unique_names(names.into_iter()), rows })
}

fn json_cell(v: Value) -> Cell {
    match v {
        Value::Null => Cell::Null,
        Value::Bool(b) => Cell::Bool(b),
        Value::Number(n) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
            (Some(i), _, _) => Cell::Int(i),
            (None, Some(u), _) => Cell::Text(u.to_string()),
            (None, None, Some(f)) => Cell::Real(f),
            _ => Cell::Text(n.to_string()),
        },
        Value::String(s) => Cell::Text(s),
        nested => Cell::Text(nested.to_string()),
    }
}

fn read_xlsx(s: &Source) -> anyhow::Result<Loaded> {
    let bytes = read_bytes(&s.url)?;
    let mut book = calamine::open_workbook_auto_from_rs(std::io::Cursor::new(bytes))
        .context("not a readable spreadsheet")?;
    let sheet = if s.sheet.is_empty() {
        book.sheet_names().first().cloned().context("workbook has no sheets")?
    } else {
        s.sheet.clone()
    };
    let range = book.worksheet_range(&sheet).with_context(|| format!("cannot read sheet '{sheet}'"))?;
    let mut lines = range.rows();
    let header = lines.next().with_context(|| format!("sheet '{sheet}' is empty"))?;
    if header.len() > MAX_COLUMNS {
        bail!("more than {MAX_COLUMNS} columns");
    }
    let names = unique_names(header.iter().map(ToString::to_string));
    let rows = lines.map(|r| r.iter().map(xlsx_cell).collect()).collect();
    Ok(Loaded { names, rows })
}

fn xlsx_cell(d: &Data) -> Cell {
    match d {
        Data::Empty => Cell::Null,
        Data::Int(i) => Cell::Int(*i),
        // Excel stores every number as a float.
        Data::Float(f) if f.fract() == 0.0 && f.abs() < 9.0e15 => Cell::Int(*f as i64),
        Data::Float(f) => Cell::Real(*f),
        Data::Bool(b) => Cell::Bool(*b),
        Data::String(s) | Data::DateTimeIso(s) | Data::DurationIso(s) => Cell::Text(s.clone()),
        Data::DateTime(t) if t.is_duration() => Cell::Real(t.as_f64()),
        Data::DateTime(t) => match t.as_datetime() {
            Some(d) if d.time() == Default::default() => Cell::Text(d.date().to_string()),
            Some(d) => Cell::Text(d.to_string()),
            None => Cell::Real(t.as_f64()),
        },
        Data::Error(e) => Cell::Text(e.to_string()),
    }
}

fn column_type(rows: &[Vec<Cell>], c: usize) -> &'static str {
    let (mut int, mut real, mut boolean, mut text) = (false, false, false, false);
    for row in rows {
        match row.get(c) {
            Some(Cell::Int(_)) => int = true,
            Some(Cell::Real(_)) => real = true,
            Some(Cell::Bool(_)) => boolean = true,
            Some(Cell::Text(_)) => text = true,
            _ => {}
        }
    }
    match (text, boolean, int || real) {
        (false, true, false) => "BOOLEAN",
        (false, false, true) if real => "REAL",
        (false, false, true) => "INTEGER",
        _ => "TEXT",
    }
}

fn store(db: &mut Connection, table: &str, data: Loaded, stop: &dyn Fn() -> bool) -> anyhow::Result<()> {
    let Loaded { names, rows } = data;
    if names.is_empty() {
        bail!("no columns found");
    }
    if names.len() > MAX_COLUMNS {
        bail!("more than {MAX_COLUMNS} columns");
    }
    let types: Vec<&str> = (0..names.len()).map(|c| column_type(&rows, c)).collect();
    let columns: Vec<String> = names.iter().zip(&types).map(|(n, t)| format!("{} {t}", quote(n))).collect();
    let tx = db.transaction()?;
    tx.execute(&format!("CREATE TABLE {} ({})", quote(table), columns.join(", ")), [])?;
    {
        let marks = vec!["?"; names.len()].join(",");
        let mut insert = tx.prepare(&format!("INSERT INTO {} VALUES ({marks})", quote(table)))?;
        for (i, row) in rows.into_iter().enumerate() {
            if i % 512 == 0 && stop() {
                bail!("interrupted");
            }
            let mut row = row.into_iter();
            let values = types.iter().map(|t| match row.next().unwrap_or(Cell::Null) {
                Cell::Null => Sql::Null,
                Cell::Int(v) => Sql::Integer(v),
                Cell::Real(v) => Sql::Real(v),
                Cell::Text(v) => Sql::Text(v),
                // Mixed columns are text, so keep the JSON spelling there.
                Cell::Bool(v) if *t == "TEXT" => Sql::Text(v.to_string()),
                Cell::Bool(v) => Sql::Integer(v.into()),
            });
            insert.execute(rusqlite::params_from_iter(values))?;
        }
    }
    tx.commit()?;
    Ok(())
}
