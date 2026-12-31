//! URL, JSON Schema, XML and CSV parsing.
use anyhow::{anyhow, bail};
use quick_xml::{Reader, XmlVersion, events::{BytesStart, Event}};
use serde_json::{Value as Json, json};
use super::text;

fn url(a: &Json) -> anyhow::Result<Json> {
    let input = text(a, "input")?;
    let parsed = match a["base"].as_str() {
        Some(base) => url::Url::parse(base).and_then(|b| b.join(input)),
        None => url::Url::parse(input),
    };
    let Ok(u) = parsed else { return Ok(json!({ "error": true })) };
    let port = u.port().map(|p| p.to_string()).unwrap_or_default();
    let hostname = u.host_str().unwrap_or("");
    Ok(json!({
        "href": u.as_str(), "protocol": format!("{}:", u.scheme()), "username": u.username(), "password": u.password().unwrap_or(""),
        "hostname": hostname, "port": port, "host": if port.is_empty() { hostname.to_owned() } else { format!("{hostname}:{port}") },
        "pathname": u.path(), "search": u.query().filter(|q| !q.is_empty()).map(|q| format!("?{q}")).unwrap_or_default(),
        "hash": u.fragment().filter(|f| !f.is_empty()).map(|f| format!("#{f}")).unwrap_or_default(),
    }))
}

fn schema(a: &Json) -> anyhow::Result<Json> {
    // No resolver features are enabled, so a schema cannot make the sandbox read files or URLs.
    let validator = match jsonschema::validator_for(&a["schema"]) {
        Ok(v) => v,
        Err(e) => return Ok(json!({ "error": e.to_string(), "errors": [] })),
    };
    let errors: Vec<Json> = validator.iter_errors(&a["data"]).take(100).map(|e| json!({
        "instancePath": e.instance_path().to_string(), "schemaPath": e.schema_path().to_string(),
        "keyword": e.kind().keyword(), "message": e.to_string(),
    })).collect();
    Ok(json!({ "errors": errors }))
}

struct Node { name: String, attrs: Vec<(String, String)>, children: Vec<Node>, text: String }
impl Node {
    fn into_json(self) -> Json {
        json!({ "name": self.name, "attrs": self.attrs, "text": self.text, "children": self.children.into_iter().map(Node::into_json).collect::<Vec<_>>() })
    }
}

fn element(e: &BytesStart) -> anyhow::Result<Node> {
    let mut attrs = Vec::new();
    for a in e.attributes() {
        let a = a?;
        attrs.push((String::from(a.key.as_ref()), a.normalized_value(XmlVersion::Implicit1_0)?.into_owned()));
    }
    Ok(Node { name: String::from(e.name().as_ref()), attrs, children: vec![], text: String::new() })
}

fn xml(input: &str) -> anyhow::Result<Node> {
    let mut reader = Reader::from_str(input.trim_start_matches('\u{feff}').trim_start());
    let mut stack: Vec<Node> = Vec::new();
    let mut root = None;
    fn close(node: Node, stack: &mut [Node], root: &mut Option<Node>) -> anyhow::Result<()> {
        match stack.last_mut() {
            Some(parent) => parent.children.push(node),
            None if root.is_none() => *root = Some(node),
            None => bail!("more than one root element"),
        }
        Ok(())
    }
    loop {
        match reader.read_event()? {
            Event::Start(e) => {
                // Deeper documents would overflow the stack when converted.
                anyhow::ensure!(stack.len() < 100, "XML is nested too deeply");
                stack.push(element(&e)?);
            }
            Event::Empty(e) => close(element(&e)?, &mut stack, &mut root)?,
            Event::End(_) => {
                let node = stack.pop().ok_or_else(|| anyhow!("unexpected closing tag"))?;
                close(node, &mut stack, &mut root)?;
            }
            Event::Text(t) => match stack.last_mut() {
                Some(n) => n.text.push_str(&t.xml10_content()),
                None => anyhow::ensure!(t.xml10_content().trim().is_empty(), "text outside of the root element"),
            },
            Event::CData(t) => if let Some(n) = stack.last_mut() { n.text.push_str(&t.xml10_content()) },
            Event::GeneralRef(r) => {
                let Some(n) = stack.last_mut() else { bail!("entity outside of the root element") };
                match r.resolve_char_ref()? {
                    Some(c) => n.text.push(c),
                    None => n.text.push_str(quick_xml::escape::resolve_predefined_entity(&r).ok_or_else(|| anyhow!("unknown entity &{};", &*r))?),
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    anyhow::ensure!(stack.is_empty(), "unclosed tag <{}>", stack.last().map(|n| n.name.as_str()).unwrap_or(""));
    root.ok_or_else(|| anyhow!("no XML element found"))
}

fn csv_rows(a: &Json) -> anyhow::Result<Vec<Vec<String>>> {
    let byte = |k: &str| -> anyhow::Result<u8> {
        match text(a, k)?.as_bytes() {
            [b] => Ok(*b),
            _ => bail!("csv {k} must be a single ASCII character"),
        }
    };
    let trim = a["trim"] == true;
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .delimiter(byte("delimiter")?)
        .quote(byte("quote")?)
        .flexible(a["relax"] == true)
        .trim(if trim { csv::Trim::All } else { csv::Trim::None })
        .from_reader(text(a, "input")?.trim_start_matches('\u{feff}').as_bytes());
    let mut rows = Vec::new();
    for record in reader.records() {
        let row: Vec<String> = record?.iter().map(str::to_owned).collect();
        if a["skipEmpty"] == true && row.iter().all(String::is_empty) { continue; }
        rows.push(row);
    }
    Ok(rows)
}

pub(super) fn call(op: &str, a: &Json) -> anyhow::Result<Json> {
    Ok(match op {
        "url" => url(a)?,
        "schema" => schema(a)?,
        "xml" => match xml(text(a, "xml")?) {
            Ok(root) => json!({ "root": root.into_json() }),
            Err(e) => json!({ "error": format!("XML: {e}") }),
        },
        "csv" => match csv_rows(a) {
            Ok(rows) => json!({ "rows": rows }),
            Err(e) => json!({ "error": format!("CSV: {e}") }),
        },
        _ => bail!("unknown operation {op}"),
    })
}
