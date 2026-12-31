//! GraphQL schema loading (introspection / SDL), a small query builder, and subscriptions.
mod subscription;
pub use subscription::run;
use anyhow::{Context, anyhow, bail};
use graphql_parser::schema as sdl;
use serde_json::Value;
use std::collections::HashSet;

#[derive(Clone, Debug, Default)]
pub struct Field { pub name: String, pub type_name: String, pub description: String, pub args: Vec<(String, String)> }
#[derive(Clone, Debug, Default)]
pub struct Type { pub name: String, pub kind: String, pub description: String, pub fields: Vec<Field>, pub enum_values: Vec<String> }
#[derive(Clone, Debug, Default)]
pub struct Schema { pub query: String, pub mutation: String, pub subscription: String, pub types: Vec<Type> }

impl Schema {
    pub fn find(&self, name: &str) -> Option<&Type> { self.types.iter().find(|t| t.name == name) }
    /// Root type name for "query" / "mutation" / "subscription".
    pub fn root(&self, operation: &str) -> &str {
        match operation { "mutation" => &self.mutation, "subscription" => &self.subscription, _ => &self.query }
    }
}

/// Standard introspection document; `parse_introspection` reads its result.
pub const INTROSPECTION: &str = r#"query IntrospectionQuery {
  __schema {
    queryType { name }
    mutationType { name }
    subscriptionType { name }
    types { ...FullType }
  }
}
fragment FullType on __Type {
  kind name description
  fields(includeDeprecated: true) { name description args { ...InputValue } type { ...TypeRef } }
  inputFields { ...InputValue }
  enumValues(includeDeprecated: true) { name }
  possibleTypes { ...TypeRef }
}
fragment InputValue on __InputValue { name description type { ...TypeRef } defaultValue }
fragment TypeRef on __Type {
  kind name
  ofType { kind name ofType { kind name ofType { kind name ofType { kind name
    ofType { kind name ofType { kind name ofType { kind name } } } } } } }
}"#;

fn str_of(v: &Value, k: &str) -> String { v.get(k).and_then(Value::as_str).unwrap_or_default().to_string() }
fn arr<'a>(v: &'a Value, k: &str) -> &'a [Value] { v.get(k).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() }

/// `[Foo!]!` notation from an introspection type reference.
fn type_ref(v: &Value) -> String {
    match v.get("kind").and_then(Value::as_str) {
        Some("NON_NULL") => format!("{}!", type_ref(v.get("ofType").unwrap_or(&Value::Null))),
        Some("LIST") => format!("[{}]", type_ref(v.get("ofType").unwrap_or(&Value::Null))),
        _ => str_of(v, "name"),
    }
}

fn input_args(v: &[Value]) -> Vec<(String, String)> {
    v.iter().map(|a| (str_of(a, "name"), type_ref(a.get("type").unwrap_or(&Value::Null)))).collect()
}

/// Accepts the whole HTTP response body (`{"data":{"__schema":..}}`), `data`, or `__schema` itself.
pub fn parse_introspection(json: &str) -> anyhow::Result<Schema> {
    let v: Value = serde_json::from_str(json).context("introspection result is not JSON")?;
    let root = v.pointer("/data/__schema").or_else(|| v.get("__schema")).unwrap_or(&v);
    if root.get("types").is_none() {
        let errors: Vec<String> = arr(&v, "errors").iter().map(|e| str_of(e, "message")).collect();
        if !errors.is_empty() { bail!("introspection failed: {}", errors.join("; ")); }
        bail!("no __schema in introspection result");
    }
    let name_at = |k: &str| root.get(k).map(|t| str_of(t, "name")).unwrap_or_default();
    let types = arr(root, "types").iter().filter(|t| !str_of(t, "name").starts_with("__")).map(|t| {
        let kind = str_of(t, "kind");
        let mut fields: Vec<Field> = arr(t, "fields").iter().chain(arr(t, "inputFields")).map(|f| Field {
            name: str_of(f, "name"), type_name: type_ref(f.get("type").unwrap_or(&Value::Null)),
            description: str_of(f, "description"), args: input_args(arr(f, "args")),
        }).collect();
        // union members are listed as fields named after the member type
        if kind == "UNION" {
            fields = arr(t, "possibleTypes").iter().map(|p| Field { name: str_of(p, "name"), type_name: str_of(p, "name"), ..Default::default() }).collect();
        }
        Type { name: str_of(t, "name"), kind, description: str_of(t, "description"), fields, enum_values: arr(t, "enumValues").iter().map(|e| str_of(e, "name")).collect() }
    }).collect();
    Ok(Schema { query: name_at("queryType"), mutation: name_at("mutationType"), subscription: name_at("subscriptionType"), types })
}

fn sdl_type(t: &sdl::Type<'_, String>) -> String {
    match t {
        sdl::Type::NamedType(n) => n.clone(),
        sdl::Type::ListType(i) => format!("[{}]", sdl_type(i)),
        sdl::Type::NonNullType(i) => format!("{}!", sdl_type(i)),
    }
}

fn sdl_fields(fields: &[sdl::Field<'_, String>]) -> Vec<Field> {
    fields.iter().map(|f| Field {
        name: f.name.clone(), type_name: sdl_type(&f.field_type), description: f.description.clone().unwrap_or_default(),
        args: f.arguments.iter().map(|a| (a.name.clone(), sdl_type(&a.value_type))).collect(),
    }).collect()
}

fn sdl_inputs(fields: &[sdl::InputValue<'_, String>]) -> Vec<Field> {
    fields.iter().map(|f| Field { name: f.name.clone(), type_name: sdl_type(&f.value_type), description: f.description.clone().unwrap_or_default(), args: vec![] }).collect()
}

fn members(names: &[String]) -> Vec<Field> {
    names.iter().map(|n| Field { name: n.clone(), type_name: n.clone(), ..Default::default() }).collect()
}

pub fn parse_sdl(source: &str) -> anyhow::Result<Schema> {
    use sdl::{Definition as D, TypeDefinition as T, TypeExtension as X};
    let doc = sdl::parse_schema::<String>(source).map_err(|e| anyhow!("invalid SDL: {e}"))?;
    let mut schema = Schema::default();
    let mut extensions: Vec<Type> = vec![];
    let mk = |name: &str, kind: &str, desc: &Option<String>, fields, enum_values| Type {
        name: name.into(), kind: kind.into(), description: desc.clone().unwrap_or_default(), fields, enum_values,
    };
    for def in &doc.definitions {
        match def {
            D::SchemaDefinition(s) => {
                schema.query = s.query.clone().unwrap_or_default();
                schema.mutation = s.mutation.clone().unwrap_or_default();
                schema.subscription = s.subscription.clone().unwrap_or_default();
            }
            D::TypeDefinition(t) => schema.types.push(match t {
                T::Scalar(t) => mk(&t.name, "SCALAR", &t.description, vec![], vec![]),
                T::Object(t) => mk(&t.name, "OBJECT", &t.description, sdl_fields(&t.fields), vec![]),
                T::Interface(t) => mk(&t.name, "INTERFACE", &t.description, sdl_fields(&t.fields), vec![]),
                T::Union(t) => mk(&t.name, "UNION", &t.description, members(&t.types), vec![]),
                T::Enum(t) => mk(&t.name, "ENUM", &t.description, vec![], t.values.iter().map(|v| v.name.clone()).collect()),
                T::InputObject(t) => mk(&t.name, "INPUT_OBJECT", &t.description, sdl_inputs(&t.fields), vec![]),
            }),
            D::TypeExtension(x) => extensions.push(match x {
                X::Scalar(t) => mk(&t.name, "SCALAR", &None, vec![], vec![]),
                X::Object(t) => mk(&t.name, "OBJECT", &None, sdl_fields(&t.fields), vec![]),
                X::Interface(t) => mk(&t.name, "INTERFACE", &None, sdl_fields(&t.fields), vec![]),
                X::Union(t) => mk(&t.name, "UNION", &None, members(&t.types), vec![]),
                X::Enum(t) => mk(&t.name, "ENUM", &None, vec![], t.values.iter().map(|v| v.name.clone()).collect()),
                X::InputObject(t) => mk(&t.name, "INPUT_OBJECT", &None, sdl_inputs(&t.fields), vec![]),
            }),
            D::DirectiveDefinition(_) => {}
        }
    }
    for x in extensions {
        match schema.types.iter_mut().find(|t| t.name == x.name) {
            Some(t) => { t.fields.extend(x.fields); t.enum_values.extend(x.enum_values); }
            None => schema.types.push(x),
        }
    }
    if schema.types.is_empty() { bail!("SDL defines no types"); }
    for (slot, default) in [(&mut schema.query, "Query"), (&mut schema.mutation, "Mutation"), (&mut schema.subscription, "Subscription")] {
        if slot.is_empty() && schema.types.iter().any(|t| t.name == default) { *slot = default.into(); }
    }
    Ok(schema)
}

/// Named type inside `[T!]!`.
fn base_name(t: &str) -> &str { t.trim_matches(|c| c == '[' || c == ']' || c == '!') }

#[derive(Default)]
struct Selection { children: Vec<(String, Selection)> }
impl Selection {
    fn insert(&mut self, path: &[&str]) {
        let Some((head, rest)) = path.split_first() else { return };
        let i = self.children.iter().position(|c| c.0 == *head).unwrap_or_else(|| {
            self.children.push((head.to_string(), Selection::default()));
            self.children.len() - 1
        });
        self.children[i].1.insert(rest);
    }
}

struct Builder<'a> { schema: &'a Schema, vars: Vec<(String, String)>, used: HashSet<String> }
impl Builder<'_> {
    fn arguments(&mut self, field: &Field) -> String {
        let mut out = vec![];
        for (name, ty) in field.args.iter().filter(|a| a.1.ends_with('!')) {
            let mut var = name.clone();
            let mut n = 1;
            while !self.used.insert(var.clone()) { n += 1; var = format!("{name}{n}"); }
            out.push(format!("{name}: ${var}"));
            self.vars.push((var, ty.clone()));
        }
        if out.is_empty() { String::new() } else { format!("({})", out.join(", ")) }
    }

    fn is_leaf(&self, type_name: &str) -> bool {
        self.schema.find(base_name(type_name)).is_none_or(|t| t.kind == "SCALAR" || t.kind == "ENUM")
    }

    fn field(&mut self, field: &Field, sel: &Selection, depth: usize) -> String {
        let pad = "  ".repeat(depth);
        let head = format!("{pad}{}{}", field.name, self.arguments(field));
        if sel.children.is_empty() && self.is_leaf(&field.type_name) { return format!("{head}\n"); }
        let ty = self.schema.find(base_name(&field.type_name));
        let mut body = String::new();
        if sel.children.is_empty() {
            // no explicit choice: every scalar that needs no argument
            for f in ty.map(|t| t.fields.as_slice()).unwrap_or_default() {
                if ty.is_some_and(|t| t.kind != "UNION") && self.is_leaf(&f.type_name) && !f.args.iter().any(|a| a.1.ends_with('!')) {
                    body.push_str(&format!("{pad}  {}\n", f.name));
                }
            }
        } else {
            for (name, child) in &sel.children {
                if ty.is_some_and(|t| t.kind == "UNION") && self.schema.find(name).is_some() {
                    let member = Field { name: format!("... on {name}"), type_name: name.clone(), ..Default::default() };
                    body.push_str(&self.field(&member, child, depth + 1));
                    continue;
                }
                match ty.and_then(|t| t.fields.iter().find(|f| &f.name == name)) {
                    Some(f) => body.push_str(&self.field(f, child, depth + 1)),
                    None if name == "__typename" => body.push_str(&format!("{pad}  __typename\n")),
                    None => {}
                }
            }
        }
        if body.is_empty() { body = format!("{pad}  __typename\n"); }
        format!("{head} {{\n{body}{pad}}}\n")
    }
}

/// Builds an operation selecting `fields` paths like "user.name", relative to `root_field` (a leading
/// `root_field.` is also accepted). Required arguments become operation variables. Unknown root field
/// or operation yields an empty string.
pub fn build_query(s: &Schema, operation: &str, root_field: &str, paths: &[String]) -> String {
    let Some(root) = s.find(s.root(operation)).and_then(|t| t.fields.iter().find(|f| f.name == root_field)) else {
        return String::new();
    };
    let nested = s.find(base_name(&root.type_name));
    let mut sel = Selection::default();
    for path in paths {
        let mut parts: Vec<&str> = path.split('.').filter(|p| !p.is_empty()).collect();
        if parts.first() == Some(&root_field) && !nested.is_some_and(|t| t.fields.iter().any(|f| f.name == root_field)) {
            parts.remove(0);
        }
        sel.insert(&parts);
    }
    let mut b = Builder { schema: s, vars: vec![], used: HashSet::new() };
    let body = b.field(root, &sel, 1);
    let op = if matches!(operation, "mutation" | "subscription") { operation } else { "query" };
    let mut chars = root_field.chars();
    let name: String = chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default();
    let vars = if b.vars.is_empty() { String::new() } else {
        format!("({})", b.vars.iter().map(|(n, t)| format!("${n}: {t}")).collect::<Vec<_>>().join(", "))
    };
    format!("{op} {name}{vars} {{\n{body}}}\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    const SDL: &str = r#"
        "A person" type User { id: ID! name: String friends(first: Int!): [User!]! pet: Pet }
        type Cat { lives: Int } type Dog { bark: String }
        union Pet = Cat | Dog
        enum Role { ADMIN USER }
        input UserFilter { role: Role }
        type Query { user(id: ID!, verbose: Boolean): User users(filter: UserFilter): [User] }
        extend type Query { ping: String }
        type Mutation { rename(id: ID!, name: String!): User! }
    "#;

    #[test]
    fn sdl_and_builder() {
        let s = parse_sdl(SDL).unwrap();
        assert_eq!((s.query.as_str(), s.mutation.as_str(), s.subscription.as_str()), ("Query", "Mutation", ""));
        assert_eq!(s.find("User").unwrap().description, "A person");
        assert_eq!(s.find("Role").unwrap().enum_values, ["ADMIN", "USER"]);
        assert!(s.find("Query").unwrap().fields.iter().any(|f| f.name == "ping"));
        let q = build_query(&s, "query", "user", &["name".into(), "user.friends.id".into(), "pet.Cat.lives".into()]);
        assert_eq!(q, "query User($id: ID!, $first: Int!) {\n  user(id: $id) {\n    name\n    friends(first: $first) {\n      id\n    }\n    pet {\n      ... on Cat {\n        lives\n      }\n    }\n  }\n}\n");
        graphql_parser::parse_query::<String>(&q).unwrap();
        let m = build_query(&s, "mutation", "rename", &[]);
        assert_eq!(m, "mutation Rename($id: ID!, $name: String!) {\n  rename(id: $id, name: $name) {\n    id\n    name\n  }\n}\n");
        assert_eq!(build_query(&s, "query", "nope", &[]), "");
        assert_eq!(build_query(&s, "query", "ping", &[]), "query Ping {\n  ping\n}\n");
    }

    #[test]
    fn introspection() {
        let json = r#"{"data":{"__schema":{"queryType":{"name":"Query"},"mutationType":null,"subscriptionType":null,"types":[
          {"kind":"OBJECT","name":"Query","fields":[{"name":"tags","args":[{"name":"n","type":{"kind":"NON_NULL","ofType":{"kind":"SCALAR","name":"Int"}}}],
            "type":{"kind":"NON_NULL","ofType":{"kind":"LIST","ofType":{"kind":"SCALAR","name":"String"}}}}]},
          {"kind":"OBJECT","name":"__Type","fields":[]},
          {"kind":"SCALAR","name":"String"}]}}}"#;
        let s = parse_introspection(json).unwrap();
        assert_eq!(s.query, "Query");
        let f = &s.find("Query").unwrap().fields[0];
        assert_eq!((f.type_name.as_str(), f.args[0].1.as_str()), ("[String]!", "Int!"));
        assert!(s.find("__Type").is_none());
        graphql_parser::parse_query::<String>(INTROSPECTION).unwrap();
        assert!(parse_introspection(r#"{"errors":[{"message":"disabled"}]}"#).unwrap_err().to_string().contains("disabled"));
    }
}
