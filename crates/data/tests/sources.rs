use packet_data::{ExportOptions, Kind, Query, Source, Table, export, export_with, introspect, query};
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write(d: &std::path::Path, name: &str, body: &[u8]) -> String {
    let p = d.join(name);
    std::fs::write(&p, body).unwrap();
    p.to_str().unwrap().into()
}

fn src(kind: Kind, url: &str) -> Source {
    Source { kind, url: url.into(), ..Default::default() }
}

fn q(sql: &str) -> Query {
    Query { sql: sql.into(), ..Default::default() }
}

fn write_q(sql: &str) -> Query {
    Query { sql: sql.into(), allow_mutations: true, ..Default::default() }
}

async fn run(s: &[Source], sql: &str) -> Table {
    query(s, &q(sql)).await.unwrap_or_else(|e| panic!("{sql}: {e:#}"))
}

async fn err(s: &[Source], q: Query) -> String {
    format!("{:#}", query(s, &q).await.expect_err(&q.sql))
}

#[tokio::test]
async fn csv_types_and_parameters() {
    let d = dir("csv");
    let p = write(&d, "my people.csv", b"\xef\xbb\xbfid,zip,score,ok,note,big,id\n1,007,1.5,true,\"a,b\",99999999999999999999,x\n2,100,2,FALSE,,1,\n3,,,,c\n");
    let s = [src(Kind::Csv, &p)];
    let t = run(&s, "select * from my_people order by id").await;
    assert_eq!(t.columns, ["id", "zip", "score", "ok", "note", "big", "id_2"]);
    assert_eq!(t.rows[0], vec![json!(1), json!("007"), json!(1.5), json!(true), json!("a,b"), json!("99999999999999999999"), json!("x")]);
    assert_eq!(t.rows[1][2], json!(2.0));
    assert_eq!(t.rows[1][3], json!(false));
    assert_eq!(t.rows[2][1..4], [json!(""), Value::Null, Value::Null]);
    let info = introspect(&s[0]).await.unwrap();
    assert_eq!(info[0].name, "my_people");
    let types: Vec<&str> = info[0].columns.iter().map(|c| c.1.as_str()).collect();
    assert_eq!(types, ["INTEGER", "TEXT", "REAL", "BOOLEAN", "TEXT", "TEXT", "TEXT"]);

    let mut p = q("select id from my_people where score > ? and note = ?");
    p.params = vec![json!(1), json!("a,b")];
    assert_eq!(query(&s, &p).await.unwrap().rows, vec![vec![json!(1)]]);

    let tsv = write(&d, "t.tsv", b"a\tb\n1\t2\n");
    assert_eq!(run(&[src(Kind::Csv, &tsv)], "select a+b from t").await.rows[0][0], json!(3));
    let mut semi = src(Kind::Csv, &write(&d, "s.csv", b"a;b\n1;2;3\n"));
    semi.delimiter = ";".into();
    assert!(err(&[semi], q("select 1")).await.contains("row 2 has 3 fields"));
}

#[tokio::test]
async fn json_paths_and_joins_across_files() {
    let d = dir("json");
    let users = write(&d, "users.json", br#"{"data":{"items":[{"id":1,"name":"ann","tags":["a"]},{"id":2,"name":"bo","active":true}]}}"#);
    let orders = write(&d, "orders.csv", b"user_id,total\n1,10\n1,5\n2,7\n");
    let mut u = src(Kind::Json, &users);
    u.json_path = "$.data.items".into();
    u.table = "u".into();
    let s = [u.clone(), src(Kind::Csv, &orders)];
    let t = run(&s, "select name, sum(total), tags, active from u join orders on orders.user_id = u.id group by u.id order by u.id").await;
    assert_eq!(t.rows[0], vec![json!("ann"), json!(15), json!("[\"a\"]"), Value::Null]);
    assert_eq!(t.rows[1], vec![json!("bo"), json!(7), Value::Null, json!(true)]);

    u.json_path = "$.data.items[*].name".into();
    assert_eq!(run(std::slice::from_ref(&u), "select value from u").await.rows.len(), 2);
    u.json_path = "$.nope".into();
    assert!(err(std::slice::from_ref(&u), q("select 1")).await.contains("matched nothing"));
    u.json_path = String::new();
    assert_eq!(run(&[u], "select * from u").await.columns, ["data"]);

    let same = [src(Kind::Csv, &orders), src(Kind::Csv, &orders)];
    assert!(err(&same, q("select 1")).await.contains("table name"));
    let mixed = [src(Kind::Csv, &orders), src(Kind::Sqlite, "x.db")];
    assert!(err(&mixed, q("select 1")).await.contains("queried alone"));
}

fn xlsx(path: &str) {
    let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let ns = "http://schemas.openxmlformats.org";
    let files = [
        ("[Content_Types].xml", format!(r#"<Types xmlns="{ns}/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/></Types>"#)),
        ("_rels/.rels", format!(r#"<Relationships xmlns="{ns}/package/2006/relationships"><Relationship Id="rId1" Type="{ns}/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#)),
        ("xl/workbook.xml", format!(r#"<workbook xmlns="{ns}/spreadsheetml/2006/main" xmlns:r="{ns}/officeDocument/2006/relationships"><sheets><sheet name="First" sheetId="1" r:id="rId1"/><sheet name="Second" sheetId="2" r:id="rId2"/></sheets></workbook>"#)),
        ("xl/_rels/workbook.xml.rels", format!(r#"<Relationships xmlns="{ns}/package/2006/relationships"><Relationship Id="rId1" Type="{ns}/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="{ns}/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/></Relationships>"#)),
        ("xl/worksheets/sheet1.xml", format!(r#"<worksheet xmlns="{ns}/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>n</t></is></c><c r="B1" t="inlineStr"><is><t>label</t></is></c><c r="C1" t="inlineStr"><is><t>flag</t></is></c></row><row r="2"><c r="A2"><v>3</v></c><c r="B2" t="inlineStr"><is><t>three</t></is></c><c r="C2" t="b"><v>1</v></c></row><row r="3"><c r="A3"><v>4</v></c></row></sheetData></worksheet>"#)),
        ("xl/worksheets/sheet2.xml", format!(r#"<worksheet xmlns="{ns}/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>other</t></is></c></row><row r="2"><c r="A2"><v>2.5</v></c></row></sheetData></worksheet>"#)),
    ];
    for (name, body) in files {
        z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(body.as_bytes()).unwrap();
    }
    z.finish().unwrap();
}

#[tokio::test]
async fn xlsx_sheets() {
    let p = dir("xlsx").join("book.xlsx").to_str().unwrap().to_string();
    xlsx(&p);
    let mut s = src(Kind::Xlsx, &p);
    let t = run(std::slice::from_ref(&s), "select * from book").await;
    assert_eq!(t.columns, ["n", "label", "flag"]);
    assert_eq!(t.rows, vec![vec![json!(3), json!("three"), json!(true)], vec![json!(4), Value::Null, Value::Null]]);
    s.sheet = "Second".into();
    assert_eq!(run(std::slice::from_ref(&s), "select other from book").await.rows[0][0], json!(2.5));
    s.sheet = "Missing".into();
    assert!(err(&[s], q("select 1")).await.contains("Missing"));
}

fn database(d: &std::path::Path) -> String {
    let p = d.join("db.sqlite").to_str().unwrap().to_string();
    let c = rusqlite::Connection::open(&p).unwrap();
    c.execute_batch("create table t(id integer primary key, name text, b blob); insert into t values (1,'a',x'0102'),(2,'b',null),(3,'c',null); create view v as select name from t;").unwrap();
    p
}

#[tokio::test]
async fn sqlite_read_only_is_enforced_by_the_engine() {
    let d = dir("ro");
    let p = database(&d);
    let s = [src(Kind::Sqlite, &p)];
    let before = std::fs::read(&p).unwrap();
    let other = d.join("made-by-query.db");
    let other = other.to_str().unwrap();
    for sql in [
        "delete from t".to_string(),
        "update t set name='z'".into(),
        "insert into t(name) values('z')".into(),
        "with x as (select 1) delete from t".into(),
        "/* select */ drop table t".into(),
        "create table n(a)".into(),
        "create temp table n(a)".into(),
        format!("attach database '{other}' as o"),
        format!("vacuum into '{other}'"),
        "vacuum".into(),
        "pragma query_only=off".into(),
        "pragma journal_mode=wal".into(),
        "pragma user_version=9".into(),
        "begin".into(),
        "select load_extension('x')".into(),
    ] {
        err(&s, q(&sql)).await;
    }
    assert!(err(&s, q("delete from t")).await.contains("read-only"));
    err(&s, q("select 1; delete from t")).await;
    assert!(err(&s, write_q("select 1; delete from t")).await.contains("one statement"));
    assert!(!std::path::Path::new(other).exists());
    assert_eq!(std::fs::read(&p).unwrap(), before);
    assert_eq!(run(&s, "with x as (select count(*) c from t) select c from x").await.rows[0][0], json!(3));
    assert_eq!(run(&s, "pragma table_info(t)").await.rows.len(), 3);
    assert_eq!(run(&s, "select b from t where id=1").await.rows[0][0], json!("base64:AQI="));
}

#[tokio::test]
async fn sqlite_mutations_limits_and_introspection() {
    let d = dir("rw");
    let p = database(&d);
    let s = [src(Kind::Sqlite, &p)];
    let t = query(&s, &write_q("update t set name='z' where id>1")).await.unwrap();
    assert_eq!((t.columns[0].as_str(), &t.rows[0][0]), ("rows_affected", &json!(2)));
    assert_eq!(run(&s, "select name from t where id=3").await.rows[0][0], json!("z"));
    let other = d.join("o.db");
    for sql in ["attach database '{}' as o", "vacuum into '{}'"] {
        err(&s, write_q(&sql.replace("{}", other.to_str().unwrap()))).await;
    }
    assert!(!other.exists());
    query(&s, &write_q("vacuum")).await.unwrap();

    let mut limited = q("select id from t order by id");
    limited.row_limit = 2;
    let t = query(&s, &limited).await.unwrap();
    assert!(t.truncated && t.rows.len() == 2);
    limited.row_limit = 3;
    assert!(!query(&s, &limited).await.unwrap().truncated);

    let info = introspect(&s[0]).await.unwrap();
    assert_eq!(info.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["t", "v"]);
    assert_eq!(info[0].columns[1], ("name".into(), "TEXT".into()));

    let missing = d.join("none.db");
    assert!(err(&[src(Kind::Sqlite, missing.to_str().unwrap())], write_q("select 1")).await.contains("not found"));
    assert!(!missing.exists());
}

#[tokio::test]
async fn file_sources_never_change_the_file() {
    let d = dir("copy");
    let p = write(&d, "f.csv", b"a\n1\n2\n");
    let s = [src(Kind::Csv, &p)];
    assert!(err(&s, q("delete from f")).await.contains("read-only"));
    let t = query(&s, &write_q("delete from f")).await.unwrap();
    assert_eq!(t.rows[0][0], json!(2));
    assert_eq!(std::fs::read(&p).unwrap(), b"a\n1\n2\n");
    assert!(err(&[], q("select 1")).await.contains("no data source"));
}

const ENDLESS: &str = "with recursive r(x) as (select 1 union all select x+1 from r) select count(*) from r";

#[tokio::test]
async fn timeout_interrupts_the_statement() {
    let p = database(&dir("timeout"));
    let mut slow = q(ENDLESS);
    slow.timeout_ms = 200;
    let start = Instant::now();
    assert!(err(&[src(Kind::Sqlite, &p)], slow).await.contains("timed out after 200 ms"));
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn dropping_the_future_cancels_the_statement() {
    let p = database(&dir("drop"));
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let mut slow = q(ENDLESS);
        slow.timeout_ms = 600_000;
        let s = [src(Kind::Sqlite, &p)];
        assert!(tokio::time::timeout(Duration::from_millis(200), query(&s, &slow)).await.is_err());
    });
    // Runtime shutdown waits for blocking tasks, so this hangs if the query kept running.
    let start = Instant::now();
    drop(rt);
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn export_formats() {
    let t = Table {
        columns: vec!["=h".into(), "a".into(), "a".into()],
        rows: vec![vec![json!("=1+1"), json!(-2), Value::Null], vec![json!("x,\"y\""), json!({"k":1}), json!("@z")]],
        ..Default::default()
    };
    assert_eq!(export(&t, "csv").unwrap(), "=h,a,a\n=1+1,-2,\n\"x,\"\"y\"\"\",\"{\"\"k\"\":1}\",@z\n");
    let guarded = export_with(&t, "CSV", ExportOptions { guard_formulas: true }).unwrap();
    assert!(guarded.starts_with("'=h,a,a\n'=1+1,-2,\n"), "{guarded}");
    assert!(guarded.ends_with("'@z\n"));
    let j: Value = serde_json::from_str(&export(&t, "json").unwrap()).unwrap();
    assert_eq!(j[0]["a"], json!(-2));
    assert_eq!(j[1]["a_2"], json!("@z"));
    assert!(export(&t, "xml").is_err());
}
