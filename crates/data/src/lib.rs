//! Queries over local files and databases.
mod export;
mod files;
mod guard;
mod mysql;
mod postgres;
mod sqlite;
mod value;

pub use export::{ExportOptions, export_with};
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind { #[default] Csv, Json, Xlsx, Sqlite, Postgres, Mysql }
/// Secrets inside `url` may be written as {{vault:name}}; the caller resolves them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Source { pub id: String, pub name: String, pub kind: Kind, /** file path or connection URL */ pub url: String, /** table name in queries; derived from the name when empty */ pub table: String, pub delimiter: String, pub sheet: String, pub json_path: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Query { pub sql: String, pub params: Vec<serde_json::Value>, pub row_limit: usize, pub timeout_ms: u64, pub allow_mutations: bool }
impl Default for Query { fn default() -> Self { Self { sql: String::new(), params: vec![], row_limit: 1000, timeout_ms: 30_000, allow_mutations: false } } }
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Table { pub columns: Vec<String>, pub rows: Vec<Vec<serde_json::Value>>, pub truncated: bool, pub elapsed_ms: f64 }
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TableInfo { pub name: String, pub columns: Vec<(String, String)> }
/// File sources may be joined with each other in one query; database sources are queried alone.
///
/// File sources are copied into a throwaway in-memory database, so `allow_mutations` never
/// changes the file. A statement without result columns returns one `rows_affected` row.
/// `timeout_ms == 0` means the default. Dropping the future cancels the query.
pub async fn query(sources: &[Source], q: &Query) -> anyhow::Result<Table> {
    let start = std::time::Instant::now();
    let Some(first) = sources.first() else { anyhow::bail!("no data source selected") };
    if sources.len() > 1 && sources.iter().any(|s| !is_file(s.kind)) {
        anyhow::bail!("database sources are queried alone; only CSV, JSON and XLSX sources can be joined");
    }
    let mut table = match first.kind {
        Kind::Postgres => postgres::query(first, q).await?,
        Kind::Mysql => mysql::query(first, q).await?,
        _ => sqlite::query(sources, q).await?,
    };
    table.elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    Ok(table)
}

pub async fn introspect(s: &Source) -> anyhow::Result<Vec<TableInfo>> {
    match s.kind {
        Kind::Postgres => postgres::introspect(s).await,
        Kind::Mysql => mysql::introspect(s).await,
        _ => sqlite::introspect(s).await,
    }
}

/// format: csv | json
pub fn export(t: &Table, format: &str) -> anyhow::Result<String> {
    export_with(t, format, ExportOptions::default())
}

fn is_file(k: Kind) -> bool {
    matches!(k, Kind::Csv | Kind::Json | Kind::Xlsx)
}
