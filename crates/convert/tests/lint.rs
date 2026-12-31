mod common;
use packet_convert::lint::{self, Severity};
use packet_core::*;

const SPEC: &str = r##"openapi: 3.0.3
info:
  title: T
  version: "1"
servers:
  - url: http://api.example.com/v1/
paths:
  /users/{id}:
    get:
      operationId: getUser
      parameters:
        - { name: token, in: query, schema: { type: string } }
      responses:
        "200":
          description: ok
          headers:
            X-Rate: { required: true, schema: { type: integer } }
          content:
            application/json:
              schema: { $ref: "#/components/schemas/User" }
  /users/me:
    delete:
      responses:
        "204": { description: gone }
components:
  schemas:
    User:
      type: object
      required: [id]
      properties:
        id: { type: integer }
        nick_name: { type: string, nullable: true }
        boss: { $ref: "#/components/schemas/User" }
    Loop:
      allOf: [ { $ref: "#/components/schemas/Loop" } ]
"##;

#[test]
fn builtin_rules_report_paths_and_lines() {
    let f = lint::openapi(SPEC, None).unwrap();
    let has = |rule: &str| f.iter().find(|x| x.rule == rule).unwrap_or_else(|| panic!("missing {rule}: {f:#?}"));
    for r in ["info-description", "owasp-https-only", "oas-server-trailing-slash", "path-params", "owasp-no-credentials-in-url", "operation-operationId", "owasp-operation-security"] {
        has(r);
    }
    assert_eq!(f[0].severity, Severity::Error);
    assert_eq!(has("owasp-no-credentials-in-url").path, "/paths/~1users~1{id}/get");
    assert_eq!(has("owasp-no-credentials-in-url").line, Some(9));
    assert!(lint::openapi("a: 1", None).is_err());
}

#[test]
fn custom_ruleset() {
    let rules = r#"
rules:
  info-description: off
  operation-operationId: error
  camel-properties:
    severity: warn
    message: "{{property}} is not camelCase"
    given: $.components.schemas[*].properties
    then: { field: "@key", function: casing, functionOptions: { type: camel } }
  need-contact:
    given: $.info
    then: [ { field: contact, function: truthy }, { field: title, function: length, functionOptions: { min: 3 } } ]
  get-ids:
    given: "$.paths.*.get.operationId"
    then: { function: pattern, functionOptions: { match: "/^list/i" } }
  verbs:
    given: "$.paths.*~"
    then: { function: enumeration, functionOptions: { values: [/users/me] } }
  info-shape:
    given: $..info
    then: { function: schema, functionOptions: { schema: { type: object, required: [license] } } }
  bad:
    given: "$..x[?(@.y)]"
    then: { function: nope }
"#;
    let f = lint::openapi(SPEC, Some(rules)).unwrap();
    let by = |r: &str| f.iter().filter(|x| x.rule == r).collect::<Vec<_>>();
    assert!(by("info-description").is_empty());
    assert!(by("operation-operationId").iter().all(|x| x.severity == Severity::Error));
    assert_eq!(by("camel-properties")[0].message, "nick_name is not camelCase");
    assert_eq!(by("need-contact").len(), 2);
    assert_eq!(by("get-ids").len(), 1);
    assert_eq!(by("verbs").len(), 1);
    assert_eq!(by("info-shape").len(), 1);
    assert_eq!(by("bad").len(), 2);
    assert!(lint::openapi(SPEC, Some("nothing: 1")).is_err());
}

fn response(status: u16, ct: &str, body: &str) -> Response {
    Response { status, headers: vec![KeyValue::new("Content-Type", ct), KeyValue::new("X-Rate", "1")], body: body.as_bytes().to_vec(), ..Default::default() }
}

#[test]
fn response_validation() {
    let url = "http://api.example.com/v1/users/7?x=1";
    let run = |r: Response| lint::validate_response(SPEC, "GET", url, &r).unwrap().into_iter().map(|f| f.rule).collect::<Vec<_>>();
    assert_eq!(run(response(200, "application/json; charset=utf-8", r#"{"id":1,"nick_name":null,"boss":{"id":2}}"#)), Vec::<String>::new());
    assert_eq!(run(response(200, "application/json", r#"{"id":"1","boss":{}}"#)), ["response-schema", "response-schema"]);
    assert_eq!(run(response(500, "application/json", "")), ["undocumented-status"]);
    assert_eq!(run(response(200, "text/html", "<p>")), ["content-type"]);
    assert_eq!(run(Response { status: 200, ..Default::default() }).first().map(String::as_str), Some("missing-header"));
    assert_eq!(lint::validate_response(SPEC, "PATCH", url, &response(200, "", "")).unwrap()[0].rule, "undocumented-method");
    assert_eq!(lint::validate_response(SPEC, "GET", "/nope", &response(200, "", "")).unwrap()[0].rule, "undocumented-path");
    let looping = SPEC.replace("schemas/User\" }\n  /users/me", "schemas/Loop\" }\n  /users/me");
    assert_eq!(lint::validate_response(&looping, "GET", url, &response(200, "application/json", "{}")).unwrap()[0].rule, "schema");
}

#[test]
fn spec_drift() {
    let c = Collection { items: vec![Item::Request(Box::new(Request { url: "{{baseUrl}}/users/:id".into(), ..Default::default() })), Item::Request(Box::new(Request { url: "{{baseUrl}}/other".into(), ..Default::default() }))], ..Default::default() };
    let f = lint::drift(SPEC, &c).unwrap();
    assert_eq!(f.iter().map(|x| x.rule.as_str()).collect::<Vec<_>>(), ["not-in-spec", "not-in-collection"]);
}

#[test]
fn secrets_and_collection_lint() {
    let samples = [format!("AKIA{}", "ABCDEFGH12345678"), format!("ghp_{}", "a1".repeat(18)), format!("sk-ant-{}", "x9".repeat(20)), format!("xoxb-{}", "1234567890-abc"), "-----BEGIN RSA PRIVATE KEY-----\nabc\n-----END RSA PRIVATE KEY-----".into(), "password: 'Zk93hfPq7LmX2vNc8RtY'".into()];
    for s in &samples {
        assert_eq!(lint::scan_secrets(s).len(), 1, "{s}");
    }
    assert!(lint::scan_secrets("password={{password}} token: aaaaaaaaaaaaaaaaaaaa the task-force-of-many-long-words-in-a-row").is_empty());
    let mut c = common::collection();
    c.variables.push(Variable { key: "gh".into(), value: samples[1].clone(), ..Default::default() });
    c.items.push(Item::Request(Box::new(Request { url: "http://plain.example.com".into(), headers: vec![KeyValue::new("X", samples[0].clone())], ..Default::default() })));
    let f = lint::collection(&c);
    for r in ["secret", "plain-http", "tls-verification-disabled", "missing-tests", "auth-literal-credential"] {
        assert!(f.iter().any(|x| x.rule == r), "missing {r}");
    }
    assert!(f.iter().all(|x| !x.message.contains(&samples[0]) && !x.message.contains(&samples[1])));
}
