//! SQLite files and the in-memory database behind file sources.
use crate::files::{self, quote};
use crate::guard;
use crate::value::{self, Rows};
use crate::{Kind, Query, Source, Table, TableInfo};
use anyhow::{Context, bail};
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::limits::Limit;
use rusqlite::types::{Value as Sql, ValueRef};
use rusqlite::{Connection, InterruptHandle, OpenFlags};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone)]
struct Stop {
    cancelled: Arc<AtomicBool>,
    deadline: Instant,
    handle: Arc<Mutex<Option<InterruptHandle>>>,
}

impl Stop {
    fn now(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed) || Instant::now() >= self.deadline
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            h.interrupt();
        }
    }

    fn watch(&self, db: &mut Connection) -> anyhow::Result<()> {
        *self.handle.lock().unwrap_or_else(|e| e.into_inner()) = Some(db.get_interrupt_handle());
        let s = self.clone();
        db.progress_handler(1000, Some(move || s.now()))?;
        Ok(())
    }
}

struct CancelOnDrop(Stop);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Runs `work` on a blocking thread, interrupting SQLite on timeout or when the caller goes away.
async fn run<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce(&Stop) -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    let stop = Stop { cancelled: Default::default(), deadline: Instant::now() + limit, handle: Default::default() };
    let guard_ = CancelOnDrop(stop.clone());
    let inner = stop.clone();
    let mut task = tokio::task::spawn_blocking(move || {
        work(&inner).map_err(|e| if inner.now() { guard::timed_out(limit) } else { e })
    });
    let result = match tokio::time::timeout(limit, &mut task).await {
        Ok(joined) => joined.context("query worker failed")?,
        Err(_) => {
            stop.cancel();
            // If it finished anyway (for example a commit just landed), report what happened.
            match tokio::time::timeout(Duration::from_secs(2), task).await {
                Ok(joined) => joined.context("query worker failed")?,
                Err(_) => Err(guard::timed_out(limit)),
            }
        }
    };
    drop(guard_);
    result
}

fn open_file(s: &Source, write: bool, limit: Duration) -> anyhow::Result<Connection> {
    let path = s.url.strip_prefix("sqlite://").or_else(|| s.url.strip_prefix("sqlite:")).unwrap_or(&s.url);
    if !std::fs::metadata(path).is_ok_and(|m| m.is_file()) {
        bail!("SQLite file not found: {path}");
    }
    let access = if write { OpenFlags::SQLITE_OPEN_READ_WRITE } else { OpenFlags::SQLITE_OPEN_READ_ONLY };
    // No SQLITE_OPEN_URI: the path must not be able to change the open mode.
    let db = Connection::open_with_flags(path, access | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .with_context(|| format!("cannot open {path}"))?;
    db.busy_timeout(limit.min(Duration::from_secs(5)))?;
    Ok(db)
}

fn open(sources: &[Source], write: bool, limit: Duration, stop: &Stop) -> anyhow::Result<Connection> {
    let db = if sources[0].kind == Kind::Sqlite {
        let mut db = open_file(&sources[0], write, limit)?;
        stop.watch(&mut db)?;
        db
    } else {
        let mut db = Connection::open_in_memory()?;
        stop.watch(&mut db)?;
        files::load(&mut db, sources, &|| stop.now())?;
        db
    };
    Ok(db)
}

fn authorize(write: bool, ctx: AuthContext<'_>) -> Authorization {
    let allow = match ctx.action {
        // An empty name is VACUUM's private scratch database; anything else reaches the filesystem.
        AuthAction::Attach { filename } => write && filename.is_empty(),
        AuthAction::Detach { .. } => write,
        AuthAction::Function { function_name } => !function_name.eq_ignore_ascii_case("load_extension"),
        _ if write => true,
        AuthAction::Select | AuthAction::Read { .. } | AuthAction::Recursive => true,
        AuthAction::Pragma { pragma_name, pragma_value } => {
            let name = pragma_name.to_ascii_lowercase();
            // These take an argument that only selects what to read.
            let lookup = ["table_info", "table_xinfo", "index_list", "index_info", "index_xinfo", "foreign_key_list"];
            let plain = [
                "database_list", "table_list", "collation_list", "compile_options", "data_version",
                "encoding", "page_count", "page_size", "schema_version", "user_version", "application_id",
                "freelist_count", "journal_mode",
            ];
            lookup.contains(&name.as_str()) || (pragma_value.is_none() && plain.contains(&name.as_str()))
        }
        _ => false,
    };
    if allow { Authorization::Allow } else { Authorization::Deny }
}

fn harden(db: &mut Connection, write: bool) -> anyhow::Result<()> {
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, 64 << 20)?;
    if !write {
        db.execute_batch("PRAGMA query_only = ON")?;
        db.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?;
    }
    db.authorizer(Some(move |ctx: AuthContext<'_>| authorize(write, ctx)))?;
    Ok(())
}

fn param(v: &Value) -> Sql {
    match v {
        Value::Null => Sql::Null,
        Value::Bool(b) => Sql::Integer((*b).into()),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => Sql::Integer(i),
            (None, Some(f)) if !n.is_u64() => Sql::Real(f),
            _ => Sql::Text(n.to_string()),
        },
        Value::String(s) => Sql::Text(s.clone()),
        nested => Sql::Text(nested.to_string()),
    }
}

fn execute(db: &Connection, q: &Query) -> anyhow::Result<Table> {
    let explain_error = |e: rusqlite::Error| {
        let denied = matches!(&e, rusqlite::Error::SqliteFailure(f, _) if matches!(
            f.code,
            rusqlite::ErrorCode::AuthorizationForStatementDenied | rusqlite::ErrorCode::ReadOnly
        ));
        match e {
            rusqlite::Error::MultipleStatement => anyhow::anyhow!("only one statement can be run at a time"),
            rusqlite::Error::Empty => anyhow::anyhow!("the query is empty"),
            e if denied && !q.allow_mutations => {
                anyhow::anyhow!("not allowed in a read-only query (enable mutations to change data): {e}")
            }
            e => e.into(),
        }
    };
    let mut stmt = db.prepare(&q.sql).map_err(explain_error)?;
    if !q.allow_mutations && !stmt.readonly() {
        bail!("not allowed in a read-only query (enable mutations to change data)");
    }
    let columns: Vec<String> = stmt.column_names().map(String::from).collect();
    let boolean: Vec<bool> = stmt.columns().map(|c| c.decl_type() == Some("BOOLEAN")).collect();
    let params = rusqlite::params_from_iter(q.params.iter().map(param));
    if columns.is_empty() {
        let n = stmt.execute(params).map_err(explain_error)?;
        return Ok(value::affected(n as u64));
    }
    let mut out = Rows::new(q.row_limit);
    let mut rows = stmt.query(params).map_err(explain_error)?;
    while let Some(row) = rows.next().map_err(explain_error)? {
        let mut values = Vec::with_capacity(columns.len());
        for (i, is_bool) in boolean.iter().enumerate() {
            values.push(match row.get_ref(i)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(v @ (0 | 1)) if *is_bool => Value::Bool(v == 1),
                ValueRef::Integer(v) => v.into(),
                ValueRef::Real(f) => value::float(f),
                ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned().into(),
                ValueRef::Blob(b) => value::binary(b),
            });
        }
        if !out.push(values) {
            break;
        }
    }
    Ok(out.into_table(columns))
}

pub(crate) async fn query(sources: &[Source], q: &Query) -> anyhow::Result<Table> {
    let (sources, q) = (sources.to_vec(), q.clone());
    let limit = guard::timeout(q.timeout_ms);
    run(limit, move |stop| {
        let mut db = open(&sources, q.allow_mutations, limit, stop)?;
        harden(&mut db, q.allow_mutations)?;
        execute(&db, &q)
    })
    .await
}

pub(crate) async fn introspect(s: &Source) -> anyhow::Result<Vec<TableInfo>> {
    let sources = [s.clone()];
    let limit = guard::timeout(0);
    run(limit, move |stop| {
        let db = open(&sources, false, limit, stop)?;
        let names: Vec<String> = db
            .prepare("SELECT name FROM sqlite_schema WHERE type IN ('table','view') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let mut out = Vec::new();
        for name in names {
            // A view over a dropped table cannot be described; list it without columns.
            let columns = db
                .prepare(&format!("PRAGMA table_info({})", quote(&name)))
                .and_then(|mut st| st.query_map([], |r| Ok((r.get(1)?, r.get(2)?)))?.collect())
                .unwrap_or_default();
            out.push(TableInfo { name, columns });
        }
        Ok(out)
    })
    .await
}
