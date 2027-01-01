use std::sync::Arc;
use std::time::Duration;
use packet_core::{vars::Scopes, *};
use packet_script::*;
use futures_util::{FutureExt, future::BoxFuture};
use parking_lot::Mutex;

#[derive(Default)]
struct Fake { sent: Mutex<Vec<Request>>, cookie_log: Mutex<Vec<String>>, vault: Mutex<vars::Map> }

fn reply(status: u16, body: &str) -> Response {
    Response { status, reason: if status == 200 { "OK".into() } else { "Not Found".into() }, body: body.into(), headers: vec![KeyValue::new("Content-Type", "application/json")], ..Default::default() }
}

impl Host for Fake {
    fn send_request(&self, req: Request) -> BoxFuture<'static, anyhow::Result<Response>> {
        let url = req.url.clone();
        self.sent.lock().push(req);
        async move {
            tokio::time::sleep(Duration::from_millis(5)).await;
            if url.contains("fail") { anyhow::bail!("connection refused") }
            if url.contains("hang") { tokio::time::sleep(Duration::from_secs(60)).await; }
            Ok(reply(200, &format!("{{\"url\":\"{url}\",\"token\":\"abc\"}}")))
        }.boxed()
    }
    fn run_request(&self, id: String) -> BoxFuture<'static, anyhow::Result<Response>> {
        async move { Ok(reply(200, &format!("{{\"ran\":\"{id}\"}}"))) }.boxed()
    }
    fn cookies(&self, url: &str) -> anyhow::Result<Vec<Cookie>> {
        anyhow::ensure!(!url.contains("blocked"), "domain is not allowed for scripts");
        Ok(vec![Cookie { name: "sid".into(), value: "42".into(), domain: "api.test".into(), ..Default::default() }])
    }
    fn set_cookie(&self, _url: &str, set_cookie: &str) -> anyhow::Result<()> { self.cookie_log.lock().push(set_cookie.into()); Ok(()) }
    fn delete_cookie(&self, _url: &str, name: Option<&str>) -> anyhow::Result<()> { self.cookie_log.lock().push(format!("delete {name:?}")); Ok(()) }
    fn vault_get(&self, key: &str) -> anyhow::Result<Option<String>> { Ok(self.vault.lock().get(key).cloned()) }
    fn vault_set(&self, key: &str, value: Option<&str>) -> anyhow::Result<()> {
        let mut v = self.vault.lock();
        match value { Some(x) => { v.insert(key.into(), x.into()); } None => { v.shift_remove(key); } }
        Ok(())
    }
}

fn input(code: &str) -> Input {
    let mut scopes = Scopes::default();
    scopes.environment.insert("base".into(), "https://api.test".into());
    scopes.globals.insert("g".into(), "global".into());
    scopes.data.insert("user".into(), "ada".into());
    Input {
        phase: Phase::PostResponse, code: code.into(), scopes,
        request: Request { url: "{{base}}/users".into(), name: "List".into(), params: vec![KeyValue::new("page", "1")], ..Default::default() },
        response: Some(reply(200, r#"{"id":7,"name":"Ada","tags":["a","b"],"nested":{"ok":true}}"#)),
        info: Info { request_name: "List".into(), request_id: "r1".into(), iteration: 1, iteration_count: 3, location: vec!["API".into(), "Users".into()], environment_name: "Dev".into() },
        packages: Default::default(), timeout_ms: 5_000,
    }
}

async fn go_with(input: Input, host: Arc<Fake>) -> Output { run(input, host).await }
async fn go(code: &str) -> Output { go_with(input(code), Arc::default()).await }

/// Runs `code` and requires that it has tests, all passing, and no script error.
async fn all_pass_with(input: Input, host: Arc<Fake>) -> Output {
    let out = go_with(input, host).await;
    assert_eq!(out.error, None, "console: {:?}", out.console);
    assert!(!out.tests.is_empty());
    for t in &out.tests { assert!(t.passed || t.skipped, "{}: {:?}", t.name, t.error); }
    out
}
async fn all_pass(code: &str) -> Output { all_pass_with(input(code), Arc::default()).await }

#[tokio::test]
async fn response_assertions() {
    all_pass(r#"
        pm.test("status", () => {
            pm.response.to.have.status(200);
            pm.response.to.have.status("OK");
            pm.response.to.be.ok;
            pm.response.to.be.success;
            pm.response.to.not.be.error;
            pm.response.to.not.be.clientError;
            pm.expect(pm.response.code).to.be.oneOf([200, 201]);
        });
        pm.test("headers and body", function () {
            pm.response.to.have.header("content-type");
            pm.response.to.have.header("Content-Type", "application/json");
            pm.response.to.be.json;
            pm.response.to.be.withBody;
            pm.response.to.have.body();
            pm.response.to.have.body(/Ada/);
            pm.response.to.have.jsonBody();
            pm.response.to.have.jsonBody("nested.ok", true);
            pm.response.to.have.jsonBody("tags[1]", "b");
            pm.response.to.not.have.jsonBody("missing");
            pm.response.to.have.jsonSchema({ type: "object", required: ["id"], properties: { id: { type: "integer" } } });
            pm.expect(pm.response.headers.get("CONTENT-TYPE")).to.include("json");
            pm.expect(pm.response.responseTime).to.be.below(1000);
            pm.expect(pm.response.text()).to.be.a("string").and.not.empty;
            pm.request.to.not.have.header("X-Nope");
        });
    "#).await;
}

#[tokio::test]
async fn expect_vocabulary() {
    all_pass(r#"
        pm.test("chai", () => {
            const e = pm.expect, o = pm.response.json();
            e(o.id).to.equal(7); e(o.tags).to.eql(["a", "b"]); e(o.tags).to.deep.equal(["a", "b"]);
            e(o).to.include({ name: "Ada" }); e(o).to.deep.include({ tags: ["a", "b"] }); e(o.tags).to.include("a"); e("hello").to.contain("ell");
            e(o).to.have.property("nested").that.has.property("ok").which.is.true;
            e(o).to.have.nested.property("tags[0]", "a"); e(o).to.have.own.property("id");
            e(o).to.be.an("object"); e(o.tags).to.be.an("array"); e(null).to.be.a("null");
            e(o.id).to.be.above(6).and.below(8); e(o.id).to.be.at.least(7); e(o.id).to.be.at.most(7); e(o.id).to.be.within(1, 10);
            e(o.tags).to.have.lengthOf(2); e(o.tags).to.have.length.above(1); e(o.tags).to.have.length(2);
            e(o.name).to.match(/^A/); e(o.id).to.be.oneOf([1, 7]);
            e(o).to.have.keys("id", "name", "tags", "nested"); e(o).to.include.keys("id"); e(o).to.have.any.keys("zz", "id"); e(o).to.have.all.keys(["id", "name", "tags", "nested"]);
            e(o.tags).to.have.members(["b", "a"]); e(o.tags).to.include.members(["b"]); e(o.tags).to.not.have.ordered.members(["b", "a"]);
            e(() => { throw new TypeError("bad thing"); }).to.throw(TypeError, "bad"); e(() => 1).to.not.throw();
            e(o.nested).to.exist; e([]).to.be.empty; e({}).to.be.empty; e(false).to.be.false; e(undefined).to.be.undefined;
            e(o.missing).to.not.exist; e(0).to.not.be.ok; e(3.14).to.be.closeTo(3, 0.2); e([{ a: 1 }]).to.deep.include({ a: 1 });
            e(5, "label").to.not.equal(6);
        });
        pm.test("tv4 and ajv", () => {
            const tv4Schema = { type: "object", properties: { id: { type: "number" } } };
            pm.expect(tv4.validate(pm.response.json(), tv4Schema)).to.be.true;
            const Ajv = require("ajv");
            const validate = new Ajv({ allErrors: true }).compile({ type: "object", properties: { id: { type: "string" } } });
            pm.expect(validate(pm.response.json())).to.be.false;
            pm.expect(validate.errors[0].instancePath).to.equal("/id");
        });
    "#).await;
}

#[tokio::test]
async fn failures_are_reported_not_hidden() {
    let out = go(r#"
        pm.test("eq", () => pm.expect(pm.response.code).to.equal(404));
        pm.test("typo", () => pm.expect(true).to.be.tru);
        pm.test("status", () => pm.response.to.have.status(500));
        pm.test("never done", done => {});
        pm.test.skip("later", () => { throw 1; });
        pm.test("done with error", done => setTimeout(() => done(new Error("late")), 5));
        pm.test("async reject", async () => { await null; pm.expect(1).to.equal(2); });
        tests["legacy ok"] = responseCode.code === 200;
        tests["legacy bad"] = false;
    "#).await;
    assert_eq!(out.error, None);
    let get = |n: &str| out.tests.iter().find(|t| t.name == n).unwrap().clone();
    assert_eq!(get("eq").error.unwrap(), "AssertionError: expected 200 to equal 404");
    assert!(get("typo").error.unwrap().contains("Invalid Chai property: tru"));
    assert!(get("status").error.unwrap().contains("status code 500"));
    assert!(get("never done").error.unwrap().contains("done()"));
    assert!(get("later").skipped);
    assert!(get("done with error").error.unwrap().contains("late"));
    assert!(!get("async reject").passed);
    assert!(get("legacy ok").passed && !get("legacy bad").passed);
    assert_eq!(out.tests.len(), 9);
    assert_eq!(out.tests[0].name, "eq");
}

#[tokio::test]
async fn scopes_and_info() {
    let out = all_pass(r#"
        pm.environment.set("token", pm.response.json().name);
        pm.environment.set("obj", { a: 1 });
        pm.variables.set("tmp", 5);
        pm.collectionVariables.set("c", "coll");
        pm.globals.unset("g");
        postman.setGlobalVariable("legacy", "yes");
        pm.test("scopes", () => {
            pm.expect(pm.variables.get("tmp")).to.equal(5);
            pm.expect(pm.variables.get("base")).to.equal("https://api.test");
            pm.expect(pm.variables.replaceIn("{{base}}/{{token}}/{{c}}/{{nope}}")).to.equal("https://api.test/Ada/coll/{{nope}}");
            pm.expect(pm.variables.replaceIn("{{$randomInt}}")).to.match(/^\d+$/);
            pm.expect(pm.environment.has("token")).to.be.true;
            pm.expect(pm.environment.toObject()).to.have.property("base");
            pm.expect(pm.iterationData.get("user")).to.equal("ada");
            pm.expect(data.user).to.equal("ada");
            pm.expect(environment.base).to.equal("https://api.test");
        });
        pm.test("info", () => {
            pm.expect(pm.info).to.include({ eventName: "test", requestName: "List", requestId: "r1", iteration: 1, iterationCount: 3 });
            pm.expect(pm.execution.location.current).to.equal("Users");
            pm.expect(pm.execution.skipRequest).to.be.undefined;
        });
        console.log("hi", { a: [1, "x"] }, 3);
        console.warn("careful");
    "#).await;
    assert_eq!(out.scopes.environment["token"], "Ada");
    assert_eq!(out.scopes.environment["obj"], r#"{"a":1}"#);
    assert_eq!(out.scopes.local["tmp"], "5");
    assert_eq!(out.scopes.collection["c"], "coll");
    assert_eq!(out.scopes.globals.get("g"), None);
    assert_eq!(out.scopes.globals["legacy"], "yes");
    assert_eq!(out.console[0].text, r#"hi {"a": [1, "x"]} 3"#);
    assert_eq!(out.console[1].level, Level::Warn);
}

#[tokio::test]
async fn prerequest_mutates_request() {
    let mut i = input(r#"
        pm.request.method = "post";
        pm.request.headers.add({ key: "X-Trace", value: pm.variables.replaceIn("{{user}}") });
        pm.request.headers.upsert({ key: "accept", value: "text/plain" });
        pm.request.url.addQueryParams("limit=10");
        pm.request.body = { mode: "raw", raw: JSON.stringify({ a: 1 }) };
        pm.request.auth = { type: "bearer", bearer: [{ key: "token", value: "t0" }] };
    "#);
    i.phase = Phase::PreRequest;
    i.response = None;
    i.request.headers = vec![KeyValue::new("Accept", "*/*")];
    let out = go_with(i, Arc::default()).await;
    assert_eq!(out.error, None);
    let r = out.request;
    assert_eq!((r.method.as_str(), r.url.as_str()), ("POST", "{{base}}/users"));
    assert_eq!(r.params, vec![KeyValue::new("page", "1"), KeyValue::new("limit", "10")]);
    assert_eq!(r.headers, vec![KeyValue::new("accept", "text/plain"), KeyValue::new("X-Trace", "ada")]);
    assert_eq!(r.body, Body::Raw { lang: RawLang::Json, text: r#"{"a":1}"#.into() });
    assert_eq!(r.auth, Auth::Bearer { token: "t0".into() });
}

#[tokio::test]
async fn untouched_request_is_preserved_exactly() {
    let mut i = input(r#"pm.request.headers.has("x");"#);
    i.request.body = Body::FormData { parts: vec![FormPart { key: "f".into(), is_file: true, files: vec!["a".into(), "b".into()], ..Default::default() }] };
    i.request.auth = Auth::OAuth2 { config: Box::new(OAuth2 { client_id: "me".into(), ..Default::default() }) };
    let before = i.request.clone();
    assert_eq!(go_with(i, Arc::default()).await.request, before);
}

#[tokio::test]
async fn skip_and_flow_control() {
    let mut i = input(r#"pm.execution.setNextRequest("Login"); pm.execution.skipRequest(); pm.environment.set("after", "1");"#);
    i.phase = Phase::PreRequest;
    let out = go_with(i, Arc::default()).await;
    assert!(out.skip_request);
    assert_eq!(out.error, None);
    assert_eq!(out.next_request, Some(Some("Login".into())));
    assert!(!out.scopes.environment.contains_key("after"));
    assert_eq!(go("postman.setNextRequest(null)").await.next_request, Some(None));
    assert_eq!(go("1").await.next_request, None);
}

#[tokio::test]
async fn send_request_promise_callback_and_errors() {
    let host = Arc::new(Fake::default());
    let out = all_pass_with(input(r#"
        const res = await pm.sendRequest("{{base}}/one?a=1");
        pm.test("promise", () => pm.expect(res.json().token).to.equal("abc"));
        pm.sendRequest({ url: "https://api.test/two", method: "POST", header: { "X-A": "1" }, body: { mode: "urlencoded", urlencoded: [{ key: "k", value: "{{user}}" }] } }, (err, r) => {
            pm.test("callback", () => { pm.expect(err).to.be.null; r.to.have.status(200); pm.environment.set("t", r.json().token); });
        });
        pm.sendRequest("https://api.test/fail", (err, r) => {
            pm.test("error", () => { pm.expect(err.message).to.include("refused"); pm.expect(r).to.be.undefined; });
        });
        const ran = await pm.execution.runRequest("abc");
        pm.test("run", () => pm.expect(ran.json().ran).to.equal("abc"));
        setTimeout(() => pm.test("timer", () => {}), 10);
        const both = await Promise.all([1, 2].map(n => pm.sendRequest("https://api.test/" + n)));
        pm.test("parallel", () => pm.expect(both).to.have.length(2));
    "#), host.clone()).await;
    assert_eq!(out.tests.len(), 6);
    assert_eq!(out.scopes.environment["t"], "abc");
    let sent = host.sent.lock();
    assert_eq!(sent[0].url, "https://api.test/one");
    assert_eq!(sent[0].params, vec![KeyValue::new("a", "1")]);
    assert_eq!(sent[1].method, "POST");
    assert_eq!(sent[1].body, Body::UrlEncoded { fields: vec![KeyValue::new("k", "ada")] });
    assert_eq!(sent[1].headers, vec![KeyValue::new("X-A", "1")]);
}

#[tokio::test]
async fn unhandled_errors_surface() {
    assert!(go("pm.sendRequest('https://api.test/fail'); ").await.error.unwrap().contains("refused"));
    assert!(go("Promise.resolve().then(() => { throw new Error('floating') })").await.error.unwrap().contains("floating"));
    assert!(go("setTimeout(() => { nope(); }, 1)").await.error.unwrap().contains("ReferenceError"));
    assert!(go("await pm.sendRequest('https://api.test/x'); throw new Error('boom')").await.error.unwrap().contains("boom"));
    let syntax = go("const a = 1;\nconst = 2;").await.error.unwrap();
    assert!(syntax.starts_with("SyntaxError") && syntax.contains("line 2"), "{syntax}");
    assert_eq!(go("try { await pm.sendRequest('https://api.test/fail') } catch (e) {}").await.error, None);
}

#[tokio::test]
async fn timeouts_and_limits() {
    for code in ["pm.test('kept', () => {}); pm.environment.set('seen', 'y'); while (true) {}", "pm.test('kept', () => {}); pm.environment.set('seen', 'y'); await null; while (true) { try { for(;;); } catch (e) {} }",
        "pm.test('kept', () => {}); pm.environment.set('seen', 'y'); setInterval(() => {}, 5)", "pm.test('kept', () => {}); pm.environment.set('seen', 'y'); await pm.sendRequest('https://api.test/hang')",
        "pm.test('kept', () => {}); pm.environment.set('seen', 'y'); (function f() { Promise.resolve().then(f) })()"] {
        let mut i = input(code);
        i.timeout_ms = 300;
        let started = std::time::Instant::now();
        let out = go_with(i, Arc::default()).await;
        assert_eq!(out.error.as_deref(), Some("sandbox: script execution timeout"), "{code}");
        assert!(started.elapsed() < Duration::from_secs(3), "{code}");
        assert_eq!(out.tests.len(), 1, "{code}");
        assert_eq!(out.scopes.environment.get("seen").map(String::as_str), Some("y"), "{code}");
    }
    assert!(go("const a = []; while (true) a.push(new Array(100000).fill('x'.repeat(100)));").await.error.is_some());
    assert!(go("function f() { return f(); } f();").await.error.is_some());
}

#[tokio::test]
async fn sandbox_has_no_ambient_access() {
    all_pass(r#"
        pm.test("closed", () => {
            for (const name of ["__native", "process", "std", "os", "fetch", "XMLHttpRequest"]) pm.expect(typeof globalThis[name]).to.equal("undefined");
            pm.expect(() => require("fs")).to.throw("not supported");
            pm.expect(() => require("backbone")).to.throw("not supported");
            pm.expect(() => require("left-pad")).to.throw("Cannot find module");
        });
    "#).await;
}

#[tokio::test]
async fn cookies_vault_packages() {
    let host = Arc::new(Fake::default());
    let mut i = input(r#"
        await pm.vault.set("k", "v");
        const v = await pm.vault.get("k");
        const jar = pm.cookies.jar();
        jar.set("https://api.test", "a", "b", (e, c) => pm.test("set", () => pm.expect(e).to.be.null));
        jar.get("https://api.test", "sid", (e, value) => pm.test("get", () => pm.expect(value).to.equal("42")));
        jar.getAll("https://blocked.test", e => pm.test("blocked", () => pm.expect(e.message).to.include("not allowed")));
        await jar.unset("https://api.test", "a");
        const lib = pm.require("team:helpers");
        pm.test("rest", () => {
            pm.expect(v).to.equal("v");
            pm.expect(pm.cookies.get("sid")).to.equal("42");
            pm.expect(pm.cookies.has("sid")).to.be.true;
            pm.expect(lib.twice(4)).to.equal(8);
            pm.expect(lib.who()).to.equal("List");
            pm.expect(pm.require("team:helpers")).to.equal(lib);
            pm.expect(() => pm.require("missing")).to.throw("Cannot find package 'missing'");
        });
    "#);
    i.packages.insert("team:helpers".into(), "module.exports = { twice: n => n * 2, who: () => pm.info.requestName };".into());
    all_pass_with(i, host.clone()).await;
    assert_eq!(host.cookie_log.lock().as_slice(), ["a=b; Path=/", "delete Some(\"a\")"]);
}

#[tokio::test]
async fn visualizer_renders() {
    let out = go(r#"pm.visualizer.set("<ul>{{#each rows}}<li>{{this}}</li>{{/each}}</ul>", { rows: ["a", "</script><b>"] });"#).await;
    assert_eq!(out.error, None);
    let html = out.visualizer.unwrap();
    assert!(html.contains("<li>a</li><li>&lt;/script&gt;&lt;b&gt;</li>"), "{html}");
    assert!(html.contains("getData") && html.contains("\\u003c/script>"));
    assert_eq!(go("pm.visualizer.set('x'); pm.visualizer.clear()").await.visualizer, None);
    assert!(go("pm.visualizer.set('{{#if}}')").await.error.unwrap().starts_with("visualizer:"));
}

#[tokio::test]
async fn crypto_js_known_answers() {
    all_pass(r#"
        const C = require("crypto-js");
        pm.test("digests", () => {
            pm.expect(C.MD5("abc").toString()).to.equal("900150983cd24fb0d6963f7d28e17f72");
            pm.expect(C.SHA1("abc").toString()).to.equal("a9993e364706816aba3e25717850c26c9cd0d89d");
            pm.expect(CryptoJS.SHA256("abc").toString(CryptoJS.enc.Hex)).to.equal("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
            pm.expect(C.HmacSHA256("what do ya want for nothing?", "Jefe").toString()).to.equal("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
            const h = C.algo.HMAC.create(C.algo.SHA256, "Jefe"); h.update("what do ya want "); h.update("for nothing?");
            pm.expect(h.finalize().toString()).to.equal("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
            pm.expect(C.PBKDF2("password", "salt", { keySize: 8, iterations: 1 }).toString()).to.equal("120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b");
        });
        pm.test("encodings", () => {
            pm.expect(C.enc.Base64.stringify(C.enc.Utf8.parse("héllo"))).to.equal("aMOpbGxv");
            pm.expect(C.enc.Base64.parse("aMOpbGxv").toString(C.enc.Utf8)).to.equal("héllo");
            pm.expect(btoa("hi")).to.equal("aGk="); pm.expect(atob("aGk=")).to.equal("hi");
            pm.expect(new TextDecoder().decode(new TextEncoder().encode("€😀"))).to.equal("€😀");
            pm.expect(Buffer.from("hi").toString("base64")).to.equal("aGk=");
        });
        pm.test("aes", () => {
            // FIPS-197 appendix C.1
            const key = C.enc.Hex.parse("000102030405060708090a0b0c0d0e0f"), block = C.enc.Hex.parse("00112233445566778899aabbccddeeff");
            const ecb = C.AES.encrypt(block, key, { mode: C.mode.ECB, padding: C.pad.NoPadding });
            pm.expect(ecb.ciphertext.toString()).to.equal("69c4e0d86a7b0430d8cdb78070b4c55a");
            const sealed = C.AES.encrypt("secret message", "pass phrase").toString();
            pm.expect(sealed.startsWith("U2FsdGVkX1")).to.be.true;
            pm.expect(C.AES.decrypt(sealed, "pass phrase").toString(C.enc.Utf8)).to.equal("secret message");
            const iv = C.enc.Hex.parse("000102030405060708090a0b0c0d0e0f");
            const cbc = C.AES.encrypt("twelve bytes and more", key, { iv }).toString();
            pm.expect(C.AES.decrypt(cbc, key, { iv }).toString(C.enc.Utf8)).to.equal("twelve bytes and more");
            // openssl enc -aes-256-cbc -md md5 -k secret
            pm.expect(C.AES.decrypt("U2FsdGVkX1", "x").sigBytes).to.equal(0);
        });
    "#).await;
}

#[tokio::test]
async fn bundled_libraries() {
    all_pass(r##"
        const _lodash = require("lodash"), moment = require("moment"), uuid = require("uuid");
        pm.test("lodash", () => {
            pm.expect(_.get({ a: [{ b: 2 }] }, "a[0].b")).to.equal(2);
            pm.expect(_lodash.chain([3, 1, 2]).sortBy().map(x => x * 2).value()).to.eql([2, 4, 6]);
            pm.expect(_([1, 2, 3]).sum()).to.equal(6);
            pm.expect(_.groupBy(["aa", "b", "cc"], "length")).to.eql({ 1: ["b"], 2: ["aa", "cc"] });
            pm.expect(_.camelCase("foo bar-baz")).to.equal("fooBarBaz");
            pm.expect(_.merge({ a: { b: 1 } }, { a: { c: 2 } })).to.eql({ a: { b: 1, c: 2 } });
            pm.expect(_.find([{ n: 1 }, { n: 2 }], { n: 2 })).to.eql({ n: 2 });
            pm.expect(_.range(3)).to.eql([0, 1, 2]);
        });
        pm.test("moment", () => {
            const m = moment.utc("2024-01-31T10:20:30Z");
            pm.expect(m.format("YYYY-MM-DD HH:mm:ss")).to.equal("2024-01-31 10:20:30");
            pm.expect(m.format("dddd, MMMM Do YYYY, h:mm A [UTC]")).to.equal("Wednesday, January 31st 2024, 10:20 AM UTC");
            pm.expect(m.clone().add(1, "month").format("YYYY-MM-DD")).to.equal("2024-02-29");
            pm.expect(m.clone().subtract({ days: 31 }).format("X")).to.equal("1704018030");
            pm.expect(moment.utc("15/03/2024", "DD/MM/YYYY").diff(m, "days")).to.equal(43);
            pm.expect(m.clone().startOf("month").toISOString()).to.equal("2024-01-01T00:00:00.000Z");
            pm.expect(m.isBefore(moment())).to.be.true;
            pm.expect(moment("2024-13-45", "YYYY-MM-DD").isValid()).to.be.false;
            pm.expect(moment().unix()).to.be.above(1700000000);
            pm.expect(moment("2024-05-05").format("YYYY-MM-DD")).to.equal("2024-05-05");
        });
        pm.test("xml csv qs url uuid", () => {
            const xml = xml2Json('<?xml version="1.0"?><r a="1"><item>x &amp; &#65;</item><item>y</item><one><![CDATA[<z>]]></one></r>');
            pm.expect(xml).to.eql({ r: { $: { a: "1" }, item: ["x & A", "y"], one: "<z>" } });
            require("xml2js").parseString("<a><b>1</b></a>", (err, r) => pm.expect(r).to.eql({ a: { b: ["1"] } }));
            pm.expect(new (require("xml2js").Builder)({ headless: true, renderOpts: { pretty: false } }).buildObject({ a: { $: { k: "v" }, b: ["1", "2"] } })).to.equal('<a k="v"><b>1</b><b>2</b></a>');
            const parse = require("csv-parse/lib/sync");
            pm.expect(parse('a,b\n1,"x,y"\n\n', { columns: true, skip_empty_lines: true, cast: true })).to.eql([{ a: 1, b: "x,y" }]);
            const qs = require("querystring");
            pm.expect(qs.parse("a=1&a=2&b=%20c+d")).to.eql({ a: ["1", "2"], b: " c d" });
            pm.expect(qs.stringify({ a: [1, 2], b: "x y" })).to.equal("a=1&a=2&b=x%20y");
            const u = new URL("../p?q=1#h", "https://user@host.test:8443/a/b/");
            pm.expect([u.hostname, u.port, u.pathname, u.search, u.hash]).to.eql(["host.test", "8443", "/a/p", "?q=1", "#h"]);
            u.searchParams.append("r", "a b");
            pm.expect(u.href).to.equal("https://user@host.test:8443/a/p?q=1&r=a+b#h");
            pm.expect(require("url").parse("http://a.test/x?y=1", true).query).to.eql({ y: "1" });
            pm.expect(uuid.validate(uuid.v4())).to.be.true;
        });
    "##).await;
}

#[test]
fn runs_on_a_current_thread_runtime_and_empty_code_is_a_no_op() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let out = rt.block_on(go("await pm.sendRequest('https://api.test/x'); pm.environment.set('done', 1)"));
    assert_eq!(out.error, None);
    assert_eq!(out.scopes.environment["done"], "1");
    assert_eq!(rt.block_on(go("  \n")).error, None);
}

struct WithData(Mutex<Vec<(String, String, Vec<serde_json::Value>)>>);
impl Host for WithData {
    fn send_request(&self, _: Request) -> BoxFuture<'static, anyhow::Result<Response>> { async { anyhow::bail!("unused") }.boxed() }
    fn run_request(&self, _: String) -> BoxFuture<'static, anyhow::Result<Response>> { async { anyhow::bail!("unused") }.boxed() }
    fn cookies(&self, _: &str) -> anyhow::Result<Vec<Cookie>> { Ok(vec![]) }
    fn set_cookie(&self, _: &str, _: &str) -> anyhow::Result<()> { Ok(()) }
    fn delete_cookie(&self, _: &str, _: Option<&str>) -> anyhow::Result<()> { Ok(()) }
    fn vault_get(&self, _: &str) -> anyhow::Result<Option<String>> { Ok(None) }
    fn vault_set(&self, _: &str, _: Option<&str>) -> anyhow::Result<()> { Ok(()) }
    fn dataset_query(&self, dataset: String, sql: String, params: Vec<serde_json::Value>) -> BoxFuture<'static, anyhow::Result<(Vec<String>, Vec<Vec<serde_json::Value>>)>> {
        self.0.lock().push((dataset, sql, params));
        async { Ok((vec!["id".into(), "name".into()], vec![vec![1.into(), "a".into()], vec![2.into(), "b".into()]])) }.boxed()
    }
}

#[tokio::test]
async fn datasets() {
    let host = Arc::new(WithData(Mutex::new(vec![])));
    let out = run(input(r#"
        const res = await pm.datasets("users").executeQuery("select * from t where id > ?", [0]);
        const seen = [];
        for await (const row of res.rows) seen.push(row.name);
        const view = await pm.datasets("users").executeView('odd"; drop');
        const all = await view.rows.toArray();
        pm.test("rows", () => { pm.expect(res.columns).to.eql(["id", "name"]); pm.expect(seen).to.eql(["a", "b"]); pm.expect(all[1]).to.eql({ id: 2, name: "b" }); });
    "#), host.clone()).await;
    assert_eq!(out.error, None);
    assert!(out.tests[0].passed, "{:?}", out.tests);
    let calls = host.0.lock();
    assert_eq!(calls[0].2, vec![serde_json::json!(0)]);
    assert_eq!(calls[1].1, r#"SELECT * FROM "odd""; drop""#);
    assert!(go("await pm.datasets('x').executeQuery('select 1')").await.error.unwrap().contains("no datasets configured"));
}

#[tokio::test]
async fn message_environment_name_digests() {
    all_pass(r#"
        const C = require("crypto-js");
        const hex = b => Buffer.from(b).toString("hex");
        const sha = hex(await crypto.subtle.digest("SHA-256", new TextEncoder().encode("abc")));
        pm.test("all", () => {
            pm.expect(pm.environment.name).to.equal("Dev");
            pm.expect(pm.message.json().id).to.equal(7);
            pm.expect(pm.message.data).to.include("Ada");
            pm.expect(sha).to.equal("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
            pm.expect(C.RIPEMD160("").toString()).to.equal("9c1185a5c5e9fc54612808977ee8f548b2258d31");
            pm.expect(C.RIPEMD160("abc").toString()).to.equal("8eb208f7e05d987a9b044a8e98c6b087f15a0bfc");
            pm.expect(C.RIPEMD160("a".repeat(1000000)).toString()).to.equal("52783243c1697bdbe16d37f97f68f08325dc1528");
            pm.expect(C.SHA3("", { outputLength: 256 }).toString()).to.equal("c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470");
            pm.expect(C.SHA3("").toString()).to.equal("0eab42de4c3ceb9235fc91acffe746b29c29a8c366b7c60e4e67c466f36a4304c00fa9caf9d87976ba469bcbe06713b435f091ef2769fb160cdab33d3670680e");
        });
    "#).await;
}

#[tokio::test]
async fn cheerio_subset() {
    all_pass(r##"
        const $ = require("cheerio").load(`<!DOCTYPE html><html><body><!-- <li> -->
            <ul id="list" class="a b"><li data-k="1">one<li data-k="2"><a href="/x?a=1&amp;b=2">two &amp; more</a></ul>
            <script>if (a < b) "</p>";</script><br><p>x<p>y</body></html>`);
        pm.test("select", () => {
            pm.expect($("li").length).to.equal(2);
            pm.expect($("#list > li").first().text().trim()).to.equal("one");
            pm.expect($("ul.a.b a").attr("href")).to.equal("/x?a=1&b=2");
            pm.expect($('li[data-k="2"]').find("a").text()).to.equal("two & more");
            pm.expect($("body li a").html()).to.equal("two &amp; more");
            pm.expect($("p").length).to.equal(2);
            pm.expect($("script").text()).to.include("a < b");
            const keys = [];
            $("li").each((i, el) => keys.push($(el).attr("data-k")));
            pm.expect(keys).to.eql(["1", "2"]);
            pm.expect($("li").map((i, el) => i).get()).to.eql([0, 1]);
            pm.expect(cheerio.load("<div><b>q</b></div>")("b, i").text()).to.equal("q");
            pm.expect(() => $("li:first-child")).to.throw("unsupported selector");
        });
    "##).await;
}

#[tokio::test]
async fn errors_carry_the_users_line_and_column() {
    let out = go("const a = 1;\n  nope();").await;
    assert_eq!(out.error.as_deref(), Some("ReferenceError: nope is not defined (line 2:3)"), "{:?}", out.errors);
    assert_eq!((out.errors[0].line, out.errors[0].test.as_deref()), (2, None));
    let out = go("pm.test('t', () => {\n  null.x;\n});\npm.test('a', () => {\n  pm.expect(1).to.equal(2);\n});").await;
    assert!(out.tests[0].error.as_deref().unwrap().contains("(line 2:"), "{:?}", out.tests);
    assert_eq!(out.tests[1].error.as_deref(), Some("AssertionError: expected 1 to equal 2"));
    assert_eq!(out.errors.iter().map(|e| (e.line, e.test.clone().unwrap())).collect::<Vec<_>>(), [(2, "t".to_owned()), (5, "a".to_owned())]);
    for code in ["setTimeout(() => {\n  boom();\n}, 1);", "pm.sendRequest('https://api.test/x', () => {\n  boom();\n});", "await pm.sendRequest('https://api.test/x');\nboom();"] {
        let out = go(code).await;
        assert_eq!(out.errors.first().map(|e| e.line), Some(2), "{code}: {:?}", out.error);
    }
    let syntax = go("const a = 1;\nconst = 2;").await;
    assert_eq!(syntax.errors[0].line, 2, "{:?}", syntax.error);
}

#[tokio::test]
async fn stop_run_request_variables_and_api_list() {
    let mut i = input("pm.execution.stopRun(); console.log(pm.variables.get('v'), pm.variables.replaceIn('{{w}}'), pm.processEnv.has('NOPE'));");
    i.scopes.request.insert("v".into(), "request".into());
    i.scopes.folder.insert("w".into(), "folder".into());
    i.scopes.environment.insert("v".into(), "env".into());
    let out = go_with(i, Arc::default()).await;
    assert_eq!((out.error.as_deref(), out.stop_run), (None, true));
    assert_eq!(out.console[0].text, "request folder false");
    assert!(!go("1").await.stop_run);

    let names: Vec<&str> = api().iter().map(|a| a.name).collect();
    let code = format!("const missing = {}.filter(n => {{ let v = globalThis; for (const p of n.split('.')) {{ if (v === undefined || v === null || !(p in Object(v))) return true; v = v[p]; }} return false; }}); console.log(JSON.stringify(missing));", serde_json::to_string(&names).unwrap());
    let mut i = input(&code);
    i.phase = Phase::PreRequest;
    let out = go_with(i, Arc::default()).await;
    assert_eq!(out.console.last().unwrap().text, "[]", "{:?}", out.error);
    for a in api() { assert!(a.signature.is_empty() || a.signature.starts_with('('), "{}", a.name); }
}
