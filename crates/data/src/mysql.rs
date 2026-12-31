//! MySQL and MariaDB over the prepared-statement protocol, which runs one statement only.
use crate::guard;
use crate::value::{self, Rows};
use crate::{Query, Source, Table, TableInfo};
use anyhow::{Context, bail};
use mysql_async::consts::{ColumnFlags, ColumnType};
use mysql_async::prelude::Queryable;
use mysql_async::{Column, Conn, Opts, Params, Value as My};
use serde_json::Value;
use std::sync::{Arc, Mutex};

fn options(url: &str) -> anyhow::Result<Opts> {
    let url = url.replacen("mariadb://", "mysql://", 1);
    // The parser's own error can echo parts of the URL, so it is dropped.
    let opts = Opts::from_url(&url).ok().context("invalid MySQL connection URL")?;
    if opts.ssl_opts().is_some_and(|s| s.accept_invalid_certs() || s.skip_domain_validation()) {
        bail!("disabling TLS certificate checks is not supported for data sources");
    }
    Ok(opts)
}

async fn kill(opts: Opts, id: u32) {
    if let Ok(mut conn) = Conn::new(opts).await {
        let _ = conn.query_drop(format!("KILL QUERY {id}")).await;
        let _ = conn.disconnect().await;
    }
}

/// Kills the running statement unless disarmed; covers timeouts and dropped futures.
#[derive(Default)]
struct Canceller(Arc<Mutex<Option<(Opts, u32)>>>);

impl Drop for Canceller {
    fn drop(&mut self) {
        let target = self.0.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let (Some((opts, id)), Ok(rt)) = (target, tokio::runtime::Handle::try_current()) {
            rt.spawn(kill(opts, id));
        }
    }
}

fn param(v: &Value) -> My {
    match v {
        Value::Null => My::NULL,
        Value::Bool(b) => My::Int((*b).into()),
        Value::Number(n) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
            (Some(i), _, _) => My::Int(i),
            (None, Some(u), _) => My::UInt(u),
            (None, None, Some(f)) => My::Double(f),
            _ => My::Bytes(n.to_string().into_bytes()),
        },
        Value::String(s) => My::Bytes(s.clone().into_bytes()),
        nested => My::Bytes(nested.to_string().into_bytes()),
    }
}

fn decode(v: My, column: &Column) -> Value {
    match v {
        My::NULL => Value::Null,
        My::Int(i) => i.into(),
        My::UInt(u) => u.into(),
        My::Float(f) => value::float(f.to_string().parse().unwrap_or(f.into())),
        My::Double(f) => value::float(f),
        My::Bytes(b) => {
            let kind = column.column_type();
            // Character set 63 is "binary"; numbers and dates use it too but arrive as ASCII.
            let raw = column.character_set() == 63
                && (column.flags().contains(ColumnFlags::BINARY_FLAG))
                && !matches!(kind, ColumnType::MYSQL_TYPE_NEWDECIMAL | ColumnType::MYSQL_TYPE_DECIMAL | ColumnType::MYSQL_TYPE_JSON);
            match String::from_utf8(b) {
                Ok(s) if kind == ColumnType::MYSQL_TYPE_JSON => serde_json::from_str(&s).unwrap_or(Value::String(s)),
                Ok(s) if !raw => s.into(),
                Ok(s) => value::binary(s.as_bytes()),
                Err(e) => value::binary(e.as_bytes()),
            }
        }
        My::Date(y, mo, d, h, mi, s, us) => {
            let date = format!("{y:04}-{mo:02}-{d:02}");
            if column.column_type() == ColumnType::MYSQL_TYPE_DATE {
                date.into()
            } else if us == 0 {
                format!("{date} {h:02}:{mi:02}:{s:02}").into()
            } else {
                format!("{date} {h:02}:{mi:02}:{s:02}.{us:06}").into()
            }
        }
        My::Time(negative, days, h, m, s, us) => {
            let sign = if negative { "-" } else { "" };
            let hours = u64::from(days) * 24 + u64::from(h);
            let fraction = if us == 0 { String::new() } else { format!(".{us:06}") };
            format!("{sign}{hours:02}:{m:02}:{s:02}{fraction}").into()
        }
    }
}

async fn run_on(conn: &mut Conn, q: &Query) -> anyhow::Result<Table> {
    let ms = guard::timeout(q.timeout_ms).as_millis();
    // MySQL only; MariaDB rejects the variable and relies on KILL QUERY.
    let _ = conn.query_drop(format!("SET SESSION max_execution_time = {ms}")).await;
    if !q.allow_mutations {
        guard::require_read_statement(&q.sql)?;
        // The session setting also covers anything run after an implicit commit.
        conn.query_drop("SET SESSION TRANSACTION READ ONLY").await?;
        conn.query_drop("START TRANSACTION READ ONLY").await?;
    }
    let params = if q.params.is_empty() { Params::Empty } else { Params::Positional(q.params.iter().map(param).collect()) };
    let mut result = conn.exec_iter(q.sql.as_str(), params).await?;
    let meta = result.columns().unwrap_or_else(|| Vec::new().into());
    let columns: Vec<String> = meta.iter().map(|c| c.name_str().into_owned()).collect();
    if columns.is_empty() {
        let n = result.affected_rows();
        result.drop_result().await?;
        return Ok(value::affected(n));
    }
    let mut rows = Rows::new(q.row_limit);
    while let Some(row) = result.next().await? {
        let values = row.unwrap().into_iter().zip(meta.iter()).map(|(v, c)| decode(v, c)).collect();
        if !rows.push(values) && !q.allow_mutations {
            break;
        }
    }
    Ok(rows.into_table(columns))
}

pub(crate) async fn query(s: &Source, q: &Query) -> anyhow::Result<Table> {
    let opts = options(&s.url)?;
    let mut secrets = guard::secrets(&s.url);
    secrets.extend([opts.pass(), opts.user()].into_iter().flatten().filter(|x| !x.is_empty()).map(String::from));
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let limit = guard::timeout(q.timeout_ms);
    let canceller = Canceller::default();
    let slot = canceller.0.clone();
    let work = async {
        let mut conn = Conn::new(opts.clone()).await?;
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some((opts.clone(), conn.id()));
        let table = run_on(&mut conn, q).await?;
        // A truncated result is still streaming; leave the canceller armed and drop the connection.
        if !table.truncated {
            slot.lock().unwrap_or_else(|e| e.into_inner()).take();
            let _ = conn.disconnect().await;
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
        sql: "SELECT table_name, column_name, column_type FROM information_schema.columns \
              WHERE table_schema = DATABASE() ORDER BY table_name, ordinal_position"
            .into(),
        row_limit: 200_000,
        ..Default::default()
    };
    Ok(crate::postgres::group(query(s, &q).await?))
}
