//! Code folding: the editor shows a view in which folded blocks are replaced by a `⋯n⋯` marker.
use std::ops::Range;

#[derive(Clone, Default)]
pub struct Folds { pub view: String, pub hidden: Vec<String> }

fn marker(i: usize) -> String { format!("⋯{i}⋯") }

pub fn expand(view: &str, hidden: &[String]) -> String {
    let mut out = view.to_string();
    // Later folds may contain the markers of earlier ones, never the reverse.
    for (i, h) in hidden.iter().enumerate().rev() {
        let m = marker(i);
        if out.contains(&m) { out = out.replacen(&m, h, 1); }
    }
    out
}

/// Position after the bracket matching the one at `open`, skipping strings.
fn matching(s: &str, open: usize) -> Option<usize> {
    let mut depth = 0;
    let mut quote = None;
    let mut escaped = false;
    for (i, c) in s[open..].char_indices() {
        if let Some(q) = quote {
            if escaped { escaped = false; } else if c == '\\' { escaped = true; } else if c == q || c == '\n' { quote = None; }
            continue;
        }
        match c {
            '"' | '\'' | '`' => quote = Some(c),
            '{' | '[' | '(' => depth += 1,
            '}' | ']' | ')' => { depth -= 1; if depth == 0 { return Some(open + i); } }
            _ => {}
        }
    }
    None
}

/// For every foldable line (0-based): the byte range that folding it hides.
pub fn regions(text: &str, by_indent: bool) -> Vec<(usize, Range<usize>)> {
    if text.len() > 200_000 { return vec![]; }
    let mut out = vec![];
    let lines: Vec<(usize, &str)> = text.split('\n').scan(0, |at, l| { let s = *at; *at += l.len() + 1; Some((s, l)) }).collect();
    let indent = |l: &str| l.len() - l.trim_start().len();
    for (n, (start, line)) in lines.iter().enumerate() {
        let t = line.trim_end();
        if t.ends_with(['{', '[', '(']) {
            let open = start + t.len() - 1;
            if let Some(close) = matching(text, open) && text[open..close].contains('\n') { out.push((n, open + 1..close)); }
        } else if by_indent && !t.is_empty() {
            let deeper = lines[n + 1..].iter().take_while(|(_, l)| l.trim().is_empty() || indent(l) > indent(line)).filter(|(_, l)| !l.trim().is_empty()).last();
            if let Some((s, l)) = deeper { out.push((n, start + line.len()..s + l.len())); }
        }
    }
    out
}

impl Folds {
    pub fn active(&self) -> bool { !self.hidden.is_empty() }
    pub fn fold(&mut self, view: &mut String, r: Range<usize>) {
        let m = marker(self.hidden.len());
        self.hidden.push(view[r.clone()].to_string());
        view.replace_range(r, &m);
    }
    /// Unfolds the markers found on 0-based `line` of the view.
    pub fn unfold_line(&mut self, view: &mut String, line: usize) {
        let Some(text) = view.split('\n').nth(line).map(str::to_string) else { return };
        for (i, h) in self.hidden.iter().enumerate() {
            let m = marker(i);
            if text.contains(&m) { *view = view.replacen(&m, h, 1); }
        }
        if !(0..self.hidden.len()).any(|i| view.contains(&marker(i))) { self.hidden.clear(); }
    }
    pub fn unfold_all(&mut self, view: &mut String) { *view = expand(view, &self.hidden); self.hidden.clear(); }
    pub fn fold_all(&mut self, view: &mut String, by_indent: bool) {
        // Innermost first, so that unfolding one level keeps the deeper ones closed.
        while let Some((_, r)) = regions(view, by_indent).into_iter().rfind(|(n, _)| *n > 0) { self.fold(view, r); }
    }
    /// Lines of the real text that a view line stands for, minus one.
    pub fn extra_lines(&self, view_line: &str) -> usize { expand(view_line, &self.hidden).matches('\n').count() }
    pub fn is_folded(&self, view_line: &str) -> bool { self.active() && view_line.contains('⋯') }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn fold_unfold_round_trip() {
        let src = "{\n  \"a\": [\n    1,\n    \"}\"\n  ],\n  \"b\": 2\n}";
        let mut view = src.to_string();
        let mut f = Folds::default();
        let r = regions(&view, false);
        assert_eq!(r.iter().map(|x| x.0).collect::<Vec<_>>(), [0, 1]);
        f.fold_all(&mut view, false);
        assert_eq!(view, "{\n  \"a\": [⋯0⋯],\n  \"b\": 2\n}");
        assert_eq!(f.extra_lines("  \"a\": [⋯0⋯],"), 3);
        assert_eq!(expand(&view, &f.hidden), src);
        let outer = regions(&view, false)[0].1.clone();
        f.fold(&mut view, outer);
        assert_eq!(view, "{⋯1⋯}");
        assert_eq!(expand(&view, &f.hidden), src);
        f.unfold_line(&mut view, 0);
        f.unfold_all(&mut view);
        assert_eq!(view, src);
    }
}
