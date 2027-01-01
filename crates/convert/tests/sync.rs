use packet_convert::{import, sync::{self, Kind, SyncPlan}};
use packet_core::*;
use serde_json::{Value, json};
use std::collections::HashMap;

fn spec() -> Value {
    let query = |name: &str, kind: &str, default: Value| json!({"in": "query", "name": name, "schema": {"type": kind, "default": default}});
    let text = |default: &str| json!({"type": "string", "default": default});
    let list = json!({
        "operationId": "listPets", "summary": "List pets",
        "parameters": [query("limit", "integer", json!(10)), query("sort", "string", json!("name"))],
        "responses": {"200": {"description": "ok", "content": {"application/json": {"example": [1]}}}}
    });
    let properties = json!({"name": text("Rex"), "age": {"type": "integer", "default": 1}, "old": text("x")});
    let add = json!({
        "operationId": "addPet", "summary": "Add pet",
        "requestBody": {"content": {"application/json": {"schema": {"type": "object", "properties": properties}}}}
    });
    let get = json!({
        "operationId": "getPet", "summary": "Get pet",
        "parameters": [{"in": "path", "name": "petId", "required": true, "schema": {"type": "string"}}]
    });
    json!({
        "openapi": "3.0.0", "info": {"title": "Pets"}, "servers": [{"url": "https://api.test/v1"}], "security": [{"key": []}],
        "components": {"securitySchemes": {"key": {"type": "apiKey", "in": "header", "name": "X-Key"}}},
        "paths": {"/pets": {"get": list, "post": add}, "/pets/{petId}": {"get": get}}
    })
}

/// The next version: a parameter replaced, body schema changed, an operation moved, one added, one removed.
fn next() -> Value {
    let mut s = spec();
    s["servers"][0]["url"] = json!("https://api.test/v2");
    let get = &mut s["paths"]["/pets"]["get"];
    get["parameters"] = json!([{"in": "query", "name": "limit", "schema": {"type": "integer", "default": 50}}, {"in": "query", "name": "page", "schema": {"type": "integer", "default": 1}}]);
    s["paths"]["/pets"]["post"]["requestBody"]["content"]["application/json"]["schema"]["properties"] = json!({
        "name": {"type": "string", "default": "Rex"}, "age": {"type": "integer", "default": 2}, "tag": {"type": "string", "default": "dog"}});
    let moved = s["paths"].as_object_mut().unwrap().remove("/pets/{petId}").unwrap();
    s["paths"]["/animals/{petId}"] = moved;
    s["paths"]["/pets"].as_object_mut().unwrap().remove("post");
    s["paths"]["/stores"] = json!({"get": {"operationId": "stores", "summary": "Stores"}});
    s["paths"]["/pets"]["put"] = json!({"operationId": "putPet", "summary": "Replace"});
    s
}

fn imported(spec: &str) -> Collection { import::import("s.json", spec).unwrap().collections.remove(0) }

fn all(c: &Collection) -> Vec<Request> {
    let mut v = vec![];
    c.walk(&mut |_, i| if let Item::Request(r) = i { v.push((**r).clone()) });
    v
}
fn named(c: &Collection, name: &str) -> Request { all(c).into_iter().find(|r| r.name == name).unwrap() }
fn edit(c: &mut Collection, name: &str, f: impl FnOnce(&mut Request)) {
    let id = named(c, name).id;
    match c.find_mut(&id) { Some(Item::Request(r)) => f(r), _ => panic!() }
}
fn find<'a>(p: &'a SyncPlan, title: &str, field: &str) -> &'a sync::Change {
    p.changes.iter().find(|c| c.title == title && c.field == field).unwrap_or_else(|| panic!("{title}/{field} in {:#?}", p.changes))
}
fn body_json(r: &Request) -> Value {
    match &r.body { Body::Raw { text, .. } => serde_json::from_str(text).unwrap(), other => panic!("{other:?}") }
}

#[test]
fn import_marks_requests_and_sync_after_import_is_empty() {
    let mut big = spec();
    for i in 0..300 {
        big["paths"][format!("/things{i}/{{id}}")] = json!({"patch": {"operationId": format!("op{i}"), "parameters": [{"in": "header", "name": "X-Trace", "schema": {"type": "string"}}],
            "requestBody": {"content": {"application/x-www-form-urlencoded": {"schema": {"type": "object", "properties": {"a": {"type": "string"}}}}}},
            "responses": {"200": {"description": "ok", "content": {"application/json": {"schema": {"type": "object", "properties": {"b": {"type": "boolean"}}}}}}}}});
    }
    let petstore = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/petstore.yaml")).unwrap();
    for text in [spec().to_string(), big.to_string(), petstore] {
        let mut c = imported(&text);
        assert!(all(&c).iter().all(|r| r.options.contains_key("openapi.operation")));
        for old in [Some(text.as_str()), None] {
            let plan = sync::diff(old, &text, &c).unwrap();
            assert!(plan.changes.is_empty(), "{:#?}", &plan.changes[..plan.changes.len().min(5)]);
        }
        let before = c.clone();
        let plan = sync::diff(None, &text, &c).unwrap();
        assert_eq!(sync::apply(&mut c, &plan, &HashMap::new(), true), sync::Summary::default());
        assert_eq!(c, before);
    }
}

fn edited() -> (Collection, String) {
    let old = spec().to_string();
    let mut c = imported(&old);
    c.spec = Some(SpecLink { source: "s.json".into(), ..Default::default() });
    edit(&mut c, "List pets", |r| {
        r.params[0].value = "99".into();
        r.headers.push(KeyValue::new("X-Mine", "1"));
        r.scripts.post_response = "pm.test('x')".into();
        r.asserts.push(Assertion::default());
        r.captures.push(Capture { name: "n".into(), ..Default::default() });
        r.examples.push(Example { name: "mine".into(), status: 418, ..Default::default() });
        r.docs = "my notes".into();
    });
    edit(&mut c, "Add pet", |r| r.body = Body::Raw { lang: RawLang::Json, text: r#"{"name": "Fido", "age": 1, "old": "x", "extra": true}"#.into() });
    edit(&mut c, "Get pet", |r| { r.path_vars[0].value = "42".into(); r.url = "{{host}}/pets/:petId".into(); r.name = "Fetch one".into(); });
    c.items.push(Item::Request(Box::new(Request { name: "Handmade".into(), url: "{{baseUrl}}/handmade".into(), ..Default::default() })));
    (c, old)
}

#[test]
fn changes_are_reported_and_applied_preserving_the_users_values() {
    let (mut c, old) = edited();
    let new = next().to_string();
    let plan = sync::diff(Some(&old), &new, &c).unwrap();
    let kind = |t: &str, f: &str| { let x = find(&plan, t, f); (x.kind, x.accept, x.conflict) };
    assert_eq!(kind("List pets", "params"), (Kind::Changed, true, true));
    assert_eq!(kind("Fetch one", "url"), (Kind::Changed, true, true));
    assert_eq!(kind("Stores", "request"), (Kind::Added, true, false));
    assert_eq!(kind("Replace", "request"), (Kind::Added, true, false));
    assert_eq!(kind("Add pet", "request"), (Kind::Removed, false, false));
    assert!(plan.changes.iter().all(|x| x.title != "Handmade" && !["scripts", "docs"].contains(&x.field.as_str())));
    let params = find(&plan, "List pets", "params");
    assert!(params.before.iter().any(|l| l.starts_with("limit = 99")) && params.after.iter().any(|l| l.starts_with("page = 1")), "{params:?}");
    let preview = plan.result_lines(&c, &params.id, true).unwrap();
    assert!(preview.iter().any(|l| l.starts_with("limit = 99")) && !preview.iter().any(|l| l.starts_with("sort")), "{preview:?}");

    let was = named(&c, "List pets");
    let summary = sync::apply(&mut c, &plan, &HashMap::new(), true);
    assert_eq!((summary.added, summary.removed, summary.skipped), (2, 0, 1), "{summary:?}");
    let list = named(&c, "List pets");
    assert_eq!(list.params.iter().map(|p| (p.key.as_str(), p.value.as_str())).collect::<Vec<_>>(), [("limit", "99"), ("page", "1")]);
    assert!(list.headers.iter().any(|h| h.key == "X-Mine"));
    assert_eq!((&list.scripts, &list.asserts, &list.captures, &list.docs, &list.id), (&was.scripts, &was.asserts, &was.captures, &was.docs, &was.id));
    assert!(list.examples.iter().any(|e| e.name == "mine"));
    let moved = named(&c, "Fetch one");
    assert_eq!((moved.url.as_str(), moved.path_vars[0].value.as_str(), moved.options["openapi.operation"].as_str()), ("{{host}}/animals/:petId", "42", "GET /animals/{petId}"));
    assert_eq!(c.variables.iter().find(|v| v.key == "baseUrl").unwrap().value, "https://api.test/v2");
    assert!(all(&c).iter().any(|r| r.name == "Add pet") && all(&c).iter().any(|r| r.name == "Handmade"));
    // The new operation on an existing path joins its siblings.
    let folder = c.items.iter().find_map(|i| match i { Item::Folder(f) if f.name == "pets" => Some(f), _ => None }).unwrap();
    assert!(folder.items.iter().any(|i| i.name() == "Replace"));
    assert_eq!(c.spec.as_ref().unwrap().applied_hash, sync::hash(&new));

    // Applying again, with this plan or a fresh one, changes nothing.
    let once = c.clone();
    sync::apply(&mut c, &plan, &HashMap::new(), true);
    assert_eq!(c, once);
    for old in [Some(new.as_str()), None] {
        let again = sync::diff(old, &new, &c).unwrap();
        assert!(again.changes.iter().all(|x| !x.accept), "{:#?}", again.changes.iter().filter(|x| x.accept).collect::<Vec<_>>());
        sync::apply(&mut c, &again, &HashMap::new(), true);
        assert_eq!(c, once);
    }
}

#[test]
fn body_merge_removal_and_choices() {
    let (mut c, old) = edited();
    let mut s = next();
    s["paths"]["/pets"]["post"] = spec()["paths"]["/pets"]["post"].clone();
    s["paths"]["/pets"]["post"]["requestBody"]["content"]["application/json"]["schema"]["properties"] = next_body();
    let new = s.to_string();
    let plan = sync::diff(Some(&old), &new, &c).unwrap();
    sync::apply(&mut c, &plan, &HashMap::new(), true);
    // Edited stays, untouched follows, removed goes, new appears, the user's own member stays.
    assert_eq!(body_json(&named(&c, "Add pet")), json!({"name": "Fido", "age": 2, "extra": true, "tag": "dog"}));

    let (mut c, old) = edited();
    let plan = sync::diff(Some(&old), &next().to_string(), &c).unwrap();
    let mut choices: HashMap<String, bool> = plan.changes.iter().map(|x| (x.id.clone(), false)).collect();
    let before = c.clone();
    sync::apply(&mut c, &plan, &choices, true);
    assert_eq!(all(&c).len(), all(&before).len());
    assert_eq!(named(&c, "List pets").params, named(&before, "List pets").params);
    choices.insert(find(&plan, "Add pet", "request").id.clone(), true);
    assert_eq!(sync::apply(&mut c, &plan, &choices, true).removed, 1);
    assert!(all(&c).iter().all(|r| r.name != "Add pet") && all(&c).iter().any(|r| r.name == "Handmade"));

    // Without preserving, the document's values win once chosen; by default the user's stay.
    // Scripts and examples stay either way.
    let (mut c, old) = edited();
    let plan = sync::diff(Some(&old), &next().to_string(), &c).unwrap();
    let mut kept = c.clone();
    sync::apply(&mut kept, &plan, &HashMap::new(), false);
    assert_eq!(named(&kept, "List pets").params[0].value, "99");
    assert!(find(&plan, "List pets", "params").discards_unpreserved);
    let all_of_it: HashMap<String, bool> = plan.changes.iter().filter(|x| x.accept).map(|x| (x.id.clone(), true)).collect();
    sync::apply(&mut c, &plan, &all_of_it, false);
    let list = named(&c, "List pets");
    assert_eq!(list.params[0].value, "50");
    assert!(!list.scripts.post_response.is_empty() && list.examples.iter().any(|e| e.name == "mine"));
    assert_eq!(named(&c, "Fetch one").url, "{{baseUrl}}/animals/:petId");
}

fn next_body() -> Value {
    json!({"name": {"type": "string", "default": "Rex"}, "age": {"type": "integer", "default": 2}, "tag": {"type": "string", "default": "dog"}})
}

#[test]
fn drift_renames_deletions_and_bad_input() {
    let (mut c, old) = edited();
    // Unchanged document: edits show as drift, off by default; accepting resets them.
    let plan = sync::diff(Some(&old), &old, &c).unwrap();
    assert!(!plan.changes.is_empty() && plan.changes.iter().all(|x| x.kind == Kind::Drift && !x.accept), "{:#?}", plan.changes);
    let reset = find(&plan, "Fetch one", "url").id.clone();
    sync::apply(&mut c, &plan, &HashMap::from([(reset, true)]), true);
    assert_eq!(named(&c, "Fetch one").url, "{{baseUrl}}/pets/:petId");

    // A renamed and moved request is still recognised, and one the user deleted is not forced back.
    let mut moved = named(&c, "List pets");
    c.remove(&moved.id);
    moved.name = "Everything".into();
    c.items.push(Item::Folder(Folder { name: "Elsewhere".into(), items: vec![Item::Request(Box::new(moved))], ..Default::default() }));
    let gone = named(&c, "Add pet").id;
    c.remove(&gone);
    let plan = sync::diff(Some(&old), &old, &c).unwrap();
    assert!(plan.changes.iter().all(|x| x.kind != Kind::Removed));
    let back: Vec<_> = plan.changes.iter().filter(|x| x.kind == Kind::Added).collect();
    assert!(back.len() == 1 && back[0].title == "Add pet" && !back[0].accept);

    // Imports from before markers are matched by method and path and get marked.
    let mut plain = imported(&old);
    for name in ["List pets", "Add pet", "Get pet"] { edit(&mut plain, name, |r| r.options.clear()); }
    let plan = sync::diff(None, &old, &plain).unwrap();
    assert!(plan.changes.is_empty(), "{:#?}", plan.changes);
    sync::apply(&mut plain, &plan, &HashMap::new(), true);
    assert_eq!(named(&plain, "Get pet").options["openapi.operation"], "GET /pets/{petId}");

    assert!(sync::diff(None, "not a spec", &c).is_err());
    assert!(!sync::diff(Some("garbage"), &old, &c).unwrap().warnings.is_empty());
}

// ---- nothing the user has is lost by default ----

fn one_operation(properties: &str, media: &str, extra: &str) -> String {
    format!(r#"{{"openapi":"3.0.0","info":{{"title":"t","version":"1"}},"servers":[{{"url":"https://a.test"}}],"paths":{{"/p":{{"post":{{"operationId":"mk","requestBody":{{"content":{{"{media}":{{"schema":{{"type":"object","properties":{{{properties}}}}}}}}}}},{extra}"responses":{{"200":{{"description":"ok"}}}}}}}}}}}}"#)
}
const NAME: &str = r#""name":{"type":"string"}"#;
const NAME_AGE: &str = r#""name":{"type":"string"},"age":{"type":"integer"}"#;

/// With and without the old document, preserving or not: default choices keep what `has` looks for.
#[track_caller]
fn keeps(edit_it: impl Fn(&mut Request), new: &str, has: impl Fn(&Request) -> bool) {
    let old = one_operation(NAME, "application/json", "");
    for previous in [Some(old.as_str()), None] {
        for preserve in [true, false] {
            let mut c = imported(&old);
            let name = all(&c)[0].name.clone();
            edit(&mut c, &name, &edit_it);
            let plan = sync::diff(previous, new, &c).unwrap();
            sync::apply(&mut c, &plan, &HashMap::new(), preserve);
            assert!(has(&all(&c)[0]), "lost with old={} preserve={preserve}: {:#?}\n{:#?}", previous.is_some(), all(&c)[0], plan.changes);
        }
    }
}

fn json_body(text: &str) -> impl Fn(&mut Request) {
    let text = text.to_owned();
    move |r| r.body = Body::Raw { lang: RawLang::Json, text: text.clone() }
}
fn body_text(r: &Request) -> String {
    match &r.body { Body::Raw { text, .. } => text.clone(), b => format!("{b:?}") }
}

#[test]
fn default_apply_never_discards_user_data() {
    let same = one_operation(NAME, "application/json", "");
    let grown = one_operation(NAME_AGE, "application/json", "");
    for new in [&same, &grown] {
        keeps(json_body(r#"{"name":"bob","my_extra":"keep me"}"#), new, |r| body_text(r).contains("keep me") && body_text(r).contains("bob"));
        keeps(json_body(r#"{"name":12345}"#), new, |r| body_text(r).contains("12345"));
        keeps(json_body(r#"{"name":{"first":"a"}}"#), new, |r| body_text(r).contains("first"));
        keeps(|r| r.body = Body::Raw { lang: RawLang::Text, text: "MY HAND WRITTEN BODY".into() }, new, |r| body_text(r).contains("HAND WRITTEN"));
        keeps(|r| r.body = Body::UrlEncoded { fields: vec![KeyValue::new("mine", "1")] }, new, |r| body_text(r).contains("mine"));
        keeps(|r| r.headers.push(KeyValue::new("X-Mine", "v")), new, |r| r.headers.iter().any(|h| h.key == "X-Mine"));
    }
    let open = one_operation(NAME, "application/json", r#""security":[],"#);
    keeps(|r| r.auth = Auth::Bearer { token: "MYTOKEN".into() }, &open, |r| matches!(&r.auth, Auth::Bearer { token } if token == "MYTOKEN"));
    let form = one_operation(NAME, "application/x-www-form-urlencoded", "");
    keeps(json_body(r#"{"name":"bob"}"#), &form, |r| body_text(r).contains("bob"));

    // choosing the change explicitly still takes the document's version
    let old = same.clone();
    let mut c = imported(&old);
    let name = all(&c)[0].name.clone();
    edit(&mut c, &name, json_body(r#"{"name":"bob"}"#));
    let plan = sync::diff(Some(&old), &form, &c).unwrap();
    let body = plan.changes.iter().find(|x| x.field == "body").unwrap();
    assert!(!body.accept && body.conflict);
    sync::apply(&mut c, &plan, &HashMap::from([(body.id.clone(), true)]), true);
    assert!(matches!(all(&c)[0].body, Body::UrlEncoded { .. }));
}

#[test]
fn default_apply_keeps_collection_auth_and_later_edits() {
    let old = one_operation(NAME, "application/json", "");
    let secured = old.replacen(r#""paths""#, r#""security":[{"k":[]}],"components":{"securitySchemes":{"k":{"type":"http","scheme":"basic"}}},"paths""#, 1);
    for previous in [Some(old.as_str()), None] {
        for preserve in [true, false] {
            let mut c = imported(&old);
            c.auth = Auth::Bearer { token: "MINE".into() };
            let plan = sync::diff(previous, &secured, &c).unwrap();
            sync::apply(&mut c, &plan, &HashMap::new(), preserve);
            assert_eq!(c.auth, Auth::Bearer { token: "MINE".into() });
        }
    }
    // edited after the plan was made
    let mut c = imported(&old);
    let plan = sync::diff(Some(&old), &one_operation(NAME_AGE, "application/json", ""), &c).unwrap();
    let name = all(&c)[0].name.clone();
    edit(&mut c, &name, |r| r.body = Body::Raw { lang: RawLang::Text, text: "typed meanwhile".into() });
    sync::apply(&mut c, &plan, &HashMap::new(), true);
    assert_eq!(body_text(&all(&c)[0]), "typed meanwhile");
}
