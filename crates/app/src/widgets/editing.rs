//! Text operations of the code editor. Selections are (start, end) in characters.
pub type Sel = (usize, usize);

fn byte(s: &str, c: usize) -> usize { s.char_indices().nth(c).map_or(s.len(), |x| x.0) }
fn chars(s: &str, b: usize) -> usize { s[..b].chars().count() }
fn pair(c: char) -> Option<char> { match c { '{' => Some('}'), '[' => Some(']'), '(' => Some(')'), '"' => Some('"'), '\'' => Some('\''), _ => None } }

/// Auto-close behaviour for a typed character; `None` leaves it to the text field.
pub fn type_char(text: &mut String, (a, b): Sel, c: char) -> Option<Sel> {
    let (ba, bb) = (byte(text, a), byte(text, b));
    let next = text[bb..].chars().next();
    if a == b && next == Some(c) && matches!(c, '}' | ']' | ')' | '"' | '\'') { return Some((a + 1, a + 1)); }
    let close = pair(c)?;
    if a != b {
        text.insert(bb, close);
        text.insert(ba, c);
        return Some((a + 1, b + 1));
    }
    let room = next.is_none_or(|n| n.is_whitespace() || matches!(n, '}' | ']' | ')' | ',' | ':' | ';'));
    // A quote right after a word is an apostrophe or a closing quote.
    let after_word = matches!(c, '"' | '\'') && text[..ba].chars().next_back().is_some_and(|p| p.is_alphanumeric() || p == c);
    if !room || after_word { return None; }
    text.insert(ba, close);
    text.insert(ba, c);
    Some((a + 1, a + 1))
}

/// Backspace between an empty pair removes both.
pub fn backspace(text: &mut String, (a, b): Sel) -> Option<Sel> {
    if a != b || a == 0 { return None; }
    let at = byte(text, a);
    let prev = text[..at].chars().next_back()?;
    if text[at..].chars().next() != pair(prev) || pair(prev).is_none() { return None; }
    text.replace_range(at - prev.len_utf8()..at + 1, "");
    Some((a - 1, a - 1))
}

pub fn insert(text: &mut String, (a, b): Sel, s: &str) -> Sel {
    let (ba, bb) = (byte(text, a), byte(text, b));
    text.replace_range(ba..bb, s);
    let at = a + s.chars().count();
    (at, at)
}

/// New line keeping the indentation, one level deeper after an opening bracket.
pub fn enter(text: &mut String, (a, b): Sel, unit: &str) -> Sel {
    let ba = byte(text, a);
    let start = text[..ba].rfind('\n').map_or(0, |i| i + 1);
    let indent: String = text[start..ba].chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    let prev = text[..ba].trim_end_matches([' ', '\t']).chars().next_back();
    let deeper = matches!(prev, Some('{' | '[' | '('));
    let next = text[byte(text, b)..].chars().next();
    let mut ins = format!("\n{indent}{}", if deeper { unit } else { "" });
    let caret = a + ins.chars().count();
    if deeper && next == prev.and_then(pair) { ins.push('\n'); ins.push_str(&indent); }
    insert(text, (a, b), &ins);
    (caret, caret)
}

/// Byte range of the whole lines touched by the selection, without the final newline.
fn lines(text: &str, (a, b): Sel) -> (usize, usize) {
    let (ba, bb) = (byte(text, a), byte(text, b));
    let start = text[..ba].rfind('\n').map_or(0, |i| i + 1);
    // A selection ending at the start of a line does not include that line.
    let bb = if bb > ba && text[..bb].ends_with('\n') { bb - 1 } else { bb };
    (start, text[bb..].find('\n').map_or(text.len(), |i| bb + i))
}

fn map_lines(text: &mut String, sel: Sel, f: impl Fn(&str) -> String) -> Sel {
    let (s, e) = lines(text, sel);
    let old = text[s..e].to_string();
    let new = old.split('\n').map(f).collect::<Vec<_>>().join("\n");
    text.replace_range(s..e, &new);
    let start = chars(text, s);
    if sel.0 == sel.1 {
        let delta = new.chars().count() as isize - old.chars().count() as isize;
        let c = (sel.0 as isize + delta).max(start as isize) as usize;
        (c, c)
    } else {
        (start, start + new.chars().count())
    }
}

pub fn indent(text: &mut String, sel: Sel, unit: &str, outdent: bool) -> Sel {
    if outdent {
        return map_lines(text, sel, |l| l.strip_prefix(unit).or_else(|| l.strip_prefix('\t')).unwrap_or_else(|| {
            let n = l.chars().take_while(|c| *c == ' ').count().min(unit.len());
            &l[n..]
        }).to_string());
    }
    let (s, e) = lines(text, sel);
    if sel.0 == sel.1 || !text[s..e].contains('\n') { return insert(text, sel, unit); }
    map_lines(text, sel, |l| if l.is_empty() { String::new() } else { format!("{unit}{l}") })
}

/// Comments every line, or uncomments when all non-blank lines already are.
pub fn toggle_comment(text: &mut String, sel: Sel, open: &str, close: &str) -> Sel {
    let (s, e) = lines(text, sel);
    let all = text[s..e].split('\n').filter(|l| !l.trim().is_empty()).all(|l| l.trim_start().starts_with(open));
    map_lines(text, sel, |l| {
        if l.trim().is_empty() { return l.to_string(); }
        let (ws, body) = l.split_at(l.len() - l.trim_start().len());
        if all {
            let body = body.strip_prefix(open).unwrap_or(body);
            let body = body.strip_prefix(' ').unwrap_or(body);
            let body = if close.is_empty() { body } else { body.strip_suffix(close).map_or(body, |b| b.strip_suffix(' ').unwrap_or(b)) };
            format!("{ws}{body}")
        } else if close.is_empty() {
            format!("{ws}{open} {body}")
        } else {
            format!("{ws}{open} {body} {close}")
        }
    })
}

pub fn delete_lines(text: &mut String, sel: Sel) -> Sel {
    let (s, e) = lines(text, sel);
    let range = if e < text.len() { s..e + 1 } else { s.saturating_sub(1)..e };
    let at = range.start;
    text.replace_range(range, "");
    let c = chars(text, at.min(text.len()));
    (c, c)
}

pub fn duplicate_lines(text: &mut String, sel: Sel) -> Sel {
    let (s, e) = lines(text, sel);
    let copy = format!("\n{}", &text[s..e]);
    let n = copy.chars().count();
    text.insert_str(e, &copy);
    (sel.0 + n, sel.1 + n)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn auto_close_and_skip() {
        let mut t = String::new();
        assert_eq!(type_char(&mut t, (0, 0), '{'), Some((1, 1)));
        assert_eq!(t, "{}");
        assert_eq!(type_char(&mut t, (1, 1), '}'), Some((2, 2)));
        assert_eq!(backspace(&mut t, (1, 1)), Some((0, 0)));
        assert_eq!(t, "");
        let mut w = "don".to_string();
        assert_eq!(type_char(&mut w, (3, 3), '\''), None);
        let mut s = "abc".to_string();
        assert_eq!(type_char(&mut s, (0, 3), '('), Some((1, 4)));
        assert_eq!(s, "(abc)");
    }
    #[test] fn enter_indent_comment_lines() {
        let mut t = "a {}".to_string();
        assert_eq!(enter(&mut t, (3, 3), "  "), (6, 6));
        assert_eq!(t, "a {\n  \n}");
        let mut t = "x\ny".to_string();
        let sel = indent(&mut t, (0, 3), "  ", false);
        assert_eq!(t, "  x\n  y");
        indent(&mut t, sel, "  ", true);
        assert_eq!(t, "x\ny");
        let sel = toggle_comment(&mut t, (0, 3), "//", "");
        assert_eq!(t, "// x\n// y");
        toggle_comment(&mut t, sel, "//", "");
        assert_eq!(t, "x\ny");
        toggle_comment(&mut t, (0, 0), "<!--", "-->");
        assert_eq!(t, "<!-- x -->\ny");
        duplicate_lines(&mut t, (0, 0));
        delete_lines(&mut t, (0, 0));
        assert_eq!(t, "<!-- x -->\ny");
    }
}
