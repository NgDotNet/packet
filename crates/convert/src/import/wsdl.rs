//! WSDL 1.1 with SOAP 1.1/1.2 bindings.
use super::{Imported, xml::{self, Node}};
use crate::util::*;
use anyhow::{Result, bail};
use packet_core::*;
use indexmap::IndexMap;

/// Generated XML: per operation, and for the whole document.
const MAX_BODY: usize = 256 << 10;
const MAX_OUTPUT: usize = 32 << 20;
const MAX_PORTS: usize = 200;

fn local(q: &str) -> &str {
    q.rsplit(':').next().unwrap_or(q)
}
fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[derive(Default)]
struct Schema<'a> {
    elements: IndexMap<&'a str, (&'a Node, &'a str)>,
    types: IndexMap<&'a str, &'a Node>,
}

fn sample_of(t: &str) -> &'static str {
    match local(t) {
        "int" | "integer" | "long" | "short" | "byte" | "unsignedInt" | "decimal" | "float" | "double" | "nonNegativeInteger" | "positiveInteger" => "0",
        "boolean" => "true",
        "dateTime" => "2024-01-01T00:00:00Z",
        "date" => "2024-01-01",
        _ => "string",
    }
}

impl<'a> Schema<'a> {
    fn element(&self, out: &mut String, e: &'a Node, prefix: &str, indent: usize, depth: usize, budget: &mut usize) {
        let e = match e.attr("ref") {
            "" => e,
            r => self.elements.get(local(r)).map_or(e, |x| x.0),
        };
        let name = if e.attr("name").is_empty() { local(e.attr("ref")) } else { e.attr("name") };
        let name: String = name.chars().filter(|c| c.is_alphanumeric() || "_-.".contains(*c)).collect();
        if name.is_empty() || *budget == 0 || out.len() > MAX_BODY {
            return;
        }
        *budget -= 1;
        let pad = "  ".repeat(indent);
        let tag = if prefix.is_empty() { name } else { format!("{prefix}:{name}") };
        let ty = e.attr("type");
        let complex = e.child("complexType").or_else(|| self.types.get(local(ty)).copied().filter(|t| t.name == "complexType"));
        match complex {
            Some(c) if depth < 8 => {
                let mut inner = String::new();
                self.complex(&mut inner, c, indent + 1, depth + 1, budget);
                if inner.is_empty() {
                    out.push_str(&format!("{pad}<{tag}/>\n"));
                } else {
                    out.push_str(&format!("{pad}<{tag}>\n{inner}{pad}</{tag}>\n"));
                }
            }
            Some(_) => out.push_str(&format!("{pad}<{tag}/>\n")),
            None => {
                let simple = self.types.get(local(ty)).copied().or_else(|| e.child("simpleType"));
                let restriction = simple.and_then(|s| s.child("restriction"));
                let v = match restriction {
                    Some(r) => r.child("enumeration").map_or_else(|| sample_of(r.attr("base")).to_owned(), |x| esc(x.attr("value"))),
                    None => sample_of(ty).to_owned(),
                };
                out.push_str(&format!("{pad}<{tag}>{v}</{tag}>\n"));
            }
        }
    }
    fn complex(&self, out: &mut String, c: &'a Node, indent: usize, depth: usize, budget: &mut usize) {
        for n in &c.children {
            if depth > 12 || *budget == 0 || out.len() > MAX_BODY {
                return;
            }
            // types that extend themselves would otherwise branch without ever emitting an element
            *budget -= 1;
            match n.name.as_str() {
                "element" => self.element(out, n, "", indent, depth, budget),
                "sequence" | "all" | "complexContent" | "simpleContent" => self.complex(out, n, indent, depth + 1, budget),
                "choice" => {
                    if let Some(first) = n.child("element") {
                        self.element(out, first, "", indent, depth, budget);
                    }
                }
                "extension" => {
                    if let Some(base) = self.types.get(local(n.attr("base"))) {
                        self.complex(out, base, indent, depth + 1, budget);
                    }
                    self.complex(out, n, indent, depth + 1, budget);
                }
                _ => {}
            }
        }
    }
}

fn envelope_size(r: &Request) -> usize {
    let body = match &r.body { Body::Raw { text, .. } => text.len(), _ => 0 };
    body + r.name.len() + r.docs.len() + r.url.len() + r.headers.iter().map(|h| h.value.len()).sum::<usize>()
}

pub fn import(name: &str, text: &str) -> Result<Imported> {
    let mut w = vec![];
    let root = xml::parse(text, &mut w)?;
    if root.name == "description" {
        bail!("WSDL 2.0 is not supported");
    }
    if root.name == "application" {
        bail!("WADL is not supported");
    }
    if root.name != "definitions" {
        bail!("unsupported XML document <{}>: expected a WSDL 1.1 <definitions>", root.name);
    }
    let tns = root.attr("targetNamespace");
    let mut schema = Schema::default();
    for t in root.all("types") {
        for s in t.all("schema") {
            let ns = s.attr("targetNamespace");
            for c in &s.children {
                match c.name.as_str() {
                    "element" => { schema.elements.insert(c.attr("name"), (c, ns)); }
                    "complexType" | "simpleType" => { schema.types.insert(c.attr("name"), c); }
                    "import" | "include" if !c.attr("schemaLocation").is_empty() => w.push(format!("schema import `{}` was not followed", c.attr("schemaLocation"))),
                    _ => {}
                }
            }
        }
    }
    for i in root.all("import") {
        w.push(format!("WSDL import `{}` was not followed", i.attr("location")));
    }
    let messages: IndexMap<&str, &Node> = root.all("message").map(|m| (m.attr("name"), m)).collect();
    let port_types: IndexMap<&str, &Node> = root.all("portType").map(|m| (m.attr("name"), m)).collect();
    let bindings: IndexMap<&str, &Node> = root.all("binding").map(|m| (m.attr("name"), m)).collect();

    let mut c = Collection { name: root.child("service").map(|s| s.attr("name")).filter(|n| !n.is_empty()).unwrap_or(name).to_owned(), ..Default::default() };
    let is_soap = |n: &Node| n.attrs.iter().any(|a| a.0 == "transport") || n.attrs.iter().any(|a| a.0 == "style");
    let mut total = 0;
    let (mut ports, mut output) = (0, 0);
    for service in root.all("service") {
        for port in service.all("port") {
            ports += 1;
            if ports > MAX_PORTS || output > MAX_OUTPUT {
                w.push("the WSDL is too large; only part of it was imported".into());
                break;
            }
            let Some(binding) = bindings.get(local(port.attr("binding"))) else {
                w.push(format!("port `{}` refers to a missing binding", port.attr("name")));
                continue;
            };
            let address = port.child("address").map(|a| a.attr("location")).unwrap_or("");
            let Some(soap) = binding.children.iter().find(|n| n.name == "binding" && is_soap(n)) else {
                w.push(format!("port `{}`: non-SOAP binding skipped", port.attr("name")));
                continue;
            };
            // prefix-independent SOAP version detection
            let ns_key = format!("xmlns:{}", soap.prefix);
            let soap12 = root.attr(&ns_key).contains("soap12") || soap.prefix.contains("12");
            let var_name = format!("url_{}", port.attr("name"));
            add_var(&mut c.variables, &var_name, address);
            let pt = port_types.get(local(binding.attr("type")));
            for op in binding.all("operation") {
                total += 1;
                if output > MAX_OUTPUT {
                    break;
                }
                if total > 1000 {
                    w.push("only the first 1000 operations were imported".into());
                    break;
                }
                let op_name = op.attr("name");
                let action = op.child("operation").map(|o| o.attr("soapAction")).unwrap_or("");
                let rpc = op.child("operation").map_or(soap.attr("style"), |o| if o.attr("style").is_empty() { soap.attr("style") } else { o.attr("style") }) == "rpc";
                let abstract_op = pt.and_then(|p| p.all("operation").find(|o| o.attr("name") == op_name));
                let message = abstract_op.and_then(|o| o.child("input")).and_then(|i| messages.get(local(i.attr("message"))));
                let mut body = String::new();
                let mut ns = tns;
                let mut budget = 3_000;
                if rpc {
                    for p in message.iter().flat_map(|m| m.all("part")) {
                        body.push_str(&format!("      <{0}>{1}</{0}>\n", esc(p.attr("name")), sample_of(p.attr("type"))));
                    }
                    body = format!("    <tns:{0}>\n{body}    </tns:{0}>\n", esc(op_name));
                } else {
                    for p in message.iter().flat_map(|m| m.all("part")) {
                        match schema.elements.get(local(p.attr("element"))) {
                            Some((e, n)) => {
                                if !n.is_empty() {
                                    ns = n;
                                }
                                schema.element(&mut body, e, "tns", 2, 0, &mut budget);
                            }
                            None => w.push(format!("{op_name}: message element `{}` is not defined in the file", p.attr("element"))),
                        }
                    }
                }
                let env_ns = if soap12 { "http://www.w3.org/2003/05/soap-envelope" } else { "http://schemas.xmlsoap.org/soap/envelope/" };
                let envelope = format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<soap:Envelope xmlns:soap=\"{env_ns}\" xmlns:tns=\"{}\">\n  <soap:Header/>\n  <soap:Body>\n{body}  </soap:Body>\n</soap:Envelope>", esc(ns));
                let headers = if soap12 {
                    let a = if action.is_empty() { String::new() } else { format!("; action=\"{action}\"") };
                    vec![KeyValue::new("Content-Type", format!("application/soap+xml; charset=utf-8{a}"))]
                } else {
                    vec![KeyValue::new("Content-Type", "text/xml; charset=utf-8"), KeyValue::new("SOAPAction", format!("\"{action}\""))]
                };
                let r = Request {
                    name: op_name.into(),
                    method: "POST".into(),
                    url: format!("{{{{{var_name}}}}}"),
                    headers,
                    body: Body::Raw { lang: RawLang::Xml, text: envelope },
                    docs: abstract_op.and_then(|o| o.child("documentation")).map(|d| d.text.trim().to_owned()).unwrap_or_default(),
                    ..Default::default()
                };
                output += envelope_size(&r);
                insert_at(&mut c.items, &[port.attr("name").to_owned()], Item::Request(Box::new(r)));
            }
        }
    }
    if c.items.is_empty() {
        bail!("no SOAP operations found in the WSDL");
    }
    w.sort();
    w.dedup();
    Ok(Imported::one("wsdl-1.1", c, w))
}
