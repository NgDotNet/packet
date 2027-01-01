//! Tokenising for syntax colouring, {{variable}} marking and search matches, merged into one LayoutJob.
use crate::theme::{self, Palette};
use packet_core::vars::Scopes;
use eframe::egui::{self, Color32, FontId, text::LayoutJob};
use std::{cell::RefCell, collections::{HashMap, HashSet, hash_map::DefaultHasher}, hash::{Hash, Hasher}, ops::Range, rc::Rc};
use syntect::parsing::{ParseState, ScopeStack, SyntaxSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lang { Text, Json, Xml, Html, JavaScript, GraphQl, Yaml, Markdown, Css }
impl Lang {
    pub fn label(self) -> &'static str {
        match self { Self::Text => "Text", Self::Json => "JSON", Self::Xml => "XML", Self::Html => "HTML", Self::JavaScript => "JavaScript", Self::GraphQl => "GraphQL", Self::Yaml => "YAML", Self::Markdown => "Markdown", Self::Css => "CSS" }
    }
    pub fn from_mime(mime: &str) -> Self {
        let m = mime.to_ascii_lowercase();
        if m.contains("json") { Self::Json } else if m.contains("html") { Self::Html } else if m.contains("xml") { Self::Xml }
        else if m.contains("javascript") || m.contains("ecmascript") { Self::JavaScript } else if m.contains("css") { Self::Css }
        else if m.contains("yaml") { Self::Yaml } else if m.contains("markdown") { Self::Markdown } else { Self::Text }
    }
    pub fn from_raw(l: packet_core::RawLang) -> Self {
        use packet_core::RawLang as R;
        match l { R::Text => Self::Text, R::Json => Self::Json, R::Xml => Self::Xml, R::Html => Self::Html, R::Javascript => Self::JavaScript }
    }
}

/// Variables visible to the field being edited.
#[derive(Clone, Default)]
pub struct VarCtx { pub scopes: Scopes, pub secrets: HashSet<String>, pub autocomplete: bool }
impl VarCtx {
    pub fn names(&self) -> Vec<(String, &'static str)> {
        let s = &self.scopes;
        let mut seen = HashSet::new();
        let mut out = vec![];
        for (scope, m) in [("local", &s.local), ("data", &s.data), ("request", &s.request), ("folder", &s.folder), ("environment", &s.environment), ("collection", &s.collection), ("globals", &s.globals)] {
            for k in m.keys() { if seen.insert(k.clone()) { out.push((k.clone(), scope)); } }
        }
        for k in s.process.keys() { out.push((format!("process.env.{k}"), ".env")); }
        for k in s.vault.keys() { out.push((format!("vault:{k}"), "vault")); }
        for (k, _) in packet_core::dynvars::ALL { out.push((format!("${k}"), "dynamic")); }
        out
    }
    /// Tooltip text for `{{name}}`.
    pub fn describe(&self, name: &str) -> (bool, String) {
        if let Some(label) = name.strip_prefix('?') {
            return (true, format!("Asked for when you send\nPrompt: {}", label.trim()));
        }
        if let Some(path) = name.strip_prefix("secret:") {
            return (true, format!("Fetched from a secret manager when you send\n{path}"));
        }
        if let Some(key) = name.strip_prefix("process.env.") {
            return match self.scopes.process.contains_key(key) {
                true => (true, "••••••••\nFrom a .env file".into()),
                false => (false, "Not in a .env file of this workspace or collection.\nOperating system variables are used only if Settings allows it.".into()),
            };
        }
        if let Some(k) = name.strip_prefix('$') {
            return match packet_core::dynvars::ALL.iter().find(|x| x.0 == k) {
                Some((_, d)) => (true, format!("Dynamic variable\n{d}")),
                None if self.scopes.lookup(name).is_some() => (true, "Dynamic variable".into()),
                None => (false, "Unknown dynamic variable".into()),
            };
        }
        match self.scopes.lookup(name) {
            Some((scope, v)) => {
                let shown = if self.secrets.contains(name) || scope == "vault" { "••••••••".into() } else { v.chars().take(400).collect::<String>() };
                let from = match scope { "request" => "this request", "folder" => "a folder", "environment" => "the environment", "collection" => "the collection", "globals" => "globals", other => other };
                (true, format!("{shown}\nFrom {from}"))
            }
            None => (false, "Unresolved variable\nDefine it in the active environment, collection or globals.".into()),
        }
    }
}

/// Byte ranges of `{{...}}` with the trimmed name.
pub fn var_spans(text: &str) -> Vec<(Range<usize>, &str)> {
    let mut out = vec![];
    let mut at = 0;
    while let Some(i) = text[at..].find("{{") {
        let start = at + i;
        let rest = &text[start + 2..];
        match rest.find(['{', '}', '\n']) {
            Some(j) if rest[j..].starts_with("}}") => {
                out.push((start..start + 2 + j + 2, rest[..j].trim()));
                at = start + j + 4;
            }
            _ => at = start + 1,
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tok { Plain, Str, Num, Keyword, Key, Comment, Punct, Tag, Attr, Func }

fn color(p: &Palette, t: Tok) -> Color32 {
    match t {
        Tok::Plain => p.text,
        Tok::Str => theme::mix(p.success, p.text, 0.15),
        Tok::Num => p.warn,
        Tok::Keyword => p.violet,
        Tok::Key => p.info,
        Tok::Comment => p.faint,
        Tok::Punct => p.dim,
        Tok::Tag => p.error,
        Tok::Attr => p.warn,
        Tok::Func => p.info,
    }
}

pub fn json_tokens(s: &str) -> Vec<(Range<usize>, Tok)> {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let tok = match b[i] {
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' && b[i] != b'\n' { i += if b[i] == b'\\' { 2 } else { 1 }; }
                i = (i + 1).min(b.len());
                let mut j = i;
                while j < b.len() && b[j].is_ascii_whitespace() { j += 1; }
                if b.get(j) == Some(&b':') { Tok::Key } else { Tok::Str }
            }
            b'-' | b'0'..=b'9' => { while i < b.len() && matches!(b[i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') { i += 1; } Tok::Num }
            b'a'..=b'z' => { while i < b.len() && b[i].is_ascii_alphabetic() { i += 1; } if matches!(&s[start..i], "true" | "false" | "null") { Tok::Keyword } else { Tok::Plain } }
            b'{' | b'}' | b'[' | b']' | b':' | b',' => { i += 1; Tok::Punct }
            b'/' if b.get(i + 1) == Some(&b'/') => { while i < b.len() && b[i] != b'\n' { i += 1; } Tok::Comment }
            _ => { i += 1; while i < b.len() && !s.is_char_boundary(i) { i += 1; } Tok::Plain }
        };
        while i < b.len() && !s.is_char_boundary(i) { i += 1; }
        i = i.min(b.len());
        out.push((start..i, tok));
    }
    out
}

fn graphql_tokens(s: &str) -> Vec<(Range<usize>, Tok)> {
    let mut out = vec![];
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let mut end = i + c.len_utf8();
        let mut take = |it: &mut std::iter::Peekable<std::str::CharIndices>, f: &dyn Fn(char) -> bool| {
            while let Some(&(j, d)) = it.peek() { if !f(d) { break; } end = j + d.len_utf8(); it.next(); }
        };
        let tok = if c == '#' { take(&mut it, &|d| d != '\n'); Tok::Comment }
        else if c == '"' { take(&mut it, &|d| d != '"' && d != '\n'); if let Some(&(j, '"')) = it.peek() { end = j + 1; it.next(); } Tok::Str }
        else if c == '$' { take(&mut it, &|d| d.is_alphanumeric() || d == '_'); Tok::Attr }
        else if c.is_ascii_digit() { take(&mut it, &|d| d.is_ascii_digit() || d == '.'); Tok::Num }
        else if c.is_alphabetic() || c == '_' {
            take(&mut it, &|d| d.is_alphanumeric() || d == '_');
            match &s[i..end] {
                "query" | "mutation" | "subscription" | "fragment" | "on" | "type" | "input" | "enum" | "interface" | "schema" | "true" | "false" | "null" => Tok::Keyword,
                w if w.starts_with(char::is_uppercase) => Tok::Tag,
                _ => Tok::Key,
            }
        } else if "{}()[]:,!=@".contains(c) { Tok::Punct } else { Tok::Plain };
        out.push((i..end, tok));
    }
    out
}

fn classify(stack: &ScopeStack) -> Tok {
    for s in stack.as_slice().iter().rev() {
        let n = s.build_string();
        let t = if n.starts_with("comment") { Tok::Comment }
        else if n.starts_with("string") { Tok::Str }
        else if n.starts_with("constant.numeric") { Tok::Num }
        else if n.starts_with("constant.language") || n.starts_with("keyword") || n.starts_with("storage") { Tok::Keyword }
        else if n.starts_with("entity.name.tag") { Tok::Tag }
        else if n.starts_with("entity.other.attribute") { Tok::Attr }
        else if n.starts_with("entity.name.function") || n.starts_with("support.function") || n.starts_with("variable.function") { Tok::Func }
        else if n.starts_with("support.type") { Tok::Key }
        else if n.starts_with("punctuation.definition.tag") { Tok::Punct }
        else { continue };
        return t;
    }
    Tok::Plain
}

fn syntect_tokens(s: &str, ext: &str) -> Vec<(Range<usize>, Tok)> {
    static SET: std::sync::LazyLock<SyntaxSet> = std::sync::LazyLock::new(SyntaxSet::load_defaults_newlines);
    let Some(syntax) = SET.find_syntax_by_extension(ext) else { return vec![] };
    let (mut state, mut stack, mut out, mut base) = (ParseState::new(syntax), ScopeStack::new(), vec![], 0);
    for line in s.split_inclusive('\n') {
        // Regex highlighting is quadratic on minified one-liners.
        if line.len() > 5000 { base += line.len(); continue; }
        let Ok(parsed) = state.parse_line(line, &SET) else { break };
        let mut last = 0;
        for (pos, op) in parsed {
            if pos > last { out.push((base + last..base + pos, classify(&stack))); last = pos; }
            let _ = stack.apply(&op);
        }
        if line.len() > last { out.push((base + last..base + line.len(), classify(&stack))); }
        base += line.len();
    }
    out
}

pub fn tokens(text: &str, lang: Lang) -> Rc<Vec<(Range<usize>, Tok)>> {
    thread_local!(static CACHE: RefCell<HashMap<u64, Rc<Vec<(Range<usize>, Tok)>>>> = Default::default());
    if lang == Lang::Text || text.len() > 300_000 { return Default::default(); }
    let mut h = DefaultHasher::new();
    (text, lang).hash(&mut h);
    let key = h.finish();
    CACHE.with_borrow_mut(|c| {
        if c.len() > 400 { c.clear(); }
        c.entry(key).or_insert_with(|| Rc::new(match lang {
            Lang::Json => json_tokens(text),
            Lang::GraphQl => graphql_tokens(text),
            Lang::Xml => syntect_tokens(text, "xml"),
            Lang::Html => syntect_tokens(text, "html"),
            Lang::JavaScript => syntect_tokens(text, "js"),
            Lang::Yaml => syntect_tokens(text, "yaml"),
            Lang::Markdown => syntect_tokens(text, "md"),
            Lang::Css => syntect_tokens(text, "css"),
            Lang::Text => vec![],
        })).clone()
    })
}

pub struct Style<'a> {
    pub palette: Palette,
    pub font: FontId,
    pub lang: Lang,
    pub vars: Option<&'a VarCtx>,
    /// Byte ranges to mark; `current` is the focused one.
    pub matches: &'a [Range<usize>],
    pub current: Option<usize>,
}

pub fn layout(text: &str, s: &Style) -> LayoutJob {
    let p = &s.palette;
    let toks = tokens(text, s.lang);
    let vars = if s.vars.is_some() { var_spans(text) } else { vec![] };
    let mut cuts = vec![0, text.len()];
    for r in toks.iter().map(|x| &x.0).chain(vars.iter().map(|x| &x.0)).chain(s.matches) { cuts.push(r.start); cuts.push(r.end); }
    cuts.sort_unstable();
    cuts.dedup();
    let var_ok: Vec<bool> = vars.iter().map(|(_, n)| s.vars.is_some_and(|v| v.describe(n).0)).collect();
    let mut job = LayoutJob::default();
    let (mut ti, mut vi, mut mi) = (0, 0, 0);
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        if b > text.len() || !text.is_char_boundary(a) || !text.is_char_boundary(b) { continue; }
        while ti < toks.len() && toks[ti].0.end <= a { ti += 1; }
        while vi < vars.len() && vars[vi].0.end <= a { vi += 1; }
        while mi < s.matches.len() && s.matches[mi].end <= a { mi += 1; }
        let tok = toks.get(ti).filter(|t| t.0.start <= a).map_or(Tok::Plain, |t| t.1);
        let mut f = egui::TextFormat::simple(s.font.clone(), color(p, tok));
        if vars.get(vi).is_some_and(|v| v.0.start <= a) {
            f.color = if var_ok[vi] { p.info } else { p.error };
            f.background = theme::alpha(f.color, 30);
        }
        if s.matches.get(mi).is_some_and(|m| m.start <= a) {
            f.background = theme::alpha(p.warn, if s.current == Some(mi) { 170 } else { 70 });
        }
        job.append(&text[a..b], 0.0, f);
    }
    job
}

/// Case-insensitive (ASCII) non-overlapping occurrences.
pub fn find_all(text: &str, needle: &str) -> Vec<Range<usize>> {
    if needle.is_empty() { return vec![]; }
    let (h, n) = (text.to_ascii_lowercase(), needle.to_ascii_lowercase());
    h.match_indices(&n).map(|(i, m)| i..i + m.len()).take(20_000).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn spans_vars_and_search() {
        assert_eq!(var_spans("a{{x}}-{{ y }}{{z"), vec![(1..6, "x"), (7..14, "y")]);
        assert_eq!(var_spans("{ {{a}} }")[0].1, "a");
        assert_eq!(find_all("AbcaBC", "abc"), vec![0..3, 3..6]);
    }
    #[test] fn json_keys_and_values() {
        let s = r#"{"a": "b", "é": 1, "t": true}"#;
        let t = json_tokens(s);
        let of = |x: &str| t.iter().find(|(r, _)| &s[r.clone()] == x).map(|x| x.1);
        assert_eq!(of("\"a\""), Some(Tok::Key));
        assert_eq!(of("\"b\""), Some(Tok::Str));
        assert_eq!(of("true"), Some(Tok::Keyword));
    }
}

/// Re-colours one already-tokenised row, keeping search backgrounds from `marks` (start, end, colour).
pub fn colored(text: &str, toks: &[(Range<usize>, Tok)], marks: &[(usize, usize, Color32)], font: &FontId, p: &Palette) -> LayoutJob {
    let mut cuts = vec![0, text.len()];
    for t in toks { cuts.push(t.0.start); cuts.push(t.0.end); }
    for m in marks { cuts.push(m.0); cuts.push(m.1); }
    cuts.sort_unstable();
    cuts.dedup();
    let mut job = LayoutJob::default();
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        if b > text.len() || !text.is_char_boundary(a) || !text.is_char_boundary(b) { continue; }
        let tok = toks.iter().find(|t| t.0.start <= a && a < t.0.end).map_or(Tok::Plain, |t| t.1);
        let mut f = egui::TextFormat::simple(font.clone(), color(p, tok));
        if let Some(m) = marks.iter().find(|m| m.0 <= a && a < m.1) { f.background = m.2; }
        job.append(&text[a..b], 0.0, f);
    }
    job
}
