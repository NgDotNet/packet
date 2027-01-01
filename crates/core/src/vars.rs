//! `{{name}}` resolution. Order: local > data > request > folder > environment > collection > globals > dynamic.
//! Prefixed names have their own source: `vault:`, `process.env.`, `?` (asked when sending), `secret:<manager>/<path>`.
use indexmap::IndexMap;
use crate::model::*;

pub type Map = IndexMap<String, String>;

#[derive(Clone, Debug, Default)]
pub struct Scopes { pub local: Map, pub data: Map, /** set by the engine for each request */ pub request: Map, pub folder: Map, pub environment: Map, pub collection: Map, pub globals: Map, /** unlocked vault entries usable in requests as {{vault:name}} */ pub vault: Map,
    /// `.env` values, used as {{process.env.NAME}}. Never written back or shown.
    pub process: Map,
    /// Answers for {{?Label}}, kept for one send or run.
    pub prompts: Map,
    /// Values already fetched from secret managers, keyed `<manager>/<path>`. Treated like `vault`.
    pub external: Map,
    /// Names of variables whose values are secret (whatever scope holds them now): used on the wire, never resolved
    /// into kept requests, history or the console.
    pub secret_names: std::collections::BTreeSet<String> }

pub fn to_map(v: &[Variable]) -> Map { v.iter().filter(|x| x.enabled && !x.key.is_empty()).map(|x| (x.key.clone(), x.value.clone())).collect() }
/// Writes script changes back, preserving metadata of existing rows and removing unset keys.
pub fn write_back(vars: &mut Vec<Variable>, m: &Map) {
    vars.retain(|v| !v.enabled || v.key.is_empty() || m.contains_key(&v.key));
    for (k, val) in m { match vars.iter_mut().find(|v| v.enabled && &v.key == k) { Some(v) => v.value = val.clone(), None => vars.push(Variable { key: k.clone(), value: val.clone(), ..Default::default() }) } }
}

impl Scopes {
    /// Returns (scope name, value).
    pub fn lookup(&self, name: &str) -> Option<(&'static str, String)> {
        if let Some(k) = name.strip_prefix("vault:") { return self.vault.get(k).map(|v| ("vault", v.clone())); }
        if let Some(k) = name.strip_prefix("process.env.") { return self.process.get(k).map(|v| ("process.env", v.clone())); }
        if let Some(k) = name.strip_prefix('?') { return self.prompts.get(k.trim()).map(|v| ("prompt", v.clone())); }
        if let Some(k) = name.strip_prefix("secret:") { return self.external.get(k).map(|v| ("secret manager", v.clone())); }
        for (n, m) in [("local", &self.local), ("data", &self.data), ("request", &self.request), ("folder", &self.folder), ("environment", &self.environment), ("collection", &self.collection), ("globals", &self.globals)] {
            if let Some(v) = m.get(name) { return Some((n, v.clone())); }
        }
        name.strip_prefix('$').and_then(crate::dynvars::generate).map(|v| ("dynamic", v))
    }
    pub fn resolve(&self, s: &str) -> String {
        let mut cur = s.to_owned();
        for _ in 0..19 {
            if !cur.contains("{{") { break; }
            let next = self.pass(&cur);
            if next == cur { break; }
            cur = next;
        }
        cur
    }
    fn pass(&self, s: &str) -> String {
        static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\{\{([^{}]*)\}\}").unwrap());
        RE.replace_all(s, |c: &regex::Captures| self.lookup(c[1].trim()).map(|x| x.1).unwrap_or_else(|| c[0].to_owned())).into_owned()
    }
    /// Substitutes variables in every string of any serialisable value (request, auth, body…).
    pub fn resolve_all<T: serde::Serialize + serde::de::DeserializeOwned>(&self, v: &T) -> anyhow::Result<T> {
        fn go(s: &Scopes, v: &mut serde_json::Value) { match v {
            serde_json::Value::String(x) => if x.contains("{{") { *x = s.resolve(x) },
            serde_json::Value::Array(a) => a.iter_mut().for_each(|x| go(s, x)),
            serde_json::Value::Object(o) => o.values_mut().for_each(|x| go(s, x)),
            _ => {}
        } }
        let mut j = serde_json::to_value(v)?; go(self, &mut j); Ok(serde_json::from_value(j)?)
    }
}

/// Names inside `{{…}}` that start with `prefix`, without it, in order of appearance. Searches every string of `v`.
/// Use `"?"` for prompt labels and `"secret:"` for secret-manager references.
pub fn references<T: serde::Serialize>(v: &T, prefix: &str) -> Vec<String> {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\{\{([^{}]*)\}\}").unwrap());
    fn go(v: &serde_json::Value, prefix: &str, out: &mut Vec<String>) { match v {
        serde_json::Value::String(s) => for c in RE.captures_iter(s) {
            if let Some(n) = c[1].trim().strip_prefix(prefix) { let n = n.trim().to_owned(); if !n.is_empty() && !out.contains(&n) { out.push(n); } }
        },
        serde_json::Value::Array(a) => a.iter().for_each(|x| go(x, prefix, out)),
        serde_json::Value::Object(o) => o.values().for_each(|x| go(x, prefix, out)),
        _ => {}
    } }
    let mut out = vec![];
    if let Ok(j) = serde_json::to_value(v) { go(&j, prefix, &mut out); }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn precedence_nesting_and_unresolved() {
        let mut s = Scopes::default();
        s.globals.insert("a".into(), "g".into()); s.environment.insert("a".into(), "{{b}}".into()); s.collection.insert("b".into(), "ok".into());
        s.local.insert("loop".into(), "{{loop}}".into());
        assert_eq!(s.resolve("x{{a}}-{{ nope }}-{{loop}}"), "xok-{{ nope }}-{{loop}}");
    }
    #[test] fn prefixed_sources_and_references() {
        let mut s = Scopes::default();
        s.process.insert("KEY".into(), "k".into()); s.prompts.insert("One-time code".into(), "42".into()); s.external.insert("prod/db".into(), "pw".into());
        assert_eq!(s.resolve("{{process.env.KEY}} {{?One-time code}} {{secret:prod/db}} {{process.env.NO}}"), "k 42 pw {{process.env.NO}}");
        let r = Request { url: "https://x/{{?Code}}".into(), headers: vec![KeyValue::new("a", "{{ ?Code }}{{?Other}}{{b}}")], ..Default::default() };
        assert_eq!(references(&r, "?"), ["Code", "Other"]);
    }
    #[test] fn inheritance_of_headers_tags_and_environments() {
        let r = Request { headers: vec![KeyValue::new("X-Own", "1"), KeyValue { enabled: false, ..KeyValue::new("x-off", "") }], tags: vec!["smoke".into()], ..Default::default() };
        let id = r.id.clone();
        let f = Folder { headers: vec![KeyValue::new("x-team", "folder")], tags: vec!["smoke".into(), "f".into()], items: vec![Item::Request(Box::new(r))], ..Default::default() };
        let c = Collection { headers: vec![KeyValue::new("X-Team", "col"), KeyValue::new("X-Off", "1")], items: vec![Item::Folder(f)], ..Default::default() };
        let l = c.locate(&id).unwrap();
        assert_eq!(l.merged_headers().iter().filter(|h| h.enabled).map(|h| (h.key.as_str(), h.value.as_str())).collect::<Vec<_>>(), [("x-team", "folder"), ("X-Own", "1")]);
        assert_eq!(l.tags, ["smoke", "f"]);
        let var = |k: &str, v: &str| Variable { key: k.into(), value: v.into(), ..Default::default() };
        let all = [Environment { id: "a".into(), variables: vec![var("x", "1"), var("y", "1")], extends: Some("b".into()), ..Default::default() }, Environment { id: "b".into(), variables: vec![var("x", "2"), var("z", "2")], extends: Some("a".into()), ..Default::default() }];
        assert_eq!(to_map(&effective_variables(&all, "a")).into_iter().map(|(k, v)| k + &v).collect::<Vec<_>>(), ["z2", "x1", "y1"]);
    }
}
