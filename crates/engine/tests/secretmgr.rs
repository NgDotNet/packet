//! Secret managers against local fakes that follow the providers' documented request shapes.
//! Nothing here was run against a real account.
mod common;
use common::*;
use packet_core::{vault::{Secret, Vault}, *};
use packet_engine::{Engine, secretmgr};
use serde_json::{Value, json};
use std::sync::Arc;

fn engine_for(managers: &[(&str, &str, Vec<(&str, String)>, Option<Value>)]) -> Engine {
    let dir = std::env::temp_dir().join(format!("packet-sm-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut vault = Vault::unlock(&dir.join("v.json"), "pw").unwrap();
    let mut s = settings();
    for (name, provider, config, credential) in managers {
        s.secret_managers.push(SecretManager { name: name.to_string(), provider: provider.to_string(), config: config.iter().map(|(k, v)| (k.to_string(), v.clone())).collect() });
        if let Some(c) = credential { vault.secrets.push(Secret { name: format!("sm:{name}"), value: c.to_string(), domains: vec![], enabled: true }); }
    }
    let _ = std::fs::remove_dir_all(dir);
    engine_with(s, Arc::new(parking_lot::Mutex::new(Some(vault))))
}
fn refs(r: &[&str]) -> Vec<String> { r.iter().map(|s| s.to_string()).collect() }

#[tokio::test]
async fn hashicorp_token_approle_ldap_namespace_and_cache() {
    let (base, seen) = server(|s| Some(match s.path.as_str() {
        "/v1/auth/approle/login" | "/v1/auth/ldap/login/ann" => (200, json!({"auth": {"client_token": "issued-token"}})),
        "/v1/secret/data/app/db" => (200, json!({"data": {"data": {"user": "u1", "password": "s3cret-pw"}}})),
        "/v1/kv/legacy" => (200, json!({"data": {"only": "one-value"}})),
        "/v1/auth/token/lookup-self" => (200, json!({"data": {}})),
        _ => (403, json!({"errors": ["permission denied for tok-123456"]})),
    })).await;
    let url = || ("url", base.clone());
    let e = engine_for(&[
        ("tok", "hashicorp", vec![url(), ("namespace", "team-a".into())], Some(json!({"token": "tok-123456"}))),
        ("role", "hashicorp", vec![url(), ("auth", "approle".into())], Some(json!({"role_id": "r-id", "secret_id": "s-id-999"}))),
        ("ldap", "hashicorp", vec![url(), ("auth", "ldap".into()), ("kv_version", "1".into()), ("mount", "kv".into())], Some(json!({"username": "ann", "password": "ldap-pass"}))),
    ]);
    let got = secretmgr::fetch(&e, &refs(&["tok/app/db#password", "role/app/db#user", "ldap/legacy"])).await.unwrap();
    assert_eq!(got.values().collect::<Vec<_>>(), ["s3cret-pw", "u1", "one-value"]);
    assert_eq!(got.keys().next().unwrap(), "tok/app/db#password");
    {
        let seen = seen.lock();
        assert_eq!((seen[0].method.as_str(), seen[0].headers["x-vault-token"].as_str(), seen[0].headers["x-vault-namespace"].as_str()), ("GET", "tok-123456", "team-a"));
        assert_eq!(serde_json::from_str::<Value>(&seen[1].body).unwrap(), json!({"role_id": "r-id", "secret_id": "s-id-999"}));
        assert_eq!(seen[2].headers["x-vault-token"], "issued-token");
        assert_eq!((seen[3].method.as_str(), seen[3].body.as_str()), ("POST", r#"{"password":"ldap-pass"}"#));
    }
    // Cached for the session until cleared.
    let before = seen.lock().len();
    secretmgr::fetch(&e, &refs(&["tok/app/db#user"])).await.unwrap();
    assert_eq!(seen.lock().len(), before);
    secretmgr::test(&e, "tok").await.unwrap();

    let error = format!("{:#}", secretmgr::fetch(&e, &refs(&["tok/nope"])).await.unwrap_err());
    assert!(error.contains("'tok' (hashicorp)") && error.contains("HTTP 403") && !error.contains("tok-123456"), "{error}");
    let error = format!("{:#}", secretmgr::fetch(&e, &refs(&["tok/app/db#missing"])).await.unwrap_err());
    assert!(error.contains("no field 'missing'") && !error.contains("s3cret"), "{error}");
}

#[tokio::test]
async fn aws_signs_with_keys_or_a_profile() {
    let (base, seen) = server(|s| Some(if s.headers["x-amz-target"].ends_with("GetSecretValue") {
        (200, json!({"SecretString": r#"{"password":"aws-pw-1"}"#}))
    } else { (400, json!({"__type": "AccessDeniedException"})) })).await;
    let dir = std::env::temp_dir().join(format!("packet-aws-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("credentials"), "[default]\naws_access_key_id = NO\n[work]\naws_access_key_id = AKIDPROFILE\naws_secret_access_key = profile-secret\n").unwrap();
    std::fs::write(dir.join("config"), "[profile work]\nregion = eu-west-2\n").unwrap();
    let file = |n: &str| dir.join(n).to_string_lossy().into_owned();
    let e = engine_for(&[
        ("keys", "aws", vec![("endpoint", base.clone()), ("region", "us-east-2".into())], Some(json!({"access_key_id": "AKIDKEYS", "secret_access_key": "aws-secret", "session_token": "sess-tok"}))),
        ("prof", "aws", vec![("endpoint", base.clone()), ("profile", "work".into()), ("credentials_file", file("credentials")), ("config_file", file("config"))], None),
    ]);
    let got = secretmgr::fetch(&e, &refs(&["keys/prod/db#password", "prof/prod/db"])).await.unwrap();
    assert_eq!(got.values().collect::<Vec<_>>(), ["aws-pw-1", r#"{"password":"aws-pw-1"}"#]);
    let s = seen.lock().clone();
    assert_eq!(serde_json::from_str::<Value>(&s[0].body).unwrap(), json!({"SecretId": "prod/db"}));
    assert_eq!((s[0].headers["content-type"].as_str(), s[0].headers["x-amz-security-token"].as_str()), ("application/x-amz-json-1.1", "sess-tok"));
    assert!(s[0].headers["authorization"].starts_with("AWS4-HMAC-SHA256 Credential=AKIDKEYS/") && s[0].headers["authorization"].contains("/us-east-2/secretsmanager/aws4_request"));
    assert!(s[1].headers["authorization"].contains("AKIDPROFILE/") && s[1].headers["authorization"].contains("/eu-west-2/"));
    let error = format!("{:#}", secretmgr::test(&e, "keys").await.unwrap_err());
    assert!(error.contains("(aws)") && error.contains("HTTP 400") && !error.contains("aws-secret"), "{error}");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn azure_gcp_and_onepassword() {
    let (base, seen) = server(|s| Some(match s.path.split('?').next().unwrap() {
        "/tenant-1/oauth2/v2.0/token" | "/token" => (200, json!({"access_token": "bearer-xyz"})),
        "/secrets/api-key" => (200, json!({"value": "azure-value"})),
        "/v1/projects/proj/secrets/db/versions/latest:access" => (200, json!({"payload": {"data": "Z2NwLXZhbHVl"}})),
        "/v1/vaults" => (200, json!([{"id": "v1id"}])),
        "/v1/vaults/v1id/items" => (200, json!([{"id": "i1"}])),
        "/v1/vaults/v1id/items/i1" => (200, json!({"fields": [{"id": "username", "value": "bob"}, {"id": "password", "label": "password", "value": "op-value"}]})),
        _ => (404, json!({})),
    })).await;
    let gcp = json!({"client_email": "sa@proj.iam.gserviceaccount.com", "private_key": include_str!("../../net/tests/fixtures/rsa.key"), "private_key_id": "kid-1", "project_id": "proj", "token_uri": format!("{base}/token")});
    let e = engine_for(&[
        ("az", "azure", vec![("vault_url", base.clone()), ("login_url", base.clone()), ("tenant_id", "tenant-1".into()), ("client_id", "app-id".into())], Some(json!({"client_secret": "az-client-secret"}))),
        ("g", "gcp", vec![("endpoint", base.clone())], Some(gcp)),
        ("op", "1password", vec![("url", base.clone())], Some(json!({"token": "connect-token"}))),
        ("opsa", "1password", vec![("url", base.clone())], Some(json!({"token": "ops_abcdef"}))),
        ("plain", "hashicorp", vec![("url", "http://vault.example.com".into())], Some(json!({"token": "x"}))),
    ]);
    let got = secretmgr::fetch(&e, &refs(&["az/api-key", "g/db", "op/Prod/Database", "op/Prod/Database#username"])).await.unwrap();
    assert_eq!(got.values().collect::<Vec<_>>(), ["azure-value", "gcp-value", "op-value", "bob"]);
    {
        let s = seen.lock();
        assert!(s[0].body.contains("grant_type=client_credentials") && s[0].body.contains("client_secret=az-client-secret") && s[0].body.contains("scope=https%3A%2F%2Fvault.azure.net%2F.default"));
        assert_eq!((s[1].path.as_str(), s[1].headers["authorization"].as_str()), ("/secrets/api-key?api-version=7.4", "Bearer bearer-xyz"));
        let assertion = s[2].body.split("assertion=").nth(1).unwrap();
        use base64::Engine as _;
        let part = |i: usize| serde_json::from_slice::<Value>(&base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(assertion.split('.').nth(i).unwrap()).unwrap()).unwrap();
        assert_eq!((part(0)["alg"].clone(), part(0)["kid"].clone()), (json!("RS256"), json!("kid-1")));
        assert_eq!(part(1)["aud"], json!(format!("{base}/token")));
        assert_eq!(part(1)["scope"], "https://www.googleapis.com/auth/cloud-platform");
        assert!(s[4].path.starts_with("/v1/vaults?filter=name+eq+%22Prod%22") || s[4].path.starts_with("/v1/vaults?filter=name%20eq%20%22Prod%22"), "{}", s[4].path);
        assert_eq!(s[4].headers["authorization"], "Bearer connect-token");
    }
    for (reference, want) in [("opsa/a/b", "service-account"), ("plain/x", "must use https"), ("nobody/x", "no secret manager"), ("op/onlyvault", "<vault>/<item>"), ("az/..", "'.' or '..'"), ("broken", "not '<manager>/<path>'")] {
        let error = format!("{:#}", secretmgr::fetch(&e, &refs(&[reference])).await.unwrap_err());
        assert!(error.contains(want) && !error.contains("ops_abcdef"), "{error}");
    }
    // Credentials are not reachable as vault variables.
    assert!(e.vault.lock().as_ref().unwrap().for_host("example.com").is_empty());
    let locked = { let mut s = settings(); s.secret_managers = e.client.settings.secret_managers.clone(); engine_with(s, Default::default()) };
    assert!(format!("{:#}", secretmgr::test(&locked, "az").await.unwrap_err()).contains("vault is locked"));
}

#[tokio::test]
async fn a_secret_reference_reaches_the_wire_and_nothing_else() {
    let (vault_url, _) = server(|_| Some((200, json!({"data": {"data": {"password": "manager-pw-9Q7x"}}})))).await;
    // The target echoes everything, so the value comes back in the response.
    let (base, seen) = server(|_| None).await;
    let e = engine_for(&[("hv", "hashicorp", vec![("url", vault_url)], Some(json!({"token": "tok-123456"})))]);
    let mut r = request("a", &format!("{base}/x?p={{{{secret:hv/app#password}}}}"));
    r.headers = vec![KeyValue::new("X-Secret", "{{secret:hv/app#password}}")];
    r.scripts.post_response = "console.log('done'); pm.test('status', () => pm.response.to.have.status(201));".into();
    let c = collection(vec![r]);
    let located = c.locate(c.items[0].id()).unwrap();
    let out = e.send(located, Default::default(), Default::default(), workspace(&c), Default::default()).await;
    assert_eq!(seen.lock()[0].headers["x-secret"], "manager-pw-9Q7x");
    assert!(seen.lock()[0].path.ends_with("p=manager-pw-9Q7x"));
    let response = out.response.as_ref().unwrap();
    let visible = format!("{:?}{:?}{:?}{:?}{:?}{:?}{:?}", out.request, response.sent, out.console.iter().map(|c| &c.text).collect::<Vec<_>>(), out.console.iter().filter_map(|c| c.detail.as_ref()).map(|d| d["request_headers"].clone()).collect::<Vec<_>>(), out.error, out.tests, out.scopes);
    assert!(!visible.contains("manager-pw-9Q7x"), "{visible}");

    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let o = packet_engine::runner::Options { report_details: true, ..Default::default() };
    let report = packet_engine::runner::run(e, workspace(&c), c, o, tx, Default::default()).await.unwrap();
    assert!(report.failed == 1 && report.steps[0].detail.as_ref().unwrap().response_body.contains("***"));
    for format in ["json", "html", "junit", "csv"] {
        let text = packet_engine::runner::export(&report, format).unwrap();
        assert!(!text.contains("manager-pw-9Q7x") && !text.contains("tok-123456"), "{format}: {text}");
    }
}
