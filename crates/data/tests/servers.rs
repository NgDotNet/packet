//! What can be checked for database servers without a real server.
use packet_data::{Kind, Query, Source, introspect, query};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn src(kind: Kind, url: String) -> Source {
    Source { kind, url, ..Default::default() }
}

async fn error(s: &Source, timeout_ms: u64) -> String {
    let q = Query { sql: "select 1".into(), timeout_ms, ..Default::default() };
    let e = query(std::slice::from_ref(s), &q).await.expect_err("no server");
    format!("{e:#} {e:?}")
}

fn assert_clean(msg: &str) {
    for secret in ["s3cretpw", "s3cret%70w", "adminuser"] {
        assert!(!msg.contains(secret), "credential in error: {msg}");
    }
}

#[tokio::test]
async fn refused_and_invalid_urls_hide_credentials() {
    let port = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    for (kind, scheme) in [(Kind::Postgres, "postgres"), (Kind::Mysql, "mysql")] {
        for url in [
            format!("{scheme}://adminuser:s3cret%70w@127.0.0.1:{port}/db"),
            format!("{scheme}://adminuser:s3cretpw@127.0.0.1:notaport/db"),
            format!("{scheme}://adminuser:s3cretpw@127.0.0.1/db?bogus=s3cretpw"),
        ] {
            let s = src(kind, url);
            assert_clean(&error(&s, 2000).await);
            assert_clean(&format!("{:#}", introspect(&s).await.expect_err("no server")));
        }
    }
    let insecure = src(Kind::Mysql, "mysql://u:p@127.0.0.1/db?require_ssl=true&verify_ca=false".into());
    assert!(error(&insecure, 1000).await.contains("not supported"));
}

#[tokio::test]
async fn server_messages_are_scrubbed() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut c, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 1024];
        let _ = c.read(&mut buf).await;
        let fields = b"SFATAL\0VFATAL\0C28P01\0Mno access for adminuser with s3cretpw\0\0";
        let mut reply = vec![b'E'];
        reply.extend((fields.len() as u32 + 4).to_be_bytes());
        reply.extend(fields);
        let _ = c.write_all(&reply).await;
        let _ = c.read(&mut buf).await;
    });
    let s = src(Kind::Postgres, format!("postgres://adminuser:s3cretpw@127.0.0.1:{port}/db?sslmode=disable"));
    let msg = error(&s, 3000).await;
    assert!(msg.contains("no access for *** with ***"), "{msg}");
}

#[tokio::test]
async fn silent_server_times_out() {
    for (kind, scheme) in [(Kind::Postgres, "postgres"), (Kind::Mysql, "mysql")] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let _held = listener.accept().await;
            std::future::pending::<()>().await;
        });
        let start = Instant::now();
        let msg = error(&src(kind, format!("{scheme}://u:p@127.0.0.1:{port}/db")), 300).await;
        assert!(msg.contains("timed out"), "{msg}");
        assert!(start.elapsed() < Duration::from_secs(3));
        server.abort();
    }
}
