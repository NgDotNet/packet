//! PostgreSQL. Values travel in text form so every server type has a readable result.
use crate::guard;
use crate::value::{self, Rows};
use crate::{Query, Source, Table, TableInfo};
use anyhow::{Context, bail};
use futures_util::StreamExt;
use serde_json::Value;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use tokio_postgres::types::Type;
use tokio_postgres::{CancelToken, Client, Config, SimpleQueryMessage};
use tokio_postgres_rustls::MakeRustlsConnect;

// ring keeps the build free of cmake, at the cost of rustls's post-quantum key exchange.
#[allow(deprecated)]
fn tls() -> anyhow::Result<MakeRustlsConnect> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(MakeRustlsConnect::new(config))
}

/// The parser's own error can echo parts of the URL, so it is dropped.
fn config(url: &str) -> anyhow::Result<Config> {
    // Certificates are always verified here, which is what verify-ca/verify-full ask for.
    let url = url.replace("sslmode=verify-full", "sslmode=require").replace("sslmode=verify-ca", "sslmode=require");
    url.parse().ok().context("invalid PostgreSQL connection URL")
}

fn secrets(url: &str, config: &Config) -> Vec<String> {
    let mut out = guard::secrets(url);
    out.extend(config.get_password().map(|p| String::from_utf8_lossy(p).into_owned()));
    out.extend(config.get_user().map(String::from));
    out.retain(|s| !s.is_empty());
    out.sort_by_key(|s| std::cmp::Reverse(s.len()));
    out
}

/// Asks the server to stop the statement unless disarmed; covers timeouts and dropped futures.
#[derive(Default)]
struct Canceller(Arc<Mutex<Option<CancelToken>>>);

impl Drop for Canceller {
    fn drop(&mut self) {
        let token = self.0.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let (Some(token), Ok(rt)) = (token, tokio::runtime::Handle::try_current()) {
            rt.spawn(async move {
                if let Ok(tls) = tls() {
                    let _ = token.cancel_query(tls).await;
                }
            });
        }
    }
}

fn literal(v: &Value) -> anyhow::Result<String> {
    let text = match v {
        Value::Null => return Ok("NULL".into()),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    if text.contains('\0') {
        bail!("parameters cannot contain NUL bytes");
    }
    Ok(format!("E'{}'", text.replace('\\', "\\\\").replace('\'', "''")))
}

fn decode(text: &str, ty: Option<&Type>) -> Value {
    let parsed = match ty {
        Some(&Type::BOOL) => Some(Value::Bool(text == "t")),
        Some(&Type::INT2 | &Type::INT4 | &Type::INT8 | &Type::OID) => text.parse::<i64>().ok().map(Value::from),
        Some(&Type::FLOAT4 | &Type::FLOAT8) => text.parse::<f64>().ok().map(value::float),
        Some(&Type::JSON | &Type::JSONB) => serde_json::from_str(text).ok(),
        _ => None,
    };
    parsed.unwrap_or_else(|| Value::String(text.into()))
}

async fn run_on(client: &Client, q: &Query) -> anyhow::Result<Table> {
    let ms = guard::timeout(q.timeout_ms).as_millis();
    client.batch_execute(&format!("SET statement_timeout = {ms}")).await?;
    if !q.allow_mutations {
        guard::require_read_statement(&q.sql)?;
        // The SELECT takes a snapshot, after which the transaction cannot be made writable.
        client.batch_execute("BEGIN READ ONLY; SELECT 1").await?;
    }
    // Preparing also rejects multiple statements, which the simple protocol below would run.
    let statement = client.prepare(&q.sql).await?;
    let types: Vec<Type> = statement.columns().iter().map(|c| c.type_().clone()).collect();
    let sql = if q.params.is_empty() {
        q.sql.clone()
    } else {
        if q.params.len() != statement.params().len() {
            bail!("query expects {} parameters, got {}", statement.params().len(), q.params.len());
        }
        let args = q.params.iter().map(literal).collect::<anyhow::Result<Vec<_>>>()?;
        client.batch_execute(&format!("PREPARE packet_query AS {}", q.sql)).await?;
        format!("EXECUTE packet_query({})", args.join(", "))
    };
    let mut stream = pin!(client.simple_query_raw(&sql).await?);
    let mut columns: Vec<String> = Vec::new();
    let mut rows = Rows::new(q.row_limit);
    let mut changed = 0;
    while let Some(message) = stream.next().await {
        match message? {
            SimpleQueryMessage::RowDescription(d) => columns = d.iter().map(|c| c.name().to_string()).collect(),
            SimpleQueryMessage::Row(r) => {
                let row = (0..r.len())
                    .map(|i| Ok(r.try_get(i)?.map_or(Value::Null, |t| decode(t, types.get(i)))))
                    .collect::<anyhow::Result<Vec<_>>>()?;
                // Stopping a mutation early would roll it back, so those are drained.
                if !rows.push(row) && !q.allow_mutations {
                    break;
                }
            }
            SimpleQueryMessage::CommandComplete(n) => changed = n,
            _ => {}
        }
    }
    Ok(if columns.is_empty() { value::affected(changed) } else { rows.into_table(columns) })
}

pub(crate) async fn query(s: &Source, q: &Query) -> anyhow::Result<Table> {
    let config = config(&s.url)?;
    let secrets = secrets(&s.url, &config);
    let limit = guard::timeout(q.timeout_ms);
    let canceller = Canceller::default();
    let slot = canceller.0.clone();
    let work = async {
        let (client, connection) = config.connect(tls()?).await?;
        tokio::spawn(connection);
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(client.cancel_token());
        let table = run_on(&client, q).await?;
        // A truncated result is still streaming; leave the canceller armed to stop it.
        if !table.truncated {
            slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        }
        anyhow::Ok(table)
    };
    match tokio::time::timeout(limit, work).await {
        Ok(result) => result.map_err(|e| guard::scrub(e, &secrets)),
        Err(_) => Err(guard::timed_out(limit)),
    }
}

pub(crate) async fn introspect(s: &Source) -> anyhow::Result<Vec<TableInfo>> {
    let q = Query {
        sql: "SELECT CASE WHEN table_schema = 'public' THEN table_name ELSE table_schema || '.' || table_name END, \
              column_name, data_type FROM information_schema.columns \
              WHERE table_schema NOT IN ('pg_catalog', 'information_schema') \
              ORDER BY table_schema, table_name, ordinal_position"
            .into(),
        row_limit: 200_000,
        ..Default::default()
    };
    Ok(group(query(s, &q).await?))
}

/// Folds (table, column, type) rows into tables.
pub(crate) fn group(t: Table) -> Vec<TableInfo> {
    let mut out: Vec<TableInfo> = Vec::new();
    for row in t.rows {
        let text = |i: usize| row.get(i).and_then(Value::as_str).unwrap_or_default().to_string();
        let name = text(0);
        if out.last().is_none_or(|t| t.name != name) {
            out.push(TableInfo { name, columns: Vec::new() });
        }
        if let Some(table) = out.last_mut() {
            table.columns.push((text(1), text(2)));
        }
    }
    out
}
