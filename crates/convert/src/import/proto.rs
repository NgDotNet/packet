//! `.proto` to gRPC requests. Compiles in memory; no files are read.
use super::Imported;
use crate::util::*;
use anyhow::{Result, bail};
use packet_core::*;
use prost_reflect::{FieldDescriptor, Kind, MessageDescriptor};
use protox::file::{ChainFileResolver, File, FileResolver, GoogleFileResolver};
use serde_json::{Map, Value, json};

pub fn looks_like(t: &str) -> bool {
    t.lines().any(|l| {
        let l = l.trim_start();
        l.starts_with("syntax = \"proto") || l.starts_with("syntax=\"proto") || (l.starts_with("service ") && l.contains('{')) || (l.starts_with("message ") && l.contains('{'))
    })
}

struct Memory {
    name: String,
    source: String,
}
impl FileResolver for Memory {
    fn open_file(&self, name: &str) -> Result<File, protox::Error> {
        if name == self.name {
            File::from_source(name, &self.source)
        } else {
            Err(protox::Error::file_not_found(name))
        }
    }
}

fn scalar_of(f: &FieldDescriptor, depth: usize, budget: &mut usize) -> Value {
    match f.kind() {
        Kind::Bool => json!(false),
        Kind::String => json!("string"),
        Kind::Bytes => json!(""),
        Kind::Double | Kind::Float => json!(0.0),
        Kind::Int64 | Kind::Uint64 | Kind::Sint64 | Kind::Fixed64 | Kind::Sfixed64 => json!("0"),
        Kind::Enum(e) => e.values().next().map_or(json!(0), |v| json!(v.name())),
        Kind::Message(m) => message(&m, depth + 1, budget),
        _ => json!(0),
    }
}

fn message(m: &MessageDescriptor, depth: usize, budget: &mut usize) -> Value {
    match m.full_name() {
        "google.protobuf.Timestamp" => return json!("2024-01-01T00:00:00Z"),
        "google.protobuf.Duration" => return json!("1s"),
        "google.protobuf.Struct" | "google.protobuf.Any" | "google.protobuf.Empty" => return json!({}),
        _ => {}
    }
    let mut o = Map::new();
    let mut oneofs = std::collections::HashSet::new();
    for f in m.fields() {
        if depth > 5 || *budget == 0 {
            break;
        }
        *budget -= 1;
        if let Some(g) = f.containing_oneof()
            && !oneofs.insert(g.name().to_owned())
        {
            continue;
        }
        let v = if f.is_map() {
            match f.kind() {
                Kind::Message(entry) => json!({ "key": scalar_of(&entry.map_entry_value_field(), depth, budget) }),
                _ => json!({}),
            }
        } else if f.is_list() {
            json!([scalar_of(&f, depth, budget)])
        } else {
            scalar_of(&f, depth, budget)
        };
        o.insert(f.json_name().to_owned(), v);
    }
    Value::Object(o)
}

fn request(file: &str, service: &str, method: &str, msg: String, streaming: &str, docs: String) -> Item {
    let docs = if streaming.is_empty() { docs } else { format!("{streaming} streaming RPC.\n{docs}").trim_end().to_owned() };
    Item::Request(Box::new(Request {
        name: method.into(),
        method: "POST".into(),
        url: "{{grpcHost}}".into(),
        docs,
        protocol: Protocol::Grpc { proto_files: vec![file.into()], import_paths: vec![], use_reflection: false, method: format!("{service}/{method}"), message: msg, metadata: vec![], tls: false },
        ..Default::default()
    }))
}

fn streaming(client: bool, server: bool) -> &'static str {
    match (client, server) {
        (true, true) => "Bidirectional",
        (true, false) => "Client",
        (false, true) => "Server",
        _ => "",
    }
}

pub fn import(file_name: &str, text: &str) -> Result<Imported> {
    if text.len() > 4 << 20 {
        bail!(".proto file is too large");
    }
    // the parser recurses per nested message/option block
    if nesting_depth(&text.replace("//", " #")) > 40 {
        bail!(".proto file is nested too deeply");
    }
    let base = file_name.rsplit(['/', '\\']).next().filter(|n| !n.is_empty()).unwrap_or("input.proto").to_owned();
    let mut w = vec![];
    let mut c = Collection { name: super::stem(&base), variables: vec![var("grpcHost", "localhost:50051")], ..Default::default() };

    let mut chain = ChainFileResolver::new();
    chain.add(GoogleFileResolver::new());
    chain.add(Memory { name: base.clone(), source: text.to_owned() });
    let mut compiler = protox::Compiler::with_file_resolver(chain);
    compiler.include_source_info(true);
    match compiler.open_file(&base) {
        Ok(_) => {
            let pool = compiler.descriptor_pool();
            let (mut count, mut output) = (0, 0);
            'services: for service in pool.services() {
                for m in service.methods() {
                    count += 1;
                    if count > 2_000 || output > 16 << 20 {
                        w.push("the file is too large; only part of it was imported".into());
                        break 'services;
                    }
                    let mut budget = 400;
                    let sample = message(&m.input(), 0, &mut budget);
                    let text = pretty(&sample);
                    output += text.len();
                    let item = request(&base, service.full_name(), m.name(), text, streaming(m.is_client_streaming(), m.is_server_streaming()), String::new());
                    insert_at(&mut c.items, &[service.name().to_owned()], item);
                }
            }
        }
        Err(e) => {
            w.push(format!("could not fully compile the file ({e}); request messages are left empty"));
            scan(&base, text, &mut c);
        }
    }
    if c.items.is_empty() {
        bail!("no gRPC services found in the .proto file{}", w.first().map(|m| format!(": {m}")).unwrap_or_default());
    }
    Ok(Imported::one("proto", c, w))
}

/// Fallback when imports are unavailable: pick up `service`/`rpc` declarations textually.
fn scan(file: &str, text: &str, c: &mut Collection) {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?m)\bpackage\s+([\w.]+)\s*;|\bservice\s+(\w+)|\brpc\s+(\w+)\s*\(\s*(stream\s+)?[\w.]+\s*\)\s*returns\s*\(\s*(stream\s+)?[\w.]+\s*\)").expect("static regex")
    });
    static COMMENTS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"(?s)//[^\n]*|/\*.*?\*/").expect("static regex"));
    let clean = COMMENTS.replace_all(text, " ");
    let (mut pkg, mut service) = (String::new(), String::new());
    for m in RE.captures_iter(&clean).take(2000) {
        if let Some(p) = m.get(1) {
            pkg = format!("{}.", p.as_str());
        } else if let Some(s) = m.get(2) {
            service = s.as_str().into();
        } else if let Some(r) = m.get(3) {
            let item = request(file, &format!("{pkg}{service}"), r.as_str(), "{}".into(), streaming(m.get(4).is_some(), m.get(5).is_some()), String::new());
            insert_at(&mut c.items, std::slice::from_ref(&service), item);
        }
    }
}
