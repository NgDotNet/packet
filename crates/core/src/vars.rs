//! `{{name}}` resolution. Order: local > data > environment > collection > globals > dynamic.
use indexmap::IndexMap;
use crate::model::*;

pub type Map = IndexMap<String, String>;

#[derive(Clone, Debug, Default)]
pub struct Scopes { pub local: Map, pub data: Map, pub environment: Map, pub collection: Map, pub globals: Map, /** unlocked vault entries usable in requests as {{vault:name}} */ pub vault: Map }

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
        for (n, m) in [("local", &self.local), ("data", &self.data), ("environment", &self.environment), ("collection", &self.collection), ("globals", &self.globals)] {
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn precedence_nesting_and_unresolved() {
        let mut s = Scopes::default();
        s.globals.insert("a".into(), "g".into()); s.environment.insert("a".into(), "{{b}}".into()); s.collection.insert("b".into(), "ok".into());
        s.local.insert("loop".into(), "{{loop}}".into());
        assert_eq!(s.resolve("x{{a}}-{{ nope }}-{{loop}}"), "xok-{{ nope }}-{{loop}}");
    }
}
