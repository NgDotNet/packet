//! A minimal bounded XML tree. Only predefined and numeric character references are expanded.
use anyhow::{Result, anyhow, bail};
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

#[derive(Debug, Default)]
pub struct Node {
    /// Local name, without prefix.
    pub name: String,
    pub prefix: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
    pub text: String,
}

impl Node {
    pub fn attr(&self, name: &str) -> &str {
        self.attrs.iter().find(|a| a.0 == name).map_or("", |a| &a.1)
    }
    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> {
        self.children.iter().filter(move |c| c.name == name)
    }
    pub fn child<'a>(&'a self, name: &'a str) -> Option<&'a Node> {
        self.all(name).next()
    }
}

const MAX_DEPTH: usize = 100;
const MAX_NODES: usize = 200_000;

fn node(e: &BytesStart) -> Node {
    let full = e.name().as_ref().to_string();
    let (prefix, name) = full.split_once(':').map_or(("", full.as_str()), |(p, n)| (p, n));
    let attrs = e
        .attributes()
        // the duplicate check compares every pair of attributes
        .with_checks(false)
        .flatten()
        .map(|a| {
            let k = a.key.as_ref().to_string();
            let v = a.normalized_value(XmlVersion::Implicit1_0).map(|v| v.into_owned()).unwrap_or_else(|_| a.value.to_string());
            (k, v)
        })
        .collect();
    Node { name: name.into(), prefix: prefix.into(), attrs, ..Default::default() }
}

pub fn parse(text: &str, warnings: &mut Vec<String>) -> Result<Node> {
    if text.len() > 16 << 20 {
        bail!("XML document is too large");
    }
    let mut r = Reader::from_str(text);
    let mut stack = vec![Node::default()];
    let mut count = 0;
    loop {
        let ev = r.read_event().map_err(|e| anyhow!("invalid XML: {e}"))?;
        match ev {
            Event::Start(e) => {
                count += 1;
                if stack.len() > MAX_DEPTH || count > MAX_NODES {
                    bail!("XML document is too deep or too large");
                }
                stack.push(node(&e));
            }
            Event::Empty(e) => {
                count += 1;
                if count > MAX_NODES {
                    bail!("XML document is too large");
                }
                if let Some(top) = stack.last_mut() {
                    top.children.push(node(&e));
                }
            }
            Event::End(_) => {
                if stack.len() < 2 {
                    bail!("invalid XML: unbalanced end tag");
                }
                if let Some(n) = stack.pop()
                    && let Some(top) = stack.last_mut()
                {
                    top.children.push(n);
                }
            }
            Event::Text(t) => {
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&t);
                }
            }
            Event::CData(t) => {
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&t);
                }
            }
            Event::GeneralRef(e) => {
                let name = e.to_string();
                let ch = match name.as_str() {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    _ => e.resolve_char_ref().ok().flatten(),
                };
                if let Some(top) = stack.last_mut() {
                    match ch {
                        Some(c) => top.text.push(c),
                        None => {
                            top.text.push_str(&format!("&{name};"));
                            let m = format!("XML entity `&{name};` was not expanded");
                            if warnings.len() < 100 && !warnings.contains(&m) {
                                warnings.push(m);
                            }
                        }
                    }
                }
            }
            Event::DocType(_) if warnings.len() < 100 => warnings.push("DOCTYPE was ignored; entities are never expanded".into()),
            Event::Eof => break,
            _ => {}
        }
    }
    if stack.len() != 1 {
        bail!("invalid XML: unclosed element");
    }
    stack.pop().and_then(|mut d| (!d.children.is_empty()).then(|| d.children.remove(0))).ok_or_else(|| anyhow!("empty XML document"))
}
