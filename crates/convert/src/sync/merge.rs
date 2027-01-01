//! Three-way merges of one request field: what the user has, what the document said, what it says now.
use super::{FIELDS, OPERATION, path_of_key};
use indexmap::IndexMap;
use packet_core::*;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Field { Name, Url, Params, PathVars, Headers, Body, Auth, Docs, Examples }

impl Field {
    pub const ALL: [Field; 9] = [Self::Name, Self::Url, Self::Params, Self::PathVars, Self::Headers, Self::Body, Self::Auth, Self::Docs, Self::Examples];
    pub fn name(self) -> &'static str {
        match self { Self::Name => "name", Self::Url => "url", Self::Params => "params", Self::PathVars => "path_vars", Self::Headers => "headers", Self::Body => "body", Self::Auth => "auth", Self::Docs => "docs", Self::Examples => "examples" }
    }
    pub fn get(self, r: &Request) -> Value {
        fn v(x: impl Serialize) -> Value { serde_json::to_value(x).unwrap_or_default() }
        match self {
            Self::Name => v(&r.name),
            Self::Url => json!({"method": r.method, "url": r.url}),
            Self::Params => v(&r.params),
            Self::PathVars => v(&r.path_vars),
            Self::Headers => v(&r.headers),
            Self::Body => v(&r.body),
            Self::Auth => v(&r.auth),
            Self::Docs => v(&r.docs),
            // Ids differ on every generation.
            Self::Examples => v(r.examples.iter().map(|e| Example { id: String::new(), ..e.clone() }).collect::<Vec<_>>()),
        }
    }
    pub fn set(self, r: &mut Request, value: Value) {
        fn put<T: DeserializeOwned>(to: &mut T, value: Value) { if let Ok(x) = serde_json::from_value(value) { *to = x; } }
        match self {
            Self::Name => put(&mut r.name, value),
            Self::Url => { put(&mut r.method, value["method"].clone()); put(&mut r.url, value["url"].clone()); }
            Self::Params => put(&mut r.params, value),
            Self::PathVars => put(&mut r.path_vars, value),
            Self::Headers => put(&mut r.headers, value),
            Self::Body => put(&mut r.body, value),
            Self::Auth => put(&mut r.auth, value),
            Self::Docs => put(&mut r.docs, value),
            Self::Examples => {
                let mut next: Vec<Example> = vec![];
                put(&mut next, value);
                for e in &mut next {
                    // Keep the id of an example that stays.
                    e.id = r.examples.iter().find(|x| x.status == e.status && x.name == e.name).map_or_else(new_id, |x| x.id.clone());
                }
                r.examples = next;
            }
        }
    }
}

/// What the merge needs to know about the request besides the field itself.
pub(super) struct Ctx { known: HashSet<String>, marker: String, operation: String }
impl Ctx {
    pub fn new(r: &Request, operation: &str) -> Self {
        let option = |k: &str| r.options.get(k).cloned().unwrap_or_default();
        Self { known: option(FIELDS).lines().map(str::to_owned).collect(), marker: option(OPERATION), operation: operation.to_owned() }
    }
    /// For values outside any request.
    pub fn none() -> Self { Self { known: HashSet::new(), marker: String::new(), operation: String::new() } }
    fn was_generated(&self, kind: &str, name: &str) -> bool {
        self.known.iter().any(|k| k.split_once(':').is_some_and(|(a, b)| a == kind && same(kind, b, name)))
    }
}
fn same(kind: &str, a: &str, b: &str) -> bool { if kind == "header" { a.eq_ignore_ascii_case(b) } else { a == b } }

/// The field's next value. `preserve` false takes the document's, except for the user's own examples.
pub(super) fn merge(field: Field, ctx: &Ctx, local: &Value, old: Option<&Value>, new: &Value, preserve: bool) -> Value {
    if field == Field::Examples { return examples(local, old, new); }
    if !preserve || old == Some(local) { return new.clone(); }
    match field {
        Field::Name | Field::Docs | Field::Examples => new.clone(),
        Field::Url => url(ctx, local, new),
        Field::Params => rows_value("query", ctx, local, old, new),
        Field::PathVars => rows_value("path", ctx, local, old, new),
        Field::Headers => rows_value("header", ctx, local, old, new),
        Field::Body => body(ctx, local, old, new),
        Field::Auth => auth(local, old, new),
    }
}

/// The user's URL stays unless the operation itself moved; then its path is swapped and their prefix kept.
fn url(ctx: &Ctx, local: &Value, new: &Value) -> Value {
    if ctx.marker.is_empty() || ctx.marker == ctx.operation { return local.clone(); }
    let (Some(url), Some(new_url)) = (local["url"].as_str(), new["url"].as_str()) else { return new.clone() };
    let swapped = match (path_of_key(&ctx.marker), path_of_key(&ctx.operation)) {
        (Some(was), Some(is)) => url.strip_suffix(&was).map(|prefix| format!("{prefix}{is}")),
        _ => None,
    };
    json!({"method": new["method"], "url": swapped.unwrap_or_else(|| new_url.to_owned())})
}

fn typed<T: DeserializeOwned + Default>(v: &Value) -> T { serde_json::from_value(v.clone()).unwrap_or_default() }

trait Row: Clone + PartialEq {
    fn key(&self) -> &str;
    fn keep(local: &Self, old: Option<&Self>, new: &Self) -> Self;
}
impl Row for KeyValue {
    fn key(&self) -> &str { &self.key }
    fn keep(local: &Self, old: Option<&Self>, new: &Self) -> Self {
        KeyValue {
            key: local.key.clone(),
            value: if old.is_some_and(|o| o.value == local.value) { new.value.clone() } else { local.value.clone() },
            enabled: if old.is_some_and(|o| o.enabled == local.enabled) { new.enabled } else { local.enabled },
            description: if old.is_some_and(|o| o.description == local.description) || local.description.is_empty() { new.description.clone() } else { local.description.clone() },
        }
    }
}
impl Row for FormPart {
    fn key(&self) -> &str { &self.key }
    fn keep(local: &Self, old: Option<&Self>, new: &Self) -> Self {
        if old == Some(local) || local.is_file != new.is_file { return new.clone(); }
        FormPart { description: if local.description.is_empty() { new.description.clone() } else { local.description.clone() }, ..local.clone() }
    }
}

/// Rows are paired by name and occurrence. Rows only the user added stay; rows the document dropped go;
/// rows the user deleted stay deleted.
fn rows<T: Row>(kind: &str, ctx: &Ctx, local: &[T], old: Option<&[T]>, new: &[T]) -> Vec<T> {
    let name = |x: &T| if kind == "header" { x.key().to_ascii_lowercase() } else { x.key().to_owned() };
    /// Each row with which occurrence of its name it is.
    fn numbered<'a, T: Row>(list: &'a [T], name: &impl Fn(&T) -> String) -> IndexMap<(String, usize), &'a T> {
        let mut count: HashMap<String, usize> = HashMap::new();
        list.iter().map(|x| {
            let n = count.entry(name(x)).or_default();
            *n += 1;
            ((name(x), *n), x)
        }).collect()
    }
    let (mine, theirs) = (numbered(local, &name), numbered(new, &name));
    let earlier = old.map(|o| numbered(o, &name));
    let mut out = vec![];
    for (at, &row) in &mine {
        let before = earlier.as_ref().and_then(|o| o.get(at).copied());
        match theirs.get(at) {
            Some(next) => out.push(T::keep(row, before, next)),
            None if old.is_some() && before.is_some() => {}
            None if old.is_none() && ctx.was_generated(kind, row.key()) => {}
            None => out.push(row.clone()),
        }
    }
    for (at, &row) in &theirs {
        if mine.contains_key(at) { continue; }
        let deleted = match &earlier {
            Some(o) => o.get(at) == Some(&row),
            None => ctx.was_generated(kind, row.key()),
        };
        if !deleted { out.push(row.clone()); }
    }
    out
}

fn rows_value(kind: &str, ctx: &Ctx, local: &Value, old: Option<&Value>, new: &Value) -> Value {
    let (l, o, n): (Vec<KeyValue>, Option<Vec<KeyValue>>, Vec<KeyValue>) = (typed(local), old.map(typed), typed(new));
    serde_json::to_value(rows(kind, ctx, &l, o.as_deref(), &n)).unwrap_or_default()
}

fn body(ctx: &Ctx, local: &Value, old: Option<&Value>, new: &Value) -> Value {
    if local["mode"] != new["mode"] { return new.clone(); }
    let old = old.filter(|o| o["mode"] == new["mode"]);
    let of = |v: &Value| serde_json::from_value::<Body>(v.clone()).unwrap_or_default();
    let merged = match (of(local), old.map(of), of(new)) {
        (Body::Raw { lang, text }, old, Body::Raw { lang: new_lang, text: new_text }) => {
            if lang != new_lang { return new.clone(); }
            let old_text = match &old { Some(Body::Raw { text, .. }) => Some(text.as_str()), _ => None };
            if old_text == Some(text.as_str()) { return new.clone(); }
            let parse = |t: &str| serde_json::from_str::<Value>(t).ok();
            match (parse(&text), parse(&new_text)) {
                (Some(l), Some(n)) => {
                    let m = tree(&l, old_text.and_then(parse).as_ref(), &n);
                    // Unchanged content keeps the user's formatting.
                    Body::Raw { lang, text: if m == l { text } else { serde_json::to_string_pretty(&m).unwrap_or(text) } }
                }
                // Not JSON (or templated): an edited body is the user's.
                _ => Body::Raw { lang, text },
            }
        }
        (Body::UrlEncoded { fields }, old, Body::UrlEncoded { fields: next }) => {
            let old = old.and_then(|o| match o { Body::UrlEncoded { fields } => Some(fields), _ => None });
            Body::UrlEncoded { fields: rows("form", ctx, &fields, old.as_deref(), &next) }
        }
        (Body::FormData { parts }, old, Body::FormData { parts: next }) => {
            let old = old.and_then(|o| match o { Body::FormData { parts } => Some(parts), _ => None });
            Body::FormData { parts: rows("form", ctx, &parts, old.as_deref(), &next) }
        }
        (mine, ..) => mine,
    };
    serde_json::to_value(merged).unwrap_or_default()
}

/// Merges auth settings of the same type; a different type replaces it.
pub(super) fn auth(local: &Value, old: Option<&Value>, new: &Value) -> Value {
    if old == Some(local) || local["type"] != new["type"] { return new.clone(); }
    tree(local, old.filter(|o| o["type"] == new["type"]), new)
}

/// Schema-aware JSON merge: new members appear, removed ones go, edited values stay and untouched
/// values follow the document.
fn tree(local: &Value, old: Option<&Value>, new: &Value) -> Value {
    if old == Some(local) { return new.clone(); }
    match (local, new) {
        (Value::Object(l), Value::Object(n)) => {
            let o = old.and_then(Value::as_object);
            let mut out = Map::new();
            for (k, v) in l {
                match n.get(k) {
                    Some(next) => { out.insert(k.clone(), tree(v, o.and_then(|o| o.get(k)), next)); }
                    // Added by the user, or nothing says it was ever the document's.
                    None if o.is_none_or(|o| !o.contains_key(k)) => { out.insert(k.clone(), v.clone()); }
                    None => {}
                }
            }
            for (k, next) in n {
                let deleted = o.and_then(|o| o.get(k)) == Some(next);
                if !l.contains_key(k) && !deleted { out.insert(k.clone(), next.clone()); }
            }
            Value::Object(out)
        }
        (Value::Array(l), Value::Array(n)) => {
            let first_old = old.and_then(Value::as_array).and_then(|o| o.first());
            match n.first() {
                Some(template @ Value::Object(_)) => Value::Array(l.iter().map(|x| tree(x, first_old, template)).collect()),
                _ => local.clone(),
            }
        }
        // An edited value stays, whatever type the document or the user gave it.
        _ => local.clone(),
    }
}

/// Only examples the document made, and the user left as they were, are updated or removed.
fn examples(local: &Value, old: Option<&Value>, new: &Value) -> Value {
    let (l, o, n): (Vec<Example>, Vec<Example>, Vec<Example>) = (typed(local), old.map(typed).unwrap_or_default(), typed(new));
    let same = |a: &Example, b: &Example| a.status == b.status && a.name == b.name;
    let mut out: Vec<Example> = l.iter().filter_map(|mine| {
        if !o.contains(mine) { return Some(mine.clone()); }
        n.iter().find(|x| same(x, mine)).cloned()
    }).collect();
    for next in &n {
        if !l.iter().any(|x| same(x, next)) && !o.iter().any(|x| same(x, next)) { out.push(next.clone()); }
    }
    serde_json::to_value(out).unwrap_or_default()
}

/// A field as text lines for a side-by-side view. Credentials are hidden unless they are variables.
pub(super) fn lines(field: Field, v: &Value) -> Vec<String> {
    let text = |v: &Value| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string());
    let row = |k: &str, value: &str, enabled: bool, description: &str| {
        let mut s = format!("{k} = {value}");
        if !description.is_empty() { s = format!("{s}  # {}", description.lines().next().unwrap_or_default()); }
        if !enabled { s.push_str(" (off)"); }
        s
    };
    let split = |s: &str| s.lines().map(str::to_owned).collect::<Vec<_>>();
    match field {
        Field::Name | Field::Docs => split(v.as_str().unwrap_or_default()),
        Field::Url => vec![format!("{} {}", text(&v["method"]), text(&v["url"]))],
        Field::Params | Field::PathVars | Field::Headers => typed::<Vec<KeyValue>>(v).iter().map(|k| row(&k.key, &k.value, k.enabled, &k.description)).collect(),
        Field::Body => match typed::<Body>(v) {
            Body::None => vec![],
            Body::Raw { text, .. } => split(&text),
            Body::UrlEncoded { fields } => fields.iter().map(|k| row(&k.key, &k.value, k.enabled, &k.description)).collect(),
            Body::FormData { parts } => parts.iter().map(|p| row(&p.key, if p.is_file { "<file>" } else { &p.value }, p.enabled, &p.description)).collect(),
            Body::Binary { path } => vec![format!("file: {path}")],
            Body::GraphQl { query, variables, .. } => split(&format!("{query}\n{variables}")),
        },
        Field::Auth => {
            let mut out = vec![];
            fn walk(prefix: &str, v: &Value, out: &mut Vec<String>) {
                match v {
                    Value::Object(o) => o.iter().for_each(|(k, v)| walk(&if prefix.is_empty() || prefix == "config" || prefix == "params" { k.clone() } else { format!("{prefix}.{k}") }, v, out)),
                    Value::String(s) if !s.is_empty() => {
                        let lower = prefix.to_ascii_lowercase();
                        let secret = ["password", "secret", "token", "value", "key", "passphrase"].iter().any(|w| lower.ends_with(w));
                        out.push(format!("{prefix}: {}", if secret && !s.contains("{{") { "••••" } else { s }));
                    }
                    _ => {}
                }
            }
            walk("", v, &mut out);
            out
        }
        Field::Examples => typed::<Vec<Example>>(v).iter().flat_map(|e| std::iter::once(format!("{} {}", e.status, e.name)).chain(e.body.lines().map(|l| format!("    {l}")))).collect(),
    }
}

/// Whether replacing `local` with `next` would lose something only the user has: anything in `local`
/// that the previous document did not say (all of it, when there is none) and that `next` drops.
pub(super) fn discards(field: Field, ctx: &Ctx, local: &Value, old: Option<&Value>, next: &Value) -> bool {
    if local == next || old == Some(local) { return false; }
    if field == Field::Url {
        // Only the server part is the user's when an operation moves.
        let kept = |path: Option<String>, url: &Value| path.and_then(|p| url["url"].as_str().and_then(|u| u.strip_suffix(&p).map(str::to_owned)));
        if let (Some(mine), Some(theirs)) = (kept(path_of_key(&ctx.marker), local), kept(path_of_key(&ctx.operation), next))
            && mine == theirs && local["method"] == next["method"] { return false; }
    }
    let had = old.map(atoms).unwrap_or_default();
    let has = atoms(next);
    atoms(local).iter().any(|a| !had.contains(a) && !has.contains(a))
}

/// Leaves with their paths. Rows are addressed by name, and JSON bodies are looked into.
fn atoms(v: &Value) -> HashSet<(String, String)> {
    fn walk(path: &str, v: &Value, out: &mut HashSet<(String, String)>) {
        match v {
            Value::Object(o) => o.iter().for_each(|(k, v)| walk(&format!("{path}.{k}"), v, out)),
            Value::Array(a) => {
                let mut seen: HashMap<&str, usize> = HashMap::new();
                for (i, x) in a.iter().enumerate() {
                    match x["key"].as_str().or_else(|| x["name"].as_str()) {
                        Some(name) => {
                            let n = seen.entry(name).or_default();
                            walk(&format!("{path}[{name}#{n}]"), x, out);
                            *n += 1;
                        }
                        None => walk(&format!("{path}[{i}]"), x, out),
                    }
                }
            }
            Value::String(s) if path.ends_with(".text") => match serde_json::from_str::<Value>(s) {
                Ok(parsed @ (Value::Object(_) | Value::Array(_))) => walk(&format!("{path}:"), &parsed, out),
                _ => { out.insert((path.to_owned(), s.clone())); }
            },
            other => { out.insert((path.to_owned(), other.to_string())); }
        }
    }
    let mut out = HashSet::new();
    walk("", v, &mut out);
    out
}
