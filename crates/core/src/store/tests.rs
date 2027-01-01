use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use indexmap::IndexMap;
use super::*;

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self { Self(std::env::temp_dir().join(format!("pk-store-{}", uuid::Uuid::new_v4().simple()))) }
    fn open(&self) -> (Store, Workspace) { Store::open(&self.0).unwrap() }
    fn path(&self, rel: &str) -> PathBuf { self.0.join(rel) }
    fn read(&self, rel: &str) -> String { std::fs::read_to_string(self.path(rel)).unwrap() }
    fn write(&self, rel: &str, text: &str) {
        let p = self.path(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
}
impl Drop for Temp { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }

/// Every file below `root` with its content.
/// The same text on every system.
fn slashed(p: &Path) -> String { p.to_string_lossy().replace('\\', "/") }
fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn go(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if e.path().is_dir() { go(root, &e.path(), out); }
            else { out.insert(slashed(e.path().strip_prefix(root).unwrap()), std::fs::read(e.path()).unwrap()); }
        }
    }
    let mut out = BTreeMap::new();
    go(root, root, &mut out);
    out
}
fn no_plaintext(root: &Path, marker: &str, skip: &str) {
    for (p, data) in tree(root) {
        assert!(!skip.is_empty() && p.starts_with(skip) || !String::from_utf8_lossy(&data).contains(marker), "{p} holds a secret");
    }
}
fn var(k: &str, v: &str) -> Variable { Variable { key: k.into(), value: v.into(), ..Default::default() } }
fn secret(k: &str, v: &str) -> Variable { Variable { secret: true, initial: format!("{v}-init"), ..var(k, v) } }
fn req(name: &str) -> Item { Item::Request(Box::new(Request { name: name.into(), url: format!("https://x.test/{name}"), ..Default::default() })) }
fn folder(name: &str, items: Vec<Item>) -> Item { Item::Folder(Folder { name: name.into(), items, ..Default::default() }) }
fn coll(name: &str, items: Vec<Item>) -> Collection { Collection { name: name.into(), items, ..Default::default() } }
fn request_mut<'a>(c: &'a mut Collection, id: &str) -> &'a mut Request { match c.find_mut(id) { Some(Item::Request(r)) => r, _ => panic!("no request {id}") } }

const NASTY: &[&str] = &[
    "", " ", "  leading", "trailing  ", "\ttab first", "a\tb", "line1\nline2", "line1\nline2\n", "line1\nline2\n\n\n", "\n", "\n\n", "\nstarts empty", "  indented\n    more\nback",
    "x\n   \ny", "x  \ny  ", "crlf\r\nsecond\r\n", "lone\rcr", "yes", "No", "on", "null", "Null", "~", "true", "FALSE", "1e3", "0x1F", "007", "1_000", "-1", "+.inf", ".nan", "2024-01-01", "12:30:00",
    "---", "...", "--- a\n... b\n%c", "- item", "? key", ": v", "a: b", "a #b", "#c", "&a", "*a", "!t", "|", ">", "%y", "@at", "`bt", "\"q\"", "'q'", "{{var}}", "[1,2]", "{a: 1}", "key:", "a:b", "http://h/p?q=1#f",
    "uni é e\u{301} 漢字 Ω ß \u{1F680}", "nul\0byte", "bell\u{7}esc\u{1b}del\u{7f}c1\u{85}\u{9f}", "sep\u{2028}para\u{2029}bom\u{feff}end", "multi\n\u{2028}\nx", "back\\slash \\n", "a\n\tb\n\t\tc", "\t\nx", "  \n  x", "x\n  ", "x\n\t",
];

/// Hands out nasty strings in turn, so that every field meets many of them.
struct Gen(usize);
impl Gen {
    fn s(&mut self) -> String { self.0 += 1; NASTY[self.0 % NASTY.len()].into() }
    fn kv(&mut self) -> Vec<KeyValue> { vec![KeyValue::new(self.s(), self.s()), KeyValue { enabled: false, key: self.s(), value: self.s(), description: self.s() }, KeyValue::default()] }
    fn map(&mut self) -> IndexMap<String, String> { [(self.s(), self.s()), ("z".into(), self.s()), ("a".into(), self.s()), ("k".repeat(2000), self.s())].into_iter().collect() }
    fn vars(&mut self) -> Vec<Variable> { vec![var(&self.s(), &self.s()), Variable { enabled: false, initial: self.s(), description: self.s(), ..var(&self.s(), &self.s()) }, secret(&self.s(), "sv"), Variable { secret: true, ..var("empty", "") }] }
    fn scripts(&mut self) -> Scripts { Scripts { pre_request: self.s(), post_response: self.s() } }
    fn settings(&mut self) -> RequestSettings { RequestSettings { version: Some(HttpVersion::Http2), verify_tls: Some(false), timeout_ms: Some(u64::MAX), disabled_tls: Some(vec![]), ciphers: Some(vec![self.s()]), disabled_auto_headers: vec![self.s()], max_redirects: Some(0), ..Default::default() } }
    fn captures(&mut self) -> Vec<Capture> { vec![Capture { name: self.s(), expr: self.s(), enabled: false, scope: CaptureScope::Globals }, Capture::default()] }
    fn auths(&mut self) -> Vec<Auth> {
        let mut o = OAuth2 { grant: Grant::ClientCredentials, client_secret: self.s(), redirect_uri: String::new(), header_prefix: self.s(), auto_refresh: false, auth_params: self.kv(), resources: vec![self.s(), String::new()], credentials_id: self.s(), ..Default::default() };
        o.token = OAuth2Token { access_token: self.s(), expires_in: Some(0), obtained_at: -1, ..Default::default() };
        o.param_places.insert("token:x".into(), Placement::Query);
        vec![Auth::Inherit, Auth::None, Auth::Basic { username: self.s(), password: self.s() }, Auth::Bearer { token: self.s() }, Auth::ApiKey { key: self.s(), value: self.s(), placement: Placement::Query },
            Auth::OAuth2 { config: Box::new(OAuth2::default()) }, Auth::OAuth2 { config: Box::new(o) }, Auth::Digest { params: self.map() }, Auth::OAuth1 { params: IndexMap::new() }, Auth::Hawk { params: self.map() },
            Auth::AwsV4 { params: self.map() }, Auth::Ntlm { params: self.map() }, Auth::EdgeGrid { params: self.map() }, Auth::Asap { params: self.map() }, Auth::Jwt { params: self.map() }]
    }
    fn bodies(&mut self) -> Vec<Body> {
        let mut out = vec![Body::None, Body::FormData { parts: vec![] }, Body::FormData { parts: vec![FormPart::default(), FormPart { enabled: false, is_file: true, key: self.s(), files: vec![self.s()], content_type: self.s(), file_name: self.s(), value: self.s(), description: self.s() }] },
            Body::UrlEncoded { fields: self.kv() }, Body::Binary { path: self.s() }, Body::GraphQl { query: self.s(), variables: self.s(), operation: self.s() }];
        out.extend(RawLang::ALL.map(|lang| Body::Raw { lang, text: self.s() }));
        out
    }
    fn protocols(&mut self) -> Vec<Protocol> {
        vec![Protocol::Http, Protocol::WebSocket { message: self.s(), subprotocols: self.s() }, Protocol::SocketIo { version: 0, path: self.s(), event: self.s(), message: self.s(), listen: vec![self.s()], ack: false },
            Protocol::Grpc { proto_files: vec![], import_paths: vec![self.s()], use_reflection: false, method: self.s(), message: self.s(), metadata: self.kv(), tls: false },
            Protocol::Mqtt { version: 5, client_id: self.s(), username: self.s(), password: self.s(), keep_alive_s: 0, clean: false, topics: vec![MqttTopic::default(), MqttTopic { topic: self.s(), qos: 2, subscribed: true }], publish_topic: self.s(), message: self.s(), qos: 0, retain: true },
            Protocol::Kafka { brokers: self.s(), topic: self.s(), group: self.s(), key: self.s(), message: self.s(), partition: Some(0) }, Protocol::Mcp { transport: McpTransport::Stdio, command: self.s(), method: self.s(), arguments: self.s() },
            Protocol::Ai { provider: self.s(), model: self.s(), system: self.s(), prompt: self.s(), temperature: Some(0.1), max_tokens: None }, Protocol::Ai { provider: String::new(), model: String::new(), system: String::new(), prompt: String::new(), temperature: Some(1e-9), max_tokens: Some(0) }]
    }
    fn request(&mut self, i: usize) -> Request {
        let (auths, bodies, protocols) = (self.auths(), self.bodies(), self.protocols());
        Request { name: self.s(), method: self.s(), url: self.s(), protocol: protocols[i % protocols.len()].clone(), auth: auths[i % auths.len()].clone(), body: bodies[i % bodies.len()].clone(),
            params: self.kv(), path_vars: self.kv(), headers: self.kv(), scripts: self.scripts(), settings: self.settings(), docs: self.s(), options: self.map(), tags: vec![self.s(), self.s()], variables: self.vars(), captures: self.captures(),
            asserts: vec![Assertion::default(), Assertion { enabled: false, expr: self.s(), op: self.s(), value: self.s() }],
            examples: vec![Example::default(), Example { id: new_id(), name: self.s(), method: self.s(), url: self.s(), request_body: self.s(), status: 201, reason: self.s(), headers: self.kv(), body: self.s(), description: self.s(), rules: vec![MockRule::default(), MockRule { target: self.s(), key: self.s(), op: self.s(), value: self.s() }], rules_any: true }],
            ..Default::default() }
    }
}

fn awkward() -> Collection {
    let mut g = Gen(0);
    let mut items: Vec<Item> = (0..2 * NASTY.len()).map(|i| Item::Request(Box::new(g.request(i)))).collect();
    let mut names: Vec<String> = ["same", "same", "Same", "SAME", "a/b\\c:d", "..", ".", "con", "COM1", "nul.txt", "collection", "folder", "environments", "versions", "trash", "backup", "node_modules", "\u{1F600}", "é", "e\u{301}", "item", "item-2"].map(String::from).to_vec();
    names.push("n".repeat(300));
    names.push("漢".repeat(300));
    for n in &names { items.push(req(n)); items.push(folder(n, vec![req(n), req(n)])); }
    let mut deep = req("bottom");
    for i in 0..40 { deep = folder(&format!("level number {i} with quite a long folder name to stress the path"), vec![deep, req("beside")]); }
    items.push(deep);
    items.push(folder("empty", vec![]));
    // Hostile and repeated ids.
    for id in ["../../escape", "", "a/b", ".hidden", "dup", "dup", "null", "yes"] {
        items.push(Item::Request(Box::new(Request { id: id.into(), name: format!("id {id}"), ..Default::default() })));
        items.push(Item::Folder(Folder { id: id.into(), name: format!("fid {id}"), items: vec![req("in")], ..Default::default() }));
    }
    let f = Folder { name: g.s(), docs: g.s(), auth: g.auths()[3].clone(), scripts: g.scripts(), settings: g.settings(), headers: g.kv(), variables: g.vars(), captures: g.captures(), tags: vec![g.s()], items: vec![req("x")], ..Default::default() };
    items.insert(3, Item::Folder(f));
    Collection { name: "Awkward / \u{1F680}".into(), docs: g.s(), auth: Auth::Inherit, scripts: g.scripts(), settings: g.settings(), variables: g.vars(), headers: g.kv(), captures: g.captures(), tags: vec![String::new()],
        environments: vec![Environment { name: "Zed".into(), variables: g.vars(), color: "#ff0000".into(), ..Default::default() }, Environment { name: "Zed".into(), extends: Some(String::new()), ..Default::default() }, Environment { name: "a".into(), id: "x/y".into(), ..Default::default() }],
        client_certs: vec![ClientCert::default(), ClientCert { host: g.s(), port: Some(0), passphrase: g.s(), ..Default::default() }],
        proxy: Some(ProxySettings::default()), spec: Some(SpecLink { source: g.s(), preserve_values: false, ..Default::default() }), items, ..Default::default() }
}

#[test] fn every_value_survives_and_a_second_save_changes_nothing() {
    let t = Temp::new();
    let (s, mut w) = t.open();
    let c = awkward();
    s.save_collection(&c).unwrap();
    let env = Environment { name: "../Dev".into(), id: "../e".into(), variables: Gen(7).vars(), color: "#000000".into(), ..Default::default() };
    s.save_environment(&env).unwrap();
    w.globals = Gen(11).vars();
    s.save_misc(&w).unwrap();
    let before = tree(&t.0);
    assert!(before.keys().all(|p| !p.contains("..") && p.split('/').all(|part| part.len() <= 200)), "{:?}", before.keys().collect::<Vec<_>>());

    let (s, w) = t.open();
    assert_eq!(s.problems(), vec![]);
    assert_eq!(w.collections.len(), 1);
    assert_eq!(w.collections[0].items.len(), c.items.len());
    for (a, b) in w.collections[0].items.iter().zip(&c.items) { assert_eq!(a, b); }
    assert_eq!(w.collections[0], c);
    assert_eq!(w.environments, vec![env]);
    assert_eq!(w.globals, Gen(11).vars());
    s.save_collection(&w.collections[0]).unwrap();
    s.save_environment(&w.environments[0]).unwrap();
    s.save_misc(&w).unwrap();
    assert_eq!(s.external_changes(), vec![]);
    let after = tree(&t.0);
    let differing: Vec<&String> = before.keys().chain(after.keys()).filter(|k| before.get(*k) != after.get(*k) && !k.ends_with("cookies.json")).collect();
    assert!(differing.is_empty(), "{differing:?}");
}

#[test] fn yaml_writer_survives_random_text() {
    let alphabet: Vec<char> = "ab :-#|>'\"{}[]&*!%@`?,.\\/01e+~ \n\n\n\t\r\u{0}\u{7}\u{85}\u{2028}\u{feff}é漢\u{1F680}".chars().collect();
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = move |n: usize| { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; (seed % n as u64) as usize };
    for round in 0..20_000 {
        let mut s = || (0..next(14)).map(|_| alphabet[next(alphabet.len())]).collect::<String>();
        let v = serde_json::json!({ s(): s(), "list": [s(), { "k": s(), "j": s() }, [s()]], "last": s() });
        let text = yaml::dump(&v);
        assert_eq!(yaml::load(&text).unwrap_or_else(|e| panic!("round {round}: {e}\n{text:?}")), v, "round {round}: {text:?}");
    }
}

#[test] fn readable_layout_order_and_minimal_writes() {
    let t = Temp::new();
    let (s, _) = t.open();
    let mut c = coll("My API", vec![folder("Users", vec![req("List users"), req("Add user")]), req("Health")]);
    let id = c.items[1].id().to_owned();
    request_mut(&mut c, &id).scripts.post_response = "test('ok', () => {\n  expect(1).toBe(1);\n});\n".into();
    s.save_collection(&c).unwrap();
    let files: Vec<String> = tree(&t.0).into_keys().filter(|p| p.starts_with("collections")).collect();
    assert_eq!(files, ["collections/my-api/collection.yaml", "collections/my-api/health.yaml", "collections/my-api/users/add-user.yaml", "collections/my-api/users/folder.yaml", "collections/my-api/users/list-users.yaml"]);
    let health = t.read("collections/my-api/health.yaml");
    let body = "name: Health\nmethod: GET\nurl: https://x.test/Health\nscripts:\n  post_response: |\n    test('ok', () => {\n      expect(1).toBe(1);\n    });\n";
    assert_eq!(health.split_once('\n').unwrap().1, body);
    assert_eq!(t.open().1.collections[0].items[0].name(), "Users");

    let before = tree(&t.0);
    request_mut(&mut c, &id).url = "https://x.test/v2".into();
    s.save_collection(&c).unwrap();
    let after = tree(&t.0);
    let changed: Vec<&String> = after.keys().filter(|k| before.get(*k) != after.get(*k)).collect();
    assert_eq!(changed, ["collections/my-api/health.yaml"]);

    // A new order touches only the parent.
    c.items.swap(0, 1);
    s.save_collection(&c).unwrap();
    let changed: Vec<String> = tree(&t.0).into_iter().filter(|(k, v)| after.get(k) != Some(v)).map(|x| x.0).collect();
    assert_eq!(changed, ["collections/my-api/collection.yaml"]);
    assert_eq!(t.open().1.collections[0], c);
}

#[test] fn renames_moves_and_deletes_keep_files_packet_did_not_write() {
    let t = Temp::new();
    let (s, _) = t.open();
    let mut c = coll("API", vec![folder("One", vec![req("a")]), folder("Two", vec![req("b")])]);
    s.save_collection(&c).unwrap();
    t.write("collections/api/README.md", "read me");
    t.write("collections/api/.git/HEAD", "ref");
    t.write("collections/api/one/notes.txt", "one");
    t.write("collections/api/two/notes.txt", "two");
    // Rename the collection and swap the two folder names.
    c.name = "Renamed".into();
    if let [Item::Folder(a), Item::Folder(b)] = &mut c.items[..] { a.name = "Two".into(); b.name = "One".into(); }
    s.save_collection(&c).unwrap();
    assert!(!t.path("collections/api").exists());
    // The taken names get a suffix; each folder's files travel with it.
    assert_eq!((t.read("collections/renamed/two-2/notes.txt"), t.read("collections/renamed/one-2/notes.txt")), ("one".into(), "two".into()));
    assert_eq!((t.read("collections/renamed/README.md"), t.read("collections/renamed/.git/HEAD")), ("read me".into(), "ref".into()));
    assert_eq!(t.open().1.collections[0], c);
    // Move a folder into the other, then delete it: its unknown file stays.
    let moved = c.items.remove(0);
    if let Item::Folder(b) = &mut c.items[0] { b.items.push(moved); }
    s.save_collection(&c).unwrap();
    assert_eq!(t.read("collections/renamed/one-2/two-2/notes.txt"), "one");
    assert_eq!(t.open().1.collections[0], c);
    if let Item::Folder(b) = &mut c.items[0] { b.items.pop(); }
    s.save_collection(&c).unwrap();
    assert_eq!(t.read("collections/renamed/one-2/two-2/notes.txt"), "one");
    assert!(!t.path("collections/renamed/one-2/two-2/folder.yaml").exists());
    assert_eq!(t.open().1.collections[0], c);

    s.delete_collection(&c.id).unwrap();
    assert!(t.open().1.collections.is_empty());
    assert_eq!(t.read("collections/renamed/README.md"), "read me");
    assert_eq!(s.trash()[0].name, "Renamed");
    s.restore(&c.id).unwrap();
    assert!(s.trash().is_empty());
    assert_eq!(t.open().1.collections[0], c);
    assert!(t.path("collections/renamed/collection.yaml").is_file(), "restore rejoins the leftovers");
    assert!(s.delete_collection("nope").is_err());
}

#[test] fn swapping_request_names_and_replacing_a_deleted_one() {
    let t = Temp::new();
    let (s, _) = t.open();
    let mut c = coll("API", vec![req("a"), req("b")]);
    s.save_collection(&c).unwrap();
    let (a, b) = (c.items[0].id().to_owned(), c.items[1].id().to_owned());
    request_mut(&mut c, &a).name = "b".into();
    request_mut(&mut c, &b).name = "a".into();
    s.save_collection(&c).unwrap();
    assert_eq!(t.open().1.collections[0], c);
    c.remove(&a);
    c.items.push(req("b"));
    s.save_collection(&c).unwrap();
    assert_eq!(t.open().1.collections[0], c);
    assert_eq!(tree(&t.path("collections")).len(), 3);
}

#[test] fn outside_edits_are_noticed_and_never_overwritten_silently() {
    let t = Temp::new();
    let (s, _) = t.open();
    let mut c = coll("API", vec![req("a"), req("b")]);
    let env = Environment { name: "Dev".into(), variables: vec![var("k", "v")], ..Default::default() };
    s.save_collection(&c).unwrap();
    s.save_environment(&env).unwrap();
    let (a, b) = (c.items[0].id().to_owned(), c.items[1].id().to_owned());
    assert_eq!(s.external_changes(), vec![]);

    // A hand edit with its own formatting.
    let text = t.read("collections/api/a.yaml").replace("method: GET", "# kept\nmethod: PUT");
    t.write("collections/api/a.yaml", &text);
    let changes = s.external_changes();
    assert_eq!((changes.len(), changes[0].kind, changes[0].collection.as_deref()), (1, ChangeKind::Modified, Some(c.id.as_str())));
    // Saving something else leaves the edit alone.
    request_mut(&mut c, &b).method = "POST".into();
    s.save_collection(&c).unwrap();
    assert_eq!(t.read("collections/api/a.yaml"), text);
    // Saving over it is refused, and nothing at all is written.
    request_mut(&mut c, &a).method = "DELETE".into();
    request_mut(&mut c, &b).method = "HEAD".into();
    let before = tree(&t.0);
    let err = s.save_collection(&c).unwrap_err();
    assert_eq!(err.downcast_ref::<Conflict>().unwrap().paths, [s.root.join("collections/api/a.yaml")]);
    assert_eq!(tree(&t.0), before);
    let fresh = s.reload_collection(&c.id).unwrap().unwrap();
    assert_eq!(fresh.find(&a).map(|i| match i { Item::Request(r) => r.method.clone(), _ => String::new() }).unwrap(), "PUT");
    assert_eq!(s.external_changes(), vec![]);
    assert_eq!(t.read("collections/api/a.yaml"), text, "reloading does not rewrite");
    s.save_collection(&c).unwrap();
    assert_eq!(t.open().1.collections[0], c);

    // Force, deletion, environment and globals.
    t.write("collections/api/a.yaml", &t.read("collections/api/a.yaml").replace("DELETE", "TRACE"));
    let mut without = c.clone();
    without.remove(&a);
    assert!(s.save_collection(&without).unwrap_err().is::<Conflict>());
    assert!(t.path("collections/api/a.yaml").exists());
    s.save_collection_force(&c).unwrap();
    assert!(t.read("collections/api/a.yaml").contains("DELETE"));

    t.write("environments/dev.yaml", &t.read("environments/dev.yaml").replace("value: v", "value: theirs"));
    let mut mine = env.clone();
    mine.variables[0].value = "mine".into();
    assert!(s.save_environment(&mine).unwrap_err().is::<Conflict>());
    assert_eq!(s.reload_environments()[0].variables[0].value, "theirs");
    s.save_environment(&mine).unwrap();

    let mut w = t.open().1;
    let s = t.open().0;
    t.write("globals.json", "[{\"key\":\"g\",\"value\":\"theirs\"}]");
    w.globals = vec![var("g", "mine")];
    w.cookies = vec![Cookie { name: "c".into(), ..Default::default() }];
    assert!(s.save_misc(&w).unwrap_err().is::<Conflict>());
    assert!(t.read("cookies.json").contains("\"c\""), "local state is still saved");
    assert_eq!(s.reload_globals().unwrap()[0].value, "theirs");
    s.save_misc(&w).unwrap();

    // Added by someone else, and a whole collection removed.
    t.write("collections/api/theirs.yaml", "id: t1\nname: Theirs\n");
    assert_eq!(s.external_changes().iter().map(|c| c.kind).collect::<Vec<_>>(), [ChangeKind::Added]);
    assert_eq!(s.reload_collection(&c.id).unwrap().unwrap().items.len(), 3);
    assert_eq!(s.external_changes(), vec![]);
    std::fs::remove_dir_all(t.path("collections/api")).unwrap();
    assert!(s.external_changes().iter().all(|c| c.kind == ChangeKind::Removed));
    request_mut(&mut c, &a).method = "PATCH".into();
    assert!(s.save_collection(&c).unwrap_err().is::<Conflict>());
    assert!(!t.path("collections/api").exists());
    assert_eq!(s.reload_collection(&c.id).unwrap(), None);
}

#[test] fn broken_and_foreign_files_are_reported_and_left_alone() {
    let t = Temp::new();
    let (s, _) = t.open();
    let c = coll("API", vec![folder("F", vec![req("in")]), req("a"), req("b")]);
    s.save_collection(&c).unwrap();
    t.write("collections/api/a.yaml", "");
    t.write("collections/api/half.yaml", "id: x\nname: \"unterminated");
    t.write("collections/api/compose.yaml", "services: {}\n");
    t.write("collections/api/f/folder.yaml", "{ broken");
    let (s, w) = t.open();
    let mut loaded = w.collections[0].clone();
    assert_eq!(loaded.items.iter().map(Item::name).collect::<Vec<_>>(), ["b", "f"]);
    loaded.items.swap(0, 1);
    let mut paths: Vec<String> = s.problems().iter().map(|p| slashed(&p.path)).collect();
    paths.sort();
    assert_eq!(paths, ["collections/api/a.yaml", "collections/api/f/folder.yaml", "collections/api/half.yaml"]);
    assert_eq!(s.external_changes(), vec![]);
    // New items with clashing names go beside the broken files, and saving keeps them all.
    loaded.items.push(req("a"));
    loaded.items.push(req("half"));
    s.save_collection(&loaded).unwrap();
    assert_eq!(t.read("collections/api/a.yaml"), "");
    assert_eq!(t.read("collections/api/half.yaml"), "id: x\nname: \"unterminated");
    assert_eq!(t.read("collections/api/compose.yaml"), "services: {}\n");
    assert_eq!(t.read("collections/api/f/folder.yaml"), "{ broken");
    assert!(t.path("collections/api/a-2.yaml").is_file() && t.path("collections/api/half-2.yaml").is_file());
    // Changing the broken folder itself is a conflict; forcing keeps a copy.
    if let Item::Folder(f) = &mut loaded.items[0] { f.docs = "new".into(); }
    assert!(s.save_collection(&loaded).unwrap_err().is::<Conflict>());
    s.save_collection_force(&loaded).unwrap();
    assert_eq!(t.read("collections/api/f/folder.yaml.corrupt"), "{ broken");

    std::fs::write(t.path("collections/api/collection.yaml"), "").unwrap();
    assert!(s.reload_collection(&loaded.id).is_err());
    assert!(t.open().1.collections.is_empty() && t.path("collections/api/b.yaml").is_file());
    t.write("globals.json", "{oops");
    let (s, w) = t.open();
    assert!(w.globals.is_empty() && s.problems().iter().any(|p| p.path == Path::new("globals.json")));
    assert_eq!(t.read("globals.json"), "{oops");
}

#[test] fn hand_made_folders_load_and_copied_collections_are_reported() {
    let t = Temp::new();
    t.write("collections/hand/collection.yaml", "id: h\nname: Hand\n");
    t.write("collections/hand/sub/one.yaml", "id: r1\nname: One\nurl: http://x\n");
    t.write("collections/hand-2/collection.yaml", "id: h\nname: Copy\n");
    t.write("environments/dev.yaml", "id: e\nname: Dev\n");
    t.write("environments/dev-2.yaml", "id: e\nname: Dev copy\n");
    let (s, w) = t.open();
    assert_eq!((w.collections.len(), w.collections[0].name.as_str(), w.environments.len()), (1, "Hand", 1));
    let problems: Vec<String> = s.problems().iter().map(|p| slashed(&p.path)).collect();
    assert_eq!(problems, ["collections/hand-2/collection.yaml", "environments/dev-2.yaml"]);
    assert_eq!(s.external_changes(), vec![]);
    let before = tree(&t.0);
    let mut hand = w.collections[0].clone();
    assert_eq!(hand.items[0].name(), "sub");
    s.save_collection(&hand).unwrap();
    assert!(!t.path("collections/hand/sub/folder.yaml").exists(), "nothing changed, so nothing is written");
    hand.docs = "d".into();
    // Also through an instance that has loaded nothing: the original wins, the copy is untouched.
    Store { root: t.0.clone() }.save_collection(&hand).unwrap();
    assert!(t.read("collections/hand/collection.yaml").contains("docs: d"));
    let after = tree(&t.0);
    for f in ["collections/hand-2/collection.yaml", "collections/hand/sub/one.yaml", "environments/dev-2.yaml"] { assert_eq!(before.get(f), after.get(f), "{f}"); }
}

fn secretive() -> (Collection, Environment, Vec<Variable>) {
    let mut c = coll("API", vec![folder("F", vec![req("r")])]);
    c.variables = vec![secret("token", "HUSH-col"), secret("token", "HUSH-col2"), var("plain", "p")];
    c.environments = vec![Environment { name: "Own".into(), variables: vec![secret("token", "HUSH-cenv")], ..Default::default() }];
    if let Item::Folder(f) = &mut c.items[0] {
        f.variables = vec![secret("token", "HUSH-folder")];
        if let Item::Request(r) = &mut f.items[0] { r.variables = vec![secret("token", "HUSH-req")]; }
    }
    (c, Environment { name: "Dev".into(), variables: vec![secret("key", "HUSH-env")], ..Default::default() }, vec![secret("g", "HUSH-global")])
}

#[test] fn secrets_never_reach_the_workspace_and_come_back() {
    let t = Temp::new();
    let (s, mut w) = t.open();
    let (mut c, env, globals) = secretive();
    s.save_collection(&c).unwrap();
    s.save_environment(&env).unwrap();
    w.globals = globals.clone();
    s.save_misc(&w).unwrap();
    s.save_version(&c, "one").unwrap();
    s.append_history(&HistoryEntry { id: "h".into(), at_ms: 1, request: Request { variables: vec![secret("k", "HUSH-hist")], ..Default::default() }, status: None, total_ms: 0.0, response: None }).unwrap();
    no_plaintext(&t.0, "HUSH", "");
    assert_eq!(s.secret_status().unwrap(), secrets::Status::KeyFile);
    let w = t.open().1;
    assert_eq!((&w.collections[0], &w.environments[0], &w.globals), (&c, &env, &globals));

    // A value another process stored since this one loaded is not undone by an unrelated save.
    let (s, _) = t.open();
    let meta: serde_json::Value = serde_json::from_str(&t.read("workspace.json")).unwrap();
    let other = secrets::Vaulted::open(&secrets::location(&t.0).0, false, meta["id"].as_str().unwrap(), &t.0).unwrap();
    let slot = secrets::Slot { scope: String::new(), owner: format!("col:{}", c.id), name: "token".into(), n: 0 };
    other.apply(&[(slot, Some(secrets::Value { value: "HUSH-new".into(), initial: "HUSH-col-init".into() }))]).unwrap();
    s.save_collection(&c).unwrap();
    c.variables[0].value = "HUSH-new".into();
    assert_eq!(t.open().1.collections[0].variables[0].value, "HUSH-new");

    // An old version brings its values back.
    let s = t.open().0;
    let v = s.versions(&c.id);
    assert_eq!(s.load_version(&v[0]).unwrap().variables[0].value, "HUSH-col");

    // Rename, unmark, clear and drop.
    c.variables[0].key = "renamed".into();
    s.save_collection(&c).unwrap();
    assert_eq!(t.open().1.collections[0], c);
    let s = t.open().0;
    c.variables[0].secret = false;
    s.save_collection(&c).unwrap();
    assert!(t.read("collections/api/collection.yaml").contains("HUSH-new"), "unmarked values are written");
    assert_eq!(t.open().1.collections[0], c);
    let s = t.open().0;
    c.variables[1].value.clear();
    c.variables[1].initial.clear();
    s.save_collection(&c).unwrap();
    assert_eq!(t.open().1.collections[0], c);

    // Delete and restore; move the folder.
    let s = t.open().0;
    s.delete_collection(&c.id).unwrap();
    s.delete_environment(&env.id).unwrap();
    no_plaintext(&t.path("trash"), "HUSH-col2", "");
    no_plaintext(&t.path("trash"), "HUSH-req", "");
    s.restore(&c.id).unwrap();
    s.restore(&env.id).unwrap();
    let moved = Temp::new();
    std::fs::rename(&t.0, &moved.0).unwrap();
    let w = moved.open().1;
    assert_eq!((&w.collections[0], &w.environments[0]), (&c, &env));
}

#[test] fn a_missing_secret_store_gives_empty_values_and_is_not_wiped() {
    let t = Temp::new();
    let (s, _) = t.open();
    let (_, env, _) = secretive();
    s.save_environment(&env).unwrap();
    let meta = t.read("workspace.json");
    // As on another computer: nothing is known under this id.
    t.write("workspace.json", "{\"id\":\"elsewhere\",\"format\":2}");
    let (s, mut w) = t.open();
    assert_eq!((w.environments[0].variables[0].value.as_str(), s.problems().len()), ("", 0));
    w.environments[0].color = "#111111".into();
    s.save_environment(&w.environments[0]).unwrap();
    t.write("workspace.json", &meta);
    assert_eq!(t.open().1.environments[0].variables[0].value, "HUSH-env");
}

struct FakeKeychain(parking_lot::Mutex<Option<String>>, bool);
impl secrets::Keychain for FakeKeychain {
    fn get(&self) -> anyhow::Result<Option<String>> { anyhow::ensure!(!self.1, "locked"); Ok(self.0.lock().clone()) }
    fn set(&self, v: &str) -> anyhow::Result<()> { anyhow::ensure!(!self.1, "locked"); *self.0.lock() = Some(v.into()); Ok(()) }
}

#[test] fn the_key_lives_in_the_keychain_or_a_private_file() {
    let t = Temp::new();
    let file = t.path("key");
    let good = FakeKeychain(Default::default(), false);
    assert_eq!(secrets::resolve_keys(Some(&good), &file).unwrap().status, secrets::Status::Keychain);
    assert!(good.0.lock().is_some() && !file.exists());
    let broken = FakeKeychain(Default::default(), true);
    assert_eq!(secrets::resolve_keys(Some(&broken), &file).unwrap().status, secrets::Status::KeyFile);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    // Once the file is in use it stays, so that what it sealed can be read.
    let empty = FakeKeychain(Default::default(), false);
    assert_eq!(secrets::resolve_keys(Some(&empty), &file).unwrap().status, secrets::Status::KeyFile);
    t.write("key", "garbage");
    assert!(secrets::resolve_keys(None, &file).is_err());
}

fn old_workspace(t: &Temp) -> (Collection, Environment) {
    let (mut c, env, globals) = secretive();
    c.items.push(req("second"));
    let json = |v: serde_json::Value| serde_json::to_string_pretty(&v).unwrap();
    t.write(&format!("collections/{}.json", c.id), &json(serde_json::to_value(&c).unwrap()));
    t.write(&format!("environments/{}.json", env.id), &json(serde_json::to_value(&env).unwrap()));
    t.write("globals.json", &json(serde_json::to_value(&globals).unwrap()));
    t.write(&format!("versions/{}/100.json", c.id), &json(serde_json::json!({"label": "old", "collection": c})));
    t.write("trash/gone.json", &json(serde_json::json!({"id": "gone", "name": "Gone", "kind": "collection", "deleted_ms": 1, "data": Collection { id: "gone".into(), variables: vec![secret("t", "HUSH-trash")], ..Default::default() }})));
    t.write("collections/bad.json", "{oops");
    (c, env)
}

#[test] fn migration_moves_the_old_layout_and_keeps_originals() {
    let t = Temp::new();
    let (c, env) = old_workspace(&t);
    let original = t.read(&format!("collections/{}.json", c.id));
    let (s, w) = t.open();
    assert_eq!((w.collections.len(), &w.collections[0], &w.environments), (1, &c, &vec![env.clone()]));
    assert_eq!(w.globals, secretive().2);
    assert_eq!(s.problems().len(), 1);
    assert_eq!(t.read("collections/bad.json"), "{oops");
    assert!(!t.path(&format!("collections/{}.json", c.id)).exists());
    let backups = tree(&t.path("backup"));
    assert!(backups.iter().any(|(p, d)| p.ends_with(&format!("collections/{}.json", c.id)) && d == original.as_bytes()));
    assert_eq!(backups.len(), 5, "{:?}", backups.keys().collect::<Vec<_>>());
    no_plaintext(&t.0, "HUSH", "backup");
    // Old versions and trash still work.
    assert_eq!(s.load_version(&s.versions(&c.id)[0]).unwrap().variables[0].value, "HUSH-col");
    s.restore("gone").unwrap();
    assert!(t.open().1.collections.iter().any(|x| x.id == "gone" && x.variables[0].value == "HUSH-trash"));
    let again = tree(&t.0);
    t.open();
    assert_eq!(tree(&t.0), again, "running again changes nothing");
}

#[test] fn interrupted_migration_finishes_without_loss() {
    let t = Temp::new();
    let (mut c, env) = old_workspace(&t);
    // Stopped while building: half a folder in the staging area, originals in place.
    t.write(".migrating/x/collections/api/collection.yaml", "id: ha");
    // Stopped between placing the new folder and moving the original away, then edited.
    let (s, _) = t.open();
    c.name = "Edited since".into();
    s.save_collection(&c).unwrap();
    let mut stale = c.clone();
    stale.name = "API".into();
    t.write(&format!("collections/{}.json", c.id), &serde_json::to_string(&stale).unwrap());
    t.write(&format!("environments/{}.json", env.id), &serde_json::to_string(&env).unwrap());
    let w = t.open().1;
    assert_eq!((w.collections.len(), w.environments.len()), (1, 1));
    assert_eq!(w.collections[0], c);
    assert!(!t.path(".migrating").exists());
    assert!(!t.path(&format!("collections/{}.json", c.id)).exists());
}

#[test] fn dotenv_and_gitignore() {
    let parsed = parse_env("# c\nexport A=1\nB = two # note\nC=a#b\nD=\"q # \\\"x\\\" \\n\"  # c\nE='$(rm -rf /) ${A}'\nF=\"line1\r\nline2\"\nG=\nH=\"open\nI=3\nbad key=1\nnoequals\n");
    let want = [("A", "1"), ("B", "two"), ("C", "a#b"), ("D", "q # \"x\" \n"), ("E", "$(rm -rf /) ${A}"), ("F", "line1\nline2"), ("G", ""), ("I", "3")];
    assert_eq!(parsed.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect::<Vec<_>>(), want);

    let t = Temp::new();
    t.write(".gitignore", "mine\n/.env\nnode_modules");
    t.write(".env", "A=root\nB=root\n");
    let (s, _) = t.open();
    let c = coll("API", vec![]);
    s.save_collection(&c).unwrap();
    t.write("collections/api/.env", "B=own\n");
    let (s, w) = t.open();
    assert_eq!(w.dotenv["B"], "root");
    assert_eq!((w.collection_dotenv[&c.id]["A"].as_str(), w.collection_dotenv[&c.id]["B"].as_str()), ("root", "own"));
    let ignore = t.read(".gitignore");
    assert!(ignore.starts_with("mine\n/.env\nnode_modules\n"));
    assert_eq!(ignore.lines().filter(|l| l.contains(".env")).count(), 1);
    for rule in ["/cookies.json", "/history.jsonl", "/ui_state.json", "/trash/", "/versions/", "/backup/"] { assert!(ignore.contains(rule), "{rule}"); }
    t.write("collections/api/.env", "B=changed\n");
    assert_eq!(s.external_changes().len(), 1);
}

#[test] fn watch_reports_others_but_not_own_writes() {
    let t = Temp::new();
    let (s, _) = t.open();
    let mut c = coll("API", vec![req("a")]);
    s.save_collection(&c).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let watch = s.watch(move |changes| { let _ = tx.send(changes); }).unwrap();
    let quiet = std::time::Duration::from_millis(900);
    c.items.push(req("b"));
    s.save_collection(&c).unwrap();
    t.write("history.jsonl", "x\n");
    t.write("ui_state.json", "{}");
    t.write(".git/index", "x");
    t.write("collections/api/.x.tmp", "x");
    assert!(rx.recv_timeout(quiet).is_err());
    t.write("collections/api/c.yaml", "id: c\nname: C\n");
    let changes = rx.recv_timeout(std::time::Duration::from_secs(10)).expect("no notification");
    assert_eq!(changes.iter().map(|c| (slashed(&c.path), c.kind)).collect::<Vec<_>>(), [("collections/api/c.yaml".to_owned(), ChangeKind::Added)]);
    drop(watch);
}

#[test] fn backup_restore_and_rename() {
    let t = Temp::new();
    let (s, _) = t.open();
    let (c, env, _) = secretive();
    s.save_collection(&c).unwrap();
    s.save_environment(&env).unwrap();
    t.write(".env", "PRIVATE=HUSH-dotenv");
    t.write("collections/api/README.md", "hi");
    t.write(".git/config", "x");

    let safe = s.backup_zip(false).unwrap();
    let full = s.backup_zip(true).unwrap();
    let into = Temp::new();
    Store::restore_zip(&safe, &into.0).unwrap();
    assert!(!into.path(".env").exists() && !into.path(".git").exists());
    let w = into.open().1;
    assert_eq!(w.collections[0].variables[0].value, "");
    assert_eq!(into.read("collections/api/README.md"), "hi");
    no_plaintext(&into.0, "HUSH", "");
    let whole = Temp::new();
    Store::restore_zip(&full, &whole.0).unwrap();
    let w = whole.open().1;
    assert_eq!((&w.collections[0], &w.environments[0]), (&c, &env));
    assert_eq!(w.dotenv["PRIVATE"], "HUSH-dotenv");
    no_plaintext(&whole.0, "HUSH-col", "");
    assert!(Store::restore_zip(&safe, &whole.0).is_err(), "never into a used folder");

    for bad in ["../evil", "/abs", "a/../../b", "C:/x", "a\\b", ".git/hooks/post-checkout", "x/.GIT /config"] {
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        z.start_file("workspace.json", zip::write::SimpleFileOptions::default()).unwrap();
        z.start_file(bad, zip::write::SimpleFileOptions::default()).unwrap();
        let dest = Temp::new();
        assert!(Store::restore_zip(&z.finish().unwrap().into_inner(), &dest.0).is_err(), "{bad}");
        assert!(!dest.0.exists());
    }
    assert!(Store::restore_zip(b"not a zip", &Temp::new().0).is_err());

    let name = format!("pk-renamed-{}", uuid::Uuid::new_v4().simple());
    assert!(s.rename_workspace("a/b").is_err() && s.rename_workspace("").is_err());
    let renamed = s.rename_workspace(&name).unwrap();
    let guard = Temp(renamed.root.clone());
    assert!(!t.0.exists());
    assert_eq!(guard.open().1.collections[0], c);
}

#[test] fn two_thousand_requests_open_quickly_and_one_change_writes_one_file() {
    let t = Temp::new();
    let (s, _) = t.open();
    let folders = (0..40).map(|f| folder(&format!("folder {f}"), (0..50).map(|r| req(&format!("request {r}"))).collect())).collect();
    let mut c = coll("Big", folders);
    s.save_collection(&c).unwrap();
    let start = std::time::Instant::now();
    let (s, w) = t.open();
    let opened = start.elapsed();
    assert_eq!(w.collections[0], c);
    let before = tree(&t.0);
    if let Item::Folder(f) = &c.items[7] { let id = f.items[7].id().to_owned(); request_mut(&mut c, &id).method = "POST".into(); }
    let start = std::time::Instant::now();
    s.save_collection(&c).unwrap();
    let saved = start.elapsed();
    assert_eq!(tree(&t.0).iter().filter(|(k, v)| before.get(*k) != Some(*v)).count(), 1);
    let start = std::time::Instant::now();
    assert!(s.external_changes().is_empty());
    println!("2000 requests: open {opened:?}, save one {saved:?}, poll {:?}", start.elapsed());
    // Generous: unoptimised build on a busy machine.
    assert!(opened.as_secs() < 5 && saved.as_secs() < 3);
}

/// Run in child processes by the test below; does nothing otherwise.
#[test] fn concurrent_open_child() {
    let Some(root) = std::env::var_os("PK_CONCURRENT_ROOT") else { return };
    let root = PathBuf::from(root);
    let start = std::time::Instant::now();
    while !root.join("go").exists() && start.elapsed().as_secs() < 20 { std::thread::sleep(std::time::Duration::from_millis(2)); }
    let (_, w) = Store::open(&root).unwrap();
    assert_eq!((w.collections.len(), w.environments.len()), (6, 1));
}

#[test] fn many_threads_and_processes_migrate_once() {
    let t = Temp::new();
    let (first, env) = old_workspace(&t);
    std::fs::remove_file(t.path("collections/bad.json")).unwrap();
    for i in 0..5 {
        let c = coll(&format!("API {}", i % 2), (0..30).map(|r| req(&format!("r{r}"))).collect());
        t.write(&format!("collections/{}.json", c.id), &serde_json::to_string(&c).unwrap());
    }
    let children: Vec<std::process::Child> = (0..4).map(|_| {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "store::tests::concurrent_open_child", "--nocapture"])
            .env("PK_CONCURRENT_ROOT", &t.0).env("PACKET_HOME", Store::app_dir()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap()
    }).collect();
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                while !t.path("go").exists() { std::thread::yield_now(); }
                let (_, w) = t.open();
                assert_eq!((w.collections.len(), w.environments.len()), (6, 1));
            });
        }
        t.write("go", "");
    });
    for c in children {
        let out = c.wait_with_output().unwrap();
        assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(String::from_utf8_lossy(&out.stdout).contains("1 passed"));
    }
    let (s, w) = t.open();
    assert_eq!(s.problems(), vec![]);
    assert_eq!(std::fs::read_dir(t.path("collections")).unwrap().count(), 6);
    assert_eq!(std::fs::read_dir(t.path("environments")).unwrap().count(), 1);
    assert_eq!(w.collections.iter().find(|c| c.id == first.id), Some(&first));
    assert_eq!(w.environments, vec![env]);
    let originals = tree(&t.path("backup")).into_keys().filter(|p| p.contains("/collections/")).count();
    assert_eq!(originals, 6);
}

#[test] fn read_only_reads_both_layouts_and_writes_nothing() {
    let t = Temp::new();
    let (c, env) = old_workspace(&t);
    let before = tree(&t.0);
    let (s, w) = Store::open_read_only(&t.0).unwrap();
    assert_eq!((&w.collections[0], &w.environments[0]), (&c, &env));
    assert_eq!(w.globals, secretive().2);
    assert_eq!(s.problems().len(), 1, "the damaged file");
    assert_eq!(tree(&t.0), before);
    assert!(!t.path("environments").join("dev.yaml").exists() && !t.path(".gitignore").exists());
    // The same after migrating: secrets come back, nothing is touched.
    t.open();
    std::fs::remove_file(t.path(".packet-lock")).unwrap();
    t.write("cookies.json", "{damaged");
    let before = tree(&t.0);
    let (s, w) = Store::open_read_only(&t.0).unwrap();
    assert_eq!((&w.collections[0], &w.environments[0], &w.globals), (&c, &env, &secretive().2));
    assert!(s.problems().iter().any(|p| p.path == Path::new("cookies.json")));
    assert_eq!(tree(&t.0), before);
    assert!(Store::open_read_only(t.path("absent")).is_err() && !t.path("absent").exists());
}

#[test] fn migration_can_be_undone() {
    let t = Temp::new();
    let (c, env) = old_workspace(&t);
    let original = tree(&t.0);
    assert!(Store::undo_migration(&t.0).is_err(), "nothing to undo yet");
    let (s, _) = t.open();
    let mut edited = c.clone();
    edited.docs = "after".into();
    s.save_collection(&edited).unwrap();
    let newer = coll("Newer", vec![]);
    s.save_collection(&newer).unwrap();
    // As the duplicate copies left by two unlocked migrations.
    t.write("collections/api-2/collection.yaml", &t.read("collections/api/collection.yaml"));

    let done = Store::undo_migration(&t.0).unwrap();
    assert!(!done.restored.is_empty() && !done.moved_aside.is_empty());
    let now = tree(&t.0);
    for (path, data) in &original {
        if path != "workspace.json" && !path.starts_with(".migrating") { assert_eq!(now.get(path), Some(data), "{path}"); }
    }
    assert!(!t.path("collections/api").exists() && !t.path("collections/api-2").exists() && !t.path("environments/dev.yaml").exists());
    assert!(t.path("collections/newer/collection.yaml").is_file(), "made after migrating: left alone");
    assert!(now.iter().any(|(p, d)| p.starts_with("backup/undone-") && p.ends_with("api/collection.yaml") && String::from_utf8_lossy(d).contains("after")));
    // Opening again migrates again.
    let w = t.open().1;
    assert_eq!(w.collections.len(), 2);
    assert_eq!((w.collections.iter().find(|x| x.id == c.id), &w.environments[0]), (Some(&c), &env));
    no_plaintext(&t.0, "HUSH", "backup");
}

mod review;

#[test]
fn test_programs_never_use_the_real_home() {
    for (path, test) in [("/r/target/debug/deps/packet-0123456789abcdef", true), ("/r/target/debug/build/packet/9f/out/git-4afa4d51bb8aeee1", true), ("/r/target/debug/packet", false), ("/Applications/Packet.app/Contents/MacOS/packet", false), ("/home/a/packet-0123456789abcdef", false)] {
        assert_eq!(is_test_program(Path::new(path)), test, "{path}");
    }
    assert!(is_test_program(&std::env::current_exe().unwrap()), "cargo changed where test programs live");
    assert!(own_home().is_some());
}
