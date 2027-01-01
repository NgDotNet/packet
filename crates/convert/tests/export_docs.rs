mod common;
use packet_convert::{docs, export, import};
use packet_core::*;

#[test]
fn collection_round_trips() {
    let c = common::collection();
    let text = export::collection_v21(&c);
    assert!(text.contains("\n\t\"info\""));
    let i = import::import("c.collection.json", &text).unwrap();
    assert!(i.warnings.is_empty(), "{:?}", i.warnings);
    let back = &i.collections[0];
    for (a, b) in c.items.iter().zip(&back.items) {
        assert_eq!(a, b);
    }
    assert_eq!(&c, back);
}

#[test]
fn environment_round_trips_without_leaking_current_values() {
    let e = Environment { id: "e".into(), name: "Dev".into(), variables: vec![
        Variable { key: "a".into(), value: "local-only".into(), initial: "shared".into(), ..Default::default() },
        Variable { key: "b".into(), value: "2".into(), initial: "2".into(), secret: true, enabled: false, ..Default::default() },
        Variable { key: "c".into(), value: "local-secret".into(), secret: true, ..Default::default() },
    ], ..Default::default() };
    let text = export::environment(&e);
    assert!(!text.contains("local-only"));
    let back = &import::import("e.json", &text).unwrap().environments[0];
    assert_eq!((back.name.as_str(), &back.variables[1]), ("Dev", &e.variables[1]));
    assert!(!text.contains("local-secret"));
    assert_eq!(import::import("g.json", &export::globals(&e.variables)).unwrap().globals.len(), 3);
}

#[test]
fn openapi_export_reimports() {
    let spec = export::openapi(&common::collection());
    let v: serde_json::Value = serde_json::from_str(&spec).unwrap();
    assert_eq!(v["openapi"], "3.0.3");
    assert_eq!(v["servers"][0]["url"], "https://api.test");
    let op = &v["paths"]["/v1/users/{uid}"]["post"];
    assert_eq!(op["parameters"][0]["in"], "path");
    assert_eq!(op["responses"]["200"]["content"]["application/json"]["example"]["a"], 1);
    let i = import::import("api.json", &spec).unwrap();
    assert!(!i.collections[0].items.is_empty());
    packet_convert::lint::openapi(&spec, None).unwrap();
}

#[test]
fn documentation_is_escaped_and_redacted() {
    let mut c = common::collection();
    c.name = "<img src=x onerror=1>".into();
    let secret = format!("ghp_{}", "a1B2".repeat(9));
    if let Item::Request(r) = &mut c.items[0] {
        r.headers.push(KeyValue::new("Authorization", "Bearer literal-secret"));
        r.body = Body::Raw { lang: RawLang::Json, text: format!("{{\"k\":\"{secret}\"}} ```") };
    }
    let html = docs::html(&c);
    assert!(!html.contains("<img src=x") && !html.contains("<script>alert") && !html.contains("\"onmouseover"));
    assert!(!html.contains(&secret) && !html.contains("literal-secret"));
    assert!(html.contains("prefers-color-scheme") && html.contains("type=\"search\"") && html.contains("Python - Requests"));
    let md = docs::markdown(&c);
    assert!(!md.contains(&secret) && !md.contains("literal-secret"));
    assert!(md.contains("# &lt;img") && md.contains("````json"), "fence grows past inner backticks");
    assert!(!md.contains("| s |"), "disabled variables are omitted");
}
