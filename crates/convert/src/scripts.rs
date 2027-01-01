//! Rewrites script API calls between the two dialects (`bru`/`req`/`res` and `pm.*`).
//! Works on tokens, so strings, comments and regular expressions are never touched.

#[derive(Clone, Copy, PartialEq)]
enum Kind { Space, Comment, Str, Ident, Num, Regex, Punct }

#[derive(Clone, Copy)]
struct Tok<'a> { kind: Kind, text: &'a str }

const MAX_DEPTH: usize = 64;

fn tokenize(src: &str) -> Vec<Tok<'_>> {
    let b = src.as_bytes();
    let mut out: Vec<Tok> = vec![];
    let mut templates: Vec<usize> = vec![]; // open braces inside each `${`
    let (mut i, n) = (0, b.len());
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80;
    let quoted = |from: usize, q: u8| {
        let mut j = from + 1;
        while j < n && b[j] != q && b[j] != b'\n' { j += if b[j] == b'\\' { 2 } else { 1 }; }
        (j + 1).min(n)
    };
    // from just after '`' or '}' to past the closing '`' or '${'
    let template = |from: usize| {
        let mut j = from;
        while j < n {
            match b[j] {
                b'\\' => j += 2,
                b'`' => return (j + 1, false),
                b'$' if b.get(j + 1) == Some(&b'{') => return (j + 2, true),
                _ => j += 1,
            }
        }
        (n, false)
    };
    while i < n {
        let c = b[i];
        let (kind, mut end) = if c.is_ascii_whitespace() {
            (Kind::Space, i + b[i..].iter().take_while(|c| c.is_ascii_whitespace()).count())
        } else if b[i..].starts_with(b"//") {
            (Kind::Comment, src[i..].find('\n').map_or(n, |p| i + p))
        } else if b[i..].starts_with(b"/*") {
            (Kind::Comment, src[i + 2..].find("*/").map_or(n, |p| i + p + 4))
        } else if c == b'\'' || c == b'"' {
            (Kind::Str, quoted(i, c))
        } else if c == b'`' || (c == b'}' && templates.last() == Some(&0)) {
            if c == b'}' { templates.pop(); }
            let (end, opens) = template(i + 1);
            if opens { templates.push(0); }
            (Kind::Str, end)
        } else if c == b'/' && regex_allowed(&out) {
            let (mut j, mut class) = (i + 1, false);
            while j < n && b[j] != b'\n' && (class || b[j] != b'/') {
                match b[j] { b'\\' => j += 1, b'[' => class = true, b']' => class = false, _ => {} }
                j += 1;
            }
            (Kind::Regex, (j + 1).min(n))
        } else if c.is_ascii_digit() {
            (Kind::Num, i + b[i..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'.' || **c == b'_').count())
        } else if ident(c) {
            (Kind::Ident, i + b[i..].iter().take_while(|c| ident(**c)).count())
        } else {
            if let Some(d) = templates.last_mut() {
                if c == b'{' { *d += 1; } else if c == b'}' { *d = d.saturating_sub(1); }
            }
            (Kind::Punct, i + 1)
        };
        while !src.is_char_boundary(end.min(n)) { end += 1; }
        let end = end.clamp(i + 1, n);
        out.push(Tok { kind, text: &src[i..end] });
        i = end;
    }
    out
}

fn regex_allowed(before: &[Tok]) -> bool {
    match before.iter().rev().find(|t| !matches!(t.kind, Kind::Space | Kind::Comment)) {
        None => true,
        Some(t) => match t.kind {
            Kind::Punct => !matches!(t.text, ")" | "]"),
            Kind::Ident => matches!(t.text, "return" | "typeof" | "case" | "in" | "of" | "delete" | "void" | "throw" | "new" | "else" | "do"),
            Kind::Str => t.text.ends_with("${"),
            _ => false,
        },
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Dir { ToPm, ToBru }

/// (dotted chain, argument count or `None` for a property, replacement with `$0`/`$1`)
type Rule = (&'static str, Option<usize>, &'static str);

const TO_PM: &[Rule] = &[
    ("bru.setVar", Some(2), "pm.variables.set($0, $1)"), ("bru.getVar", Some(1), "pm.variables.get($0)"), ("bru.hasVar", Some(1), "pm.variables.has($0)"), ("bru.deleteVar", Some(1), "pm.variables.unset($0)"),
    ("bru.setEnvVar", Some(2), "pm.environment.set($0, $1)"), ("bru.getEnvVar", Some(1), "pm.environment.get($0)"), ("bru.hasEnvVar", Some(1), "pm.environment.has($0)"), ("bru.deleteEnvVar", Some(1), "pm.environment.unset($0)"),
    ("bru.setGlobalEnvVar", Some(2), "pm.globals.set($0, $1)"), ("bru.getGlobalEnvVar", Some(1), "pm.globals.get($0)"),
    ("bru.setCollectionVar", Some(2), "pm.collectionVariables.set($0, $1)"), ("bru.getCollectionVar", Some(1), "pm.collectionVariables.get($0)"),
    ("bru.getProcessEnv", Some(1), "pm.variables.replaceIn(\"{{process.env.\" + $0 + \"}}\")"), ("bru.interpolate", Some(1), "pm.variables.replaceIn($0)"),
    ("bru.setNextRequest", Some(1), "pm.execution.setNextRequest($0)"), ("bru.runner.setNextRequest", Some(1), "pm.execution.setNextRequest($0)"),
    ("bru.runner.skipRequest", Some(0), "pm.execution.skipRequest()"), ("bru.runner.stopExecution", Some(0), "pm.execution.setNextRequest(null)"),
    ("req.getUrl", Some(0), "pm.request.url.toString()"), ("req.setUrl", Some(1), "pm.request.url = $0"),
    ("req.getMethod", Some(0), "pm.request.method"), ("req.setMethod", Some(1), "pm.request.method = $0"),
    ("req.getHeader", Some(1), "pm.request.headers.get($0)"), ("req.setHeader", Some(2), "pm.request.headers.upsert({ key: $0, value: $1 })"),
    ("req.getBody", Some(0), "pm.request.body.raw"), ("req.setBody", Some(1), "pm.request.body.update($0)"),
    ("res.getStatus", Some(0), "pm.response.code"), ("res.getStatusText", Some(0), "pm.response.status"), ("res.getHeader", Some(1), "pm.response.headers.get($0)"),
    ("res.getBody", Some(0), "pm.response.json()"), ("res.getResponseTime", Some(0), "pm.response.responseTime"),
    ("res.status", None, "pm.response.code"), ("res.statusText", None, "pm.response.status"), ("res.body", None, "pm.response.json()"), ("res.responseTime", None, "pm.response.responseTime"),
];

const TO_BRU: &[Rule] = &[
    ("pm.variables.set", Some(2), "bru.setVar($0, $1)"), ("pm.variables.get", Some(1), "bru.getVar($0)"), ("pm.variables.has", Some(1), "bru.hasVar($0)"), ("pm.variables.unset", Some(1), "bru.deleteVar($0)"), ("pm.variables.replaceIn", Some(1), "bru.interpolate($0)"),
    ("pm.environment.set", Some(2), "bru.setEnvVar($0, $1)"), ("pm.environment.get", Some(1), "bru.getEnvVar($0)"), ("pm.environment.has", Some(1), "bru.hasEnvVar($0)"), ("pm.environment.unset", Some(1), "bru.deleteEnvVar($0)"),
    ("pm.globals.set", Some(2), "bru.setGlobalEnvVar($0, $1)"), ("pm.globals.get", Some(1), "bru.getGlobalEnvVar($0)"),
    ("pm.collectionVariables.set", Some(2), "bru.setCollectionVar($0, $1)"), ("pm.collectionVariables.get", Some(1), "bru.getCollectionVar($0)"),
    ("pm.execution.setNextRequest", Some(1), "bru.setNextRequest($0)"), ("pm.setNextRequest", Some(1), "bru.setNextRequest($0)"), ("postman.setNextRequest", Some(1), "bru.setNextRequest($0)"),
    ("pm.execution.skipRequest", Some(0), "bru.runner.skipRequest()"),
    ("pm.request.url.toString", Some(0), "req.getUrl()"), ("pm.request.headers.get", Some(1), "req.getHeader($0)"), ("pm.request.body.update", Some(1), "req.setBody($0)"),
    ("pm.request.headers.upsert", Some(1), "req.setHeader($k, $v)"), ("pm.request.headers.add", Some(1), "req.setHeader($k, $v)"),
    ("pm.request.url", None, "req.getUrl()"), ("pm.request.method", None, "req.getMethod()"), ("pm.request.body.raw", None, "req.getBody()"),
    ("pm.response.headers.get", Some(1), "res.getHeader($0)"), ("pm.response.json", Some(0), "res.getBody()"), ("pm.response.to.have.status", Some(1), "expect(res.getStatus()).to.equal($0)"),
    ("pm.response.code", None, "res.getStatus()"), ("pm.response.status", None, "res.getStatusText()"), ("pm.response.responseTime", None, "res.getResponseTime()"),
];

struct Ctx<'a> { toks: Vec<Tok<'a>>, closes: Vec<usize>, dir: Dir, shadowed: Vec<&'a str>, left: Vec<String> }

impl<'a> Ctx<'a> {
    fn sig(&self, mut i: usize, end: usize) -> Option<usize> {
        while i < end { if !matches!(self.toks[i].kind, Kind::Space | Kind::Comment) { return Some(i); } i += 1; }
        None
    }
    fn is(&self, i: Option<usize>, p: &str) -> bool {
        i.is_some_and(|i| self.toks[i].kind == Kind::Punct && self.toks[i].text == p)
    }
    fn after_dot(&self, i: usize) -> bool {
        let mut before = self.toks[..i].iter().rev().filter(|t| !matches!(t.kind, Kind::Space | Kind::Comment));
        before.next().is_some_and(|t| t.text == ".") && before.next().is_none_or(|t| t.text != ".")
    }
    /// Index of the bracket closing the one at `open`.
    fn close(&self, open: usize) -> Option<usize> {
        self.closes.get(open).copied().filter(|&c| c > open)
    }
    /// Top-level comma separated ranges between `open` and `close`.
    fn args(&self, open: usize, close: usize) -> Vec<(usize, usize)> {
        let (mut out, mut start, mut i) = (vec![], open + 1, open + 1);
        while i < close {
            if let Some(nested) = self.close(i) {
                i = nested;
            } else if self.toks[i].text == "," {
                out.push((start, i));
                start = i + 1;
            }
            i += 1;
        }
        if self.sig(start, close).is_some() { out.push((start, close)); }
        out
    }
    fn chain(&self, i: usize, end: usize) -> Vec<(usize, &'a str)> {
        let mut out = vec![(i, self.toks[i].text)];
        let mut at = i + 1;
        // no rule is longer than this
        while out.len() < 6 && let Some(dot) = self.sig(at, end) {
            if self.toks[dot].text != "." { break; }
            let Some(name) = self.sig(dot + 1, end).filter(|&n| self.toks[n].kind == Kind::Ident) else { break };
            out.push((name, self.toks[name].text));
            at = name + 1;
        }
        out
    }
    fn raw(&self, from: usize, to: usize) -> String {
        self.toks[from..to].iter().map(|t| t.text).collect()
    }

    fn emit(&mut self, from: usize, to: usize, depth: usize) -> String {
        if depth > MAX_DEPTH { return self.raw(from, to); }
        let mut out = String::new();
        let mut i = from;
        while i < to {
            let t = self.toks[i];
            if t.kind == Kind::Ident && !self.after_dot(i) && !self.shadowed.contains(&t.text)
                && let Some((text, next)) = self.rewrite(i, to, depth)
            {
                out.push_str(&text);
                i = next;
                continue;
            }
            out.push_str(t.text);
            i += 1;
        }
        out
    }

    /// `{ key: a, value: b }` as the two expression texts.
    fn key_value(&mut self, from: usize, to: usize, depth: usize) -> Option<(String, String)> {
        let open = self.sig(from, to).filter(|&o| self.toks[o].text == "{")?;
        let close = self.close(open)?;
        let (mut k, mut v) = (None, None);
        for (a, b) in self.args(open, close) {
            let name = self.sig(a, b)?;
            let colon = self.sig(name + 1, b).filter(|&c| self.toks[c].text == ":")?;
            let value = self.emit(colon + 1, b, depth + 1).trim().to_owned();
            match self.toks[name].text.trim_matches(['"', '\'']) { "key" => k = Some(value), "value" => v = Some(value), _ => return None }
        }
        Some((k?, v?))
    }

    fn rewrite(&mut self, i: usize, end: usize, depth: usize) -> Option<(String, usize)> {
        let word = self.toks[i].text;
        let chain = self.chain(i, end);
        let to_pm = self.dir == Dir::ToPm;
        // bare test()/expect() <-> pm.test()/pm.expect()
        if to_pm && matches!(word, "test" | "expect") && self.is(self.sig(i + 1, end), "(") {
            return Some((format!("pm.{word}"), i + 1));
        }
        if !to_pm && word == "pm" && chain.len() >= 2 && matches!(chain[1].1, "test" | "expect") {
            return Some((chain[1].1.to_owned(), chain[1].0 + 1));
        }
        let known_root = if to_pm { matches!(word, "bru" | "req" | "res") } else { matches!(word, "pm" | "postman") };
        if !known_root || chain.len() < 2 { return None; }
        let rules = if to_pm { TO_PM } else { TO_BRU };
        for len in (2..=chain.len()).rev() {
            let name = chain[..len].iter().map(|c| c.1).collect::<Vec<_>>().join(".");
            let after = chain[len - 1].0 + 1;
            let open = self.sig(after, end).filter(|&o| self.toks[o].text == "(");
            let Some(&(_, arity, template)) = rules.iter().find(|r| r.0 == name && r.1.is_some() == open.is_some()).or_else(|| rules.iter().find(|r| r.0 == name && r.1.is_none())) else { continue };
            let (values, next) = match arity {
                Some(count) => {
                    let open = open?;
                    let close = self.close(open)?;
                    let args = self.args(open, close);
                    if args.len() != count { break; }
                    if template.contains("$k") {
                        let (k, v) = self.key_value(args[0].0, args[0].1, depth)?;
                        return Some((template.replace("$k", &k).replace("$v", &v), close + 1));
                    }
                    let values: Vec<String> = args.into_iter().map(|(a, b)| self.emit(a, b, depth + 1).trim().to_owned()).collect();
                    (values, close + 1)
                }
                None => {
                    // `x.y = value` is only meaningful for the setters below
                    let eq = self.sig(after, end).filter(|&e| self.toks[e].text == "=" && self.toks.get(e + 1).is_none_or(|t| t.text != "="));
                    if let Some(eq) = eq {
                        let setter = match name.as_str() { "pm.request.url" => "req.setUrl", "pm.request.method" => "req.setMethod", _ => break };
                        let stop = self.statement_end(eq + 1, end);
                        let value = self.emit(eq + 1, stop, depth + 1).trim().to_owned();
                        return Some((format!("{setter}({value})"), stop));
                    }
                    (vec![], after)
                }
            };
            let mut text = template.to_owned();
            if name == "pm.execution.setNextRequest" && values[0] == "null" {
                text = "bru.runner.stopExecution()".into();
            }
            if name == "pm.variables.replaceIn"
                && let Some(var) = values[0].strip_prefix("\"{{process.env.\" + ").and_then(|v| v.strip_suffix(" + \"}}\""))
            {
                return Some((format!("bru.getProcessEnv({var})"), next));
            }
            let mut values = values;
            if name == "bru.getProcessEnv" {
                self.left.push("bru.getProcessEnv (scripts may not see .env values)".into());
            }
            if name == "req.setBody" && values[0].starts_with(['{', '[']) {
                values[0] = format!("JSON.stringify({})", values[0]);
            }
            if name == "pm.request.body.update" && let Some(inner) = values[0].strip_prefix("JSON.stringify(").and_then(|v| v.strip_suffix(')')).filter(|v| v.starts_with(['{', '['])) {
                values[0] = inner.to_owned();
            }
            for (n, v) in values.iter().enumerate().rev() { text = text.replace(&format!("${n}"), v); }
            return Some((text, next));
        }
        self.left.push(chain.iter().map(|c| c.1).collect::<Vec<_>>().join("."));
        None
    }

    fn statement_end(&self, from: usize, end: usize) -> usize {
        let mut depth = 0i32;
        for (i, t) in self.toks.iter().enumerate().take(end).skip(from) {
            match (t.kind, t.text) {
                (Kind::Punct, "(" | "[" | "{") => depth += 1,
                (Kind::Punct, ")" | "]" | "}") if depth == 0 => return i,
                (Kind::Punct, ")" | "]" | "}") => depth -= 1,
                (Kind::Punct, ";" | ",") if depth == 0 => return i,
                (Kind::Space, s) if depth == 0 && s.contains('\n') => return i,
                (Kind::Comment, _) if depth == 0 => return i,
                _ => {}
            }
        }
        end
    }

    /// Names the script defines itself (declarations and function parameters) are left alone.
    fn find_shadowed(&mut self) {
        const NAMES: [&str; 7] = ["bru", "req", "res", "test", "expect", "pm", "postman"];
        let sig: Vec<usize> = (0..self.toks.len()).filter(|&i| !matches!(self.toks[i].kind, Kind::Space | Kind::Comment)).collect();
        let text = |k: usize| sig.get(k).map_or("", |&i| self.toks[i].text);
        let mut found = vec![];
        for (k, &i) in sig.iter().enumerate() {
            let t = self.toks[i];
            if NAMES.contains(&t.text) && (matches!(k.checked_sub(1).map(text), Some("const" | "let" | "var" | "function" | "class")) || (text(k + 1) == "=" && text(k + 2) == ">")) {
                found.push(t.text);
            }
            if t.text == "(" && let Some(close) = self.close(i) {
                let c = sig.partition_point(|&x| x < close);
                let function = (k >= 1 && text(k - 1) == "function") || (k >= 2 && text(k - 2) == "function");
                if function || (text(c + 1) == "=" && text(c + 2) == ">") {
                    found.extend((i..close.min(i + 200)).map(|j| self.toks[j].text).filter(|x| NAMES.contains(x)));
                }
            }
        }
        self.shadowed = found;
    }
}

/// Returns the rewritten code and the calls that have no counterpart (left as written).
pub fn translate(code: &str, dir: Dir) -> (String, Vec<String>) {
    let toks = tokenize(code);
    let mut closes = vec![0; toks.len()];
    let mut open = vec![];
    for (i, t) in toks.iter().enumerate().filter(|t| t.1.kind == Kind::Punct) {
        match t.text {
            "(" | "[" | "{" => open.push(i),
            ")" | "]" | "}" => if let Some(o) = open.pop() { closes[o] = i; },
            _ => {}
        }
    }
    let mut c = Ctx { toks, closes, dir, shadowed: vec![], left: vec![] };
    c.find_shadowed();
    let end = c.toks.len();
    let out = c.emit(0, end, 0);
    let mut left = c.left;
    left.sort();
    left.dedup();
    (out, left)
}

/// Renames a root object, e.g. Insomnia's `insomnia.` to `pm.`.
pub fn rename_root(code: &str, from: &str, to: &str) -> String {
    let toks = tokenize(code);
    let mut prev = "";
    toks.iter().map(|t| {
        let out = if t.kind == Kind::Ident && t.text == from && prev != "." { to } else { t.text };
        if !matches!(t.kind, Kind::Space | Kind::Comment) { prev = t.text; }
        out
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bruno_calls_become_pm_without_touching_strings() {
        let src = "// bru.setVar('a', 1)\nbru.setVar(\"k\", res.getBody().id); /* res.status */\nconst s = 'res.body' + `n=${res.status}` + /res.body/.source;\ntest(\"ok\", function () { expect(res.getStatus()).to.equal(200); });\nreq.setHeader('X', bru.getEnvVar('y'));\nbru.runner.stopExecution()";
        let (out, left) = translate(src, Dir::ToPm);
        assert_eq!(out, "// bru.setVar('a', 1)\npm.variables.set(\"k\", pm.response.json().id); /* res.status */\nconst s = 'res.body' + `n=${pm.response.code}` + /res.body/.source;\npm.test(\"ok\", function () { pm.expect(pm.response.code).to.equal(200); });\npm.request.headers.upsert({ key: 'X', value: pm.environment.get('y') });\npm.execution.setNextRequest(null)");
        assert!(left.is_empty(), "{left:?}");
        let (back, left) = translate(&out, Dir::ToBru);
        assert!(left.is_empty(), "{left:?}");
        assert_eq!(translate(&back, Dir::ToPm).0, out);
        assert!(back.contains("req.setHeader('X', bru.getEnvVar('y'))") && back.contains("bru.runner.stopExecution()"));
    }

    #[test]
    fn unknown_calls_are_kept_and_reported_and_own_names_are_left() {
        let (out, left) = translate("bru.sleep(5); bru.setEnvVar('a', 1, {persist: true}); const res = await x(); res.status; a.res.body", Dir::ToPm);
        assert_eq!(out, "bru.sleep(5); bru.setEnvVar('a', 1, {persist: true}); const res = await x(); res.status; a.res.body");
        assert_eq!(left, ["bru.setEnvVar", "bru.sleep"]);
        assert_eq!(translate("x((res) => res.body)", Dir::ToPm).0, "x((res) => res.body)");
        let (out, left) = translate("pm.request.url = base + '/x';\npm.sendRequest(u)", Dir::ToBru);
        assert_eq!(out, "req.setUrl(base + '/x');\npm.sendRequest(u)");
        assert_eq!(left, ["pm.sendRequest"]);
        // truncated and non-ASCII input must not panic
        for s in ["bru.setVar(\"é", "`${res.body", "/*", "req.setHeader((((", "é.bru", "'\\"] { translate(s, Dir::ToPm); translate(s, Dir::ToBru); }
        translate(&"pm.variables.get(".repeat(5000), Dir::ToBru);
    }

    #[test]
    fn insomnia_root_is_renamed() {
        assert_eq!(rename_root("insomnia.x('insomnia.y'); a.insomnia", "insomnia", "pm"), "pm.x('insomnia.y'); a.insomnia");
    }
}
