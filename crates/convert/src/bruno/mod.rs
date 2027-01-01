//! The `.bru` and OpenCollection YAML layouts. Both are read into, and written from, the shape of
//! Bruno's JSON export, so that only one mapping to and from the Packet model exists.
pub mod bru;
mod bru_write;
pub mod oc;

use serde_json::{Map, Value};

/// Adds `value` under `key` unless it is empty (null, "", [] or {}).
pub fn put(o: &mut Value, key: &str, value: impl Into<Value>) {
    let value = value.into();
    let empty = match &value {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(m) => m.is_empty(),
        _ => false,
    };
    if !empty && let Some(m) = object(o) {
        m.insert(key.into(), value);
    }
}

/// Extends the array under `key` without copying what is already there.
pub fn append(o: &mut Value, key: &str, values: impl IntoIterator<Item = Value>) {
    if let Some(m) = object(o)
        && let Some(list) = m.entry(key).or_insert_with(|| Value::Array(vec![])).as_array_mut()
    {
        list.extend(values);
    }
}

/// The value as an object, turning null into one.
pub fn object(v: &mut Value) -> Option<&mut Map<String, Value>> {
    if v.is_null() {
        *v = Value::Object(Map::new());
    }
    v.as_object_mut()
}

/// JSON key of the settings object for an auth mode.
pub fn auth_key(mode: &str) -> &str {
    if mode == "akamai-edgegrid" { "akamaiEdgegrid" } else { mode }
}

pub const OAUTH_EXTRA: [(&str, &str); 3] = [("authorization", "auth_req"), ("token", "access_token_req"), ("refresh", "refresh_token_req")];
