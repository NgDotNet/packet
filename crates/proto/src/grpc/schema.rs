//! .proto compilation and example messages.
use anyhow::{Context, bail};
use prost_reflect::{DescriptorPool, FieldDescriptor, Kind, MessageDescriptor};
use serde_json::{Map, Value, json};
use std::path::PathBuf;

pub fn compile(proto_files: &[String], import_paths: &[String]) -> anyhow::Result<DescriptorPool> {
    if proto_files.is_empty() { bail!("add a .proto file or enable server reflection"); }
    let mut includes: Vec<PathBuf> = import_paths.iter().filter(|p| !p.is_empty()).map(PathBuf::from).collect();
    let mut files = vec![];
    for f in proto_files {
        if f.contains("://") { bail!("loading .proto from a URL is not supported; download {f} and add the file"); }
        let path = PathBuf::from(f);
        if !path.is_file() { bail!("proto file not found: {f}"); }
        if !includes.iter().any(|i| path.starts_with(i)) {
            includes.push(path.parent().filter(|p| !p.as_os_str().is_empty()).map_or_else(|| PathBuf::from("."), PathBuf::from));
        }
        files.push(path);
    }
    let set = protox::compile(&files, &includes).map_err(|e| anyhow::anyhow!("cannot compile .proto: {e}"))?;
    DescriptorPool::from_file_descriptor_set(set).context("invalid descriptors")
}

/// Pretty JSON with every field of `message` filled with a placeholder.
pub fn sample_json(message: &MessageDescriptor) -> String {
    serde_json::to_string_pretty(&sample(message, &mut vec![])).unwrap_or_else(|_| "{}".into())
}

fn sample(message: &MessageDescriptor, seen: &mut Vec<String>) -> Value {
    // well-known types have their own JSON forms
    match message.full_name() {
        "google.protobuf.Timestamp" => return json!("1970-01-01T00:00:00Z"),
        "google.protobuf.Duration" => return json!("1s"),
        "google.protobuf.FieldMask" => return json!(""),
        "google.protobuf.Struct" | "google.protobuf.Empty" => return json!({}),
        "google.protobuf.Value" => return Value::Null,
        "google.protobuf.ListValue" => return json!([]),
        "google.protobuf.Any" => return Value::Null,
        n if n.starts_with("google.protobuf.") && n.ends_with("Value") => {
            return message.get_field(1).map_or(Value::Null, |f| scalar(&f, seen));
        }
        n => {
            // one level of recursion is enough to show the shape
            if seen.iter().filter(|s| *s == n).count() >= 1 { return json!({}); }
            seen.push(n.to_string());
        }
    }
    let mut out = Map::new();
    let mut oneofs = vec![];
    for field in message.fields() {
        if let Some(o) = field.containing_oneof() {
            if oneofs.contains(&o.name().to_string()) { continue; }
            oneofs.push(o.name().to_string());
        }
        let value = if field.is_map() {
            let Kind::Message(entry) = field.kind() else { continue };
            let key = match entry.map_entry_key_field().kind() { Kind::String => "key", Kind::Bool => "false", _ => "0" };
            let mut m = Map::new();
            m.insert(key.into(), scalar(&entry.map_entry_value_field(), seen));
            Value::Object(m)
        } else if field.is_list() {
            json!([scalar(&field, seen)])
        } else {
            scalar(&field, seen)
        };
        out.insert(field.json_name().to_string(), value);
    }
    seen.pop();
    Value::Object(out)
}

fn scalar(field: &FieldDescriptor, seen: &mut Vec<String>) -> Value {
    match field.kind() {
        Kind::Message(m) => sample(&m, seen),
        Kind::Enum(e) => e.values().next().map_or(json!(0), |v| json!(v.name())),
        Kind::String => json!("string"),
        Kind::Bytes => json!("Ynl0ZXM="),
        Kind::Bool => json!(true),
        Kind::Double | Kind::Float => json!(1.5),
        Kind::Int64 | Kind::Uint64 | Kind::Sint64 | Kind::Fixed64 | Kind::Sfixed64 => json!("1"),
        _ => json!(1),
    }
}
