//! GraphQL SDL: one request per root field, with a depth-limited selection set.
use super::Imported;
use crate::util::*;
use anyhow::{Result, anyhow, bail};
use packet_core::*;
use graphql_parser::schema::{Definition, Document, Field, Type, TypeDefinition, TypeExtension, Value as GqlValue, parse_schema};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

const DEPTH: usize = 3;
const FIELD_BUDGET: usize = 400;

pub fn looks_like(t: &str) -> bool {
    t.lines().any(|l| {
        let l = l.trim_start();
        ["type Query", "type Mutation", "type Subscription", "schema {", "schema{", "extend type ", "input ", "scalar ", "directive @", "interface ", "union ", "enum "].iter().any(|p| l.starts_with(p))
            || (l.starts_with("type ") && l.trim_end().ends_with('{'))
    })
}

#[derive(Default)]
struct Types<'a> {
    objects: IndexMap<&'a str, Vec<&'a Field<'a, String>>>,
    unions: IndexMap<&'a str, Vec<&'a str>>,
    enums: IndexMap<&'a str, &'a str>,
    inputs: IndexMap<&'a str, Vec<(&'a str, &'a Type<'a, String>)>>,
}

fn named<'a>(t: &'a Type<'a, String>) -> &'a str {
    match t {
        Type::NamedType(n) => n,
        Type::ListType(i) | Type::NonNullType(i) => named(i),
    }
}
fn render(t: &Type<String>) -> String {
    match t {
        Type::NamedType(n) => n.clone(),
        Type::ListType(i) => format!("[{}]", render(i)),
        Type::NonNullType(i) => format!("{}!", render(i)),
    }
}
fn deprecated(f: &Field<String>) -> bool {
    f.directives.iter().any(|d| d.name == "deprecated" && d.arguments.iter().all(|a| !matches!(a.1, GqlValue::Null)))
}

fn sample(types: &Types, t: &Type<String>, depth: usize, budget: &mut usize) -> Value {
    if *budget == 0 {
        return Value::Null;
    }
    *budget -= 1;
    match t {
        Type::NonNullType(i) => sample(types, i, depth, budget),
        Type::ListType(i) => json!([sample(types, i, depth, budget)]),
        Type::NamedType(n) => match n.as_str() {
            "Int" => json!(0),
            "Float" => json!(0.0),
            "Boolean" => json!(true),
            "String" => json!("string"),
            "ID" => json!("1"),
            n => {
                if let Some(v) = types.enums.get(n) {
                    json!(v)
                } else if let Some(fields) = types.inputs.get(n) {
                    if depth >= DEPTH {
                        return json!({});
                    }
                    let mut out = Map::new();
                    for (k, t) in fields {
                        if *budget == 0 {
                            break;
                        }
                        out.insert((*k).to_string(), sample(types, t, depth + 1, budget));
                    }
                    Value::Object(out)
                } else {
                    json!("")
                }
            }
        },
    }
}

/// Returns `None` when the type needs sub-fields but none can be selected.
fn selection(types: &Types, ty: &str, depth: usize, indent: usize, seen: &mut Vec<String>, budget: &mut usize) -> Option<String> {
    let pad = "  ".repeat(indent);
    if let Some(members) = types.unions.get(ty) {
        // a union may name itself or another union
        if depth >= DEPTH || seen.iter().any(|s| s == ty) {
            return None;
        }
        seen.push(ty.to_owned());
        let mut out = format!("{pad}__typename\n");
        for m in members {
            if *budget == 0 {
                break;
            }
            *budget -= 1;
            if let Some(body) = selection(types, m, depth, indent + 1, seen, budget)
                && !body.is_empty()
            {
                out.push_str(&format!("{pad}... on {m} {{\n{body}{pad}}}\n"));
            }
        }
        seen.pop();
        return Some(out);
    }
    let Some(fields) = types.objects.get(ty) else { return Some(String::new()) };
    if depth >= DEPTH || seen.iter().any(|s| s == ty) {
        return None;
    }
    seen.push(ty.to_owned());
    let mut out = String::new();
    for f in fields {
        if *budget == 0 {
            break;
        }
        *budget -= 1;
        // fields with required arguments cannot be selected without inventing variables
        if f.arguments.iter().any(|a| matches!(a.value_type, Type::NonNullType(_)) && a.default_value.is_none()) || deprecated(f) {
            continue;
        }
        let target = named(&f.field_type);
        if types.objects.contains_key(target) || types.unions.contains_key(target) {
            if let Some(body) = selection(types, target, depth + 1, indent + 1, seen, budget) {
                out.push_str(&format!("{pad}{} {{\n{body}{pad}}}\n", f.name));
            }
        } else {
            out.push_str(&format!("{pad}{}\n", f.name));
        }
    }
    seen.pop();
    if out.is_empty() {
        out = format!("{pad}__typename\n");
    }
    Some(out)
}

pub fn import(name: &str, text: &str) -> Result<Imported> {
    if text.len() > 4 << 20 {
        bail!("GraphQL schema is too large");
    }
    if nesting_depth(text) > 48 {
        bail!("GraphQL schema is nested too deeply");
    }
    let doc: Document<String> = parse_schema(text).map_err(|e| anyhow!("invalid GraphQL SDL: {e}"))?;
    let mut types = Types::default();
    let mut roots = ["Query".to_owned(), "Mutation".to_owned(), "Subscription".to_owned()];
    for d in &doc.definitions {
        match d {
            Definition::SchemaDefinition(s) => {
                for (slot, v) in roots.iter_mut().zip([&s.query, &s.mutation, &s.subscription]) {
                    if let Some(v) = v {
                        slot.clone_from(v);
                    }
                }
            }
            Definition::TypeDefinition(t) => match t {
                TypeDefinition::Object(o) => types.objects.entry(&o.name).or_default().extend(&o.fields),
                TypeDefinition::Interface(o) => types.objects.entry(&o.name).or_default().extend(&o.fields),
                TypeDefinition::Union(u) => { types.unions.insert(&u.name, u.types.iter().map(String::as_str).collect()); }
                TypeDefinition::Enum(e) => { if let Some(v) = e.values.first() { types.enums.insert(&e.name, &v.name); } }
                TypeDefinition::InputObject(i) => { types.inputs.insert(&i.name, i.fields.iter().map(|f| (f.name.as_str(), &f.value_type)).collect()); }
                TypeDefinition::Scalar(_) => {}
            },
            Definition::TypeExtension(TypeExtension::Object(o)) => types.objects.entry(&o.name).or_default().extend(&o.fields),
            _ => {}
        }
    }
    let mut w = vec![];
    let mut c = Collection { name: name.into(), variables: vec![var("baseUrl", "http://localhost:4000/graphql")], ..Default::default() };
    let (mut total, mut output) = (0usize, 0usize);
    for (kind, root) in ["query", "mutation", "subscription"].iter().zip(&roots) {
        let Some(fields) = types.objects.get(root.as_str()) else { continue };
        let folder = root.clone();
        for f in fields {
            total += 1;
            if output > 32 << 20 {
                w.push("the schema expands too far; only part of it was imported".into());
                break;
            }
            if total > 1000 {
                w.push("only the first 1000 operations were imported".into());
                break;
            }
            let mut budget = FIELD_BUDGET;
            let mut vars = Map::new();
            let (mut decl, mut args) = (vec![], vec![]);
            for a in f.arguments.iter().take(100) {
                decl.push(format!("${}: {}", a.name, render(&a.value_type)));
                args.push(format!("{}: ${}", a.name, a.name));
                vars.insert(a.name.clone(), sample(&types, &a.value_type, 0, &mut budget));
            }
            let target = named(&f.field_type);
            let sel = selection(&types, target, 0, 2, &mut vec![], &mut budget).unwrap_or_else(|| "    __typename\n".into());
            let paren = |v: &[String]| if v.is_empty() { String::new() } else { format!("({})", v.join(", ")) };
            let mut op = f.name.clone();
            if let Some(first) = op.get_mut(0..1) {
                first.make_ascii_uppercase();
            }
            let braces = if sel.is_empty() { String::new() } else { format!(" {{\n{sel}  }}") };
            let query = format!("{kind} {op}{} {{\n  {}{}{braces}\n}}", paren(&decl), f.name, paren(&args));
            let r = Request {
                name: f.name.clone(),
                method: "POST".into(),
                url: "{{baseUrl}}".into(),
                docs: f.description.clone().unwrap_or_default(),
                body: Body::GraphQl { query, variables: if vars.is_empty() { String::new() } else { pretty(&Value::Object(vars)) }, operation: op },
                ..Default::default()
            };
            output += match &r.body { Body::GraphQl { query, variables, .. } => query.len() + variables.len(), _ => 0 } + r.docs.len();
            if deprecated(f) {
                w.push(format!("{} is deprecated", f.name));
            }
            insert_at(&mut c.items, std::slice::from_ref(&folder), Item::Request(Box::new(r)));
        }
    }
    if c.items.is_empty() {
        bail!("the schema has no Query, Mutation or Subscription fields");
    }
    if !roots[2].is_empty() && types.objects.contains_key(roots[2].as_str()) {
        w.push("subscriptions need a WebSocket transport; they were imported as POST requests".into());
    }
    Ok(Imported::one("graphql", c, w))
}
