//! Model <-> compact value: fields equal to their type's default are left out. Loading restores them through `serde(default)`.
use std::{any::TypeId, cell::RefCell, collections::HashMap, rc::Rc};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use crate::model::*;

type Obj = Map<String, Value>;

/// Building a default costs more than comparing with it (`Request` makes an id), so each is built once.
fn prune<T: Serialize + Default + 'static>(o: &mut Obj, keep: &[&str]) {
    thread_local!(static DEFAULTS: RefCell<HashMap<TypeId, Rc<Obj>>> = Default::default());
    let def = DEFAULTS.with(|d| d.borrow_mut().entry(TypeId::of::<T>()).or_insert_with(|| Rc::new(object(&T::default()))).clone());
    o.retain(|k, v| keep.contains(&k.as_str()) || def.get(k) != Some(v));
}
fn each(o: &mut Obj, key: &str, f: fn(&mut Obj)) {
    match o.get_mut(key) {
        Some(Value::Array(a)) => a.iter_mut().filter_map(Value::as_object_mut).for_each(f),
        Some(Value::Object(x)) => f(x),
        _ => {}
    }
}
fn kv(o: &mut Obj) { prune::<KeyValue>(o, &["key", "value"]) }
fn variable(o: &mut Obj) { prune::<Variable>(o, &["key", "value"]) }
fn part(o: &mut Obj) { prune::<FormPart>(o, &["key"]) }
fn capture(o: &mut Obj) { prune::<Capture>(o, &["name", "expr"]) }
fn assertion(o: &mut Obj) { prune::<Assertion>(o, &["expr", "op"]) }
fn rule(o: &mut Obj) { prune::<MockRule>(o, &[]) }
fn settings(o: &mut Obj) { prune::<RequestSettings>(o, &[]) }
fn scripts(o: &mut Obj) { prune::<Scripts>(o, &[]) }
fn token(o: &mut Obj) { prune::<OAuth2Token>(o, &[]) }
fn topic(o: &mut Obj) { prune::<MqttTopic>(o, &["topic"]) }
fn cert(o: &mut Obj) { prune::<ClientCert>(o, &[]) }
fn proxy(o: &mut Obj) { prune::<ProxySettings>(o, &[]) }
fn spec(o: &mut Obj) { prune::<SpecLink>(o, &["source"]) }
fn example(o: &mut Obj) {
    each(o, "headers", kv);
    each(o, "rules", rule);
    prune::<Example>(o, &["id", "name", "status"]);
}
fn oauth(o: &mut Obj) {
    each(o, "token", token);
    if o.get("token").and_then(Value::as_object).is_some_and(Obj::is_empty) { o.remove("token"); }
    for k in ["auth_params", "token_params", "refresh_params"] { each(o, k, kv); }
    prune::<OAuth2>(o, &["grant"]);
}
fn auth(o: &mut Obj) { each(o, "config", oauth) }
fn body(o: &mut Obj) { each(o, "parts", part); each(o, "fields", kv); }
fn protocol(o: &mut Obj) { each(o, "metadata", kv); each(o, "topics", topic); }

/// Fields shared by requests, folders and collections.
fn common(o: &mut Obj) {
    each(o, "headers", kv);
    each(o, "variables", variable);
    each(o, "captures", capture);
    each(o, "auth", auth);
    each(o, "scripts", scripts);
    each(o, "settings", settings);
    o.retain(|k, v| !(matches!(k.as_str(), "scripts" | "settings") && v.as_object().is_some_and(Obj::is_empty)));
}
fn object<T: Serialize>(v: &T) -> Obj { match serde_json::to_value(v) { Ok(Value::Object(o)) => o, _ => Obj::new() } }

pub fn request(r: &Request) -> Obj {
    let mut o = object(r);
    common(&mut o);
    each(&mut o, "params", kv);
    each(&mut o, "path_vars", kv);
    each(&mut o, "asserts", assertion);
    each(&mut o, "examples", example);
    each(&mut o, "body", body);
    each(&mut o, "protocol", protocol);
    prune::<Request>(&mut o, &["id", "name", "method"]);
    o
}
/// `items` must be empty here unless they are to be stored inline.
pub fn folder(f: &Folder) -> Obj {
    let mut o = object(f);
    common(&mut o);
    prune::<Folder>(&mut o, &["id", "name"]);
    o
}
pub fn collection(c: &Collection) -> Obj {
    let mut o = object(c);
    common(&mut o);
    each(&mut o, "client_certs", cert);
    each(&mut o, "proxy", proxy);
    each(&mut o, "spec", spec);
    prune::<Collection>(&mut o, &["id", "name"]);
    o
}
pub fn environment(e: &Environment) -> Obj {
    let mut o = object(e);
    each(&mut o, "variables", variable);
    prune::<Environment>(&mut o, &["id", "name"]);
    o
}

pub fn parse<T: DeserializeOwned>(o: &Value) -> anyhow::Result<T> { Ok(serde_json::from_value(o.clone())?) }
