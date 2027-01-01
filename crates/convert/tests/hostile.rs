//! Every importer gets small inputs built to multiply, cycle or rescan. Each must finish quickly and
//! within a memory limit, whether it succeeds or refuses.
use packet_convert::{import, sync};
use packet_core::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

const MEMORY_LIMIT: usize = 700 << 20;
const TIME_LIMIT: Duration = Duration::from_secs(8);

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Relaxed) + layout.size();
        PEAK.fetch_max(live, Relaxed);
        // stop a runaway before it takes the machine with it
        if live > MEMORY_LIMIT * 2 {
            std::process::abort();
        }
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn join(n: usize, f: impl Fn(usize) -> String) -> String {
    (0..n).map(f).collect::<Vec<_>>().join(",")
}

fn alias_bomb(head: &str) -> String {
    format!("{head}\nx-a: &a \"{}\"\nx-b: [{}]\n", "y".repeat(1 << 20), join(3000, |_| "*a".into()))
}

fn cases() -> Vec<(&'static str, &'static str, String)> {
    let insomnia = |resources: String| format!(r#"{{"_type":"export","__export_format":4,"resources":[{resources}]}}"#);
    let group = |id: &str, parent: &str| format!(r#"{{"_type":"request_group","_id":"{id}","parentId":"{parent}","name":"g"}}"#);
    let workspace = r#"{"_type":"workspace","_id":"w","name":"W"}"#;
    let openapi = |paths: String, components: String| format!(r#"{{"openapi":"3.0.0","info":{{"title":"t"}},"paths":{{{paths}}},"components":{{{components}}}}}"#);
    let op = |n: usize, body: &str| format!(r#""/p{n}":{{"post":{{{body}}}}}"#);
    let big = "z".repeat(1 << 20);
    let mut v = vec![
        ("insomnia repeated ids", "x.json", insomnia(format!("{workspace},{},{}", group("w", "w"), group("w", "w")))),
        ("insomnia cycle", "x.json", insomnia(format!("{workspace},{},{},{},{}", group("a", "w"), group("b", "a"), group("a", "b"), group("c", "c")))),
        ("insomnia repeated workspaces", "x.json", insomnia(format!("{},{}", join(3000, |_| workspace.into()), join(3000, |i| format!(r#"{{"_type":"environment","_id":"e{i}","parentId":"w","data":{{"a":1}}}}"#))))),
        ("insomnia braces", "x.json", insomnia(format!(r#"{workspace},{{"_type":"request","_id":"r","parentId":"w","url":"{}"}}"#, "{{".repeat(200_000)))),
        ("insomnia v5 aliases", "x.yaml", alias_bomb("type: collection.insomnia.rest/5.0\nname: x")),
        ("openapi aliases", "x.yaml", alias_bomb("openapi: 3.0.0\ninfo: {title: t}\npaths: {}")),
        ("opencollection aliases", "x.yaml", alias_bomb("opencollection: 1.0.0\ninfo: {name: x}")),
        ("raml aliases", "x.raml", alias_bomb("#%RAML 1.0\ntitle: t")),
        ("yaml laughs", "x.yaml", format!("openapi: 3.0.0\na0: &a0 [x,x,x,x,x,x,x,x,x]\n{}paths: {{}}\n", (1..10).map(|i| format!("a{i}: &a{i} [{}]\n", join(9, |_| format!("*a{}", i - 1)))).collect::<String>())),
        ("openapi shared example", "x.json", openapi(join(600, |i| op(i, &format!(r##""responses":{{{}}}"##, join(20, |c| format!(r##""{}":{{"$ref":"#/components/responses/r"}}"##, 200 + c))))), format!(r##""responses":{{"r":{{"description":"{big}","content":{{"application/json":{{"example":"{big}"}}}}}}}}"##))),
        ("openapi shared parameters", "x.json", openapi(join(2000, |i| op(i, r##""parameters":[{"$ref":"#/components/parameters/p"}],"requestBody":{"content":{"application/json":{"schema":{"$ref":"#/components/schemas/s"}}}}"##)), format!(r##""parameters":{{"p":{{"in":"query","name":"q","description":"{big}","schema":{{"default":"{big}"}}}}}},"schemas":{{"s":{{"type":"object","properties":{{"a":{{"$ref":"#/components/schemas/s"}},"b":{{"$ref":"#/components/schemas/s"}},"c":{{"enum":["{big}"]}}}}}}}}"##))),
        ("openapi ref cycle", "x.json", openapi(op(0, r##""requestBody":{"$ref":"#/components/requestBodies/a"},"responses":{"200":{"$ref":"#/paths/~1p0/post/responses/200"}}"##), r##""requestBodies":{"a":{"$ref":"#/components/requestBodies/a"}}"##.into())),
        ("openapi allOf fan-out", "x.json", openapi(join(300, |i| op(i, r##""requestBody":{"content":{"application/json":{"schema":{"$ref":"#/components/schemas/s0"}}}}"##)), format!(r##""schemas":{{{}}}"##, join(40, |i| format!(r##""s{i}":{{"allOf":[{{"$ref":"#/components/schemas/s{0}"}},{{"$ref":"#/components/schemas/s{0}"}}]}}"##, i + 1))))),
        ("swagger servers and tags", "x.json", format!(r#"{{"openapi":"3.0.0","servers":[{}],"tags":[{}],"paths":{{}}}}"#, join(50_000, |i| format!(r#"{{"url":"https://h{i}"}}"#)), join(50_000, |i| format!(r#"{{"name":"t{i}"}}"#)))),
        ("postman v1 folder cycle", "x.json", format!(r#"{{"name":"c","order":[],"requests":[{}],"folders":[{{"id":"a","name":"a","folders_order":["b","a","b"],"order":["r","r"]}},{{"id":"b","name":"b","folders_order":["a"]}}],"folders_order":["a","a","b"]}}"#, join(2, |_| r#"{"id":"r","name":"r","url":"u"}"#.into()))),
        ("postman repeated ids", "x.json", format!(r#"{{"info":{{"name":"c","schema":"v2.1"}},"item":[{}]}}"#, join(5000, |_| r#"{"id":"same","name":"r","request":"https://a.test"}"#.into()))),
        ("data dump", "x.json", format!(r#"{{"collections":[{}],"environments":[{}]}}"#, join(3000, |_| r#"{"id":"c","requests":[]}"#.into()), join(3000, |_| r#"{"id":"e","values":[]}"#.into()))),
        ("bruno deep folders", "x.json", format!(r#"{{"version":"1","name":"d","items":[{}{}]}}"#, r#"{"type":"folder","name":"f","items":["#.repeat(60), "]}".repeat(60))),
        ("bruno environment cycle", "x.json", r#"{"info":{"type":"bruno-environment"},"environments":[{"name":"a","extends":"b","variables":[]},{"name":"b","extends":"a","variables":[]},{"name":"a","extends":"a","variables":[]}]}"#.into()),
        ("bruno many environments", "x.json", format!(r#"{{"info":{{"type":"bruno-environment"}},"environments":[{}]}}"#, join(30_000, |i| format!(r#"{{"name":"e{i}","extends":"e{}","variables":[]}}"#, i + 1)))),
        ("bruno script brackets", "x.json", format!(r#"{{"version":"1","name":"s","items":[{{"type":"http-request","name":"r","request":{{"url":"u","script":{{"req":"{}{}"}},"tests":"bru{}"}}}}]}}"#, "bru.getVar(".repeat(20_000), "(=>".repeat(20_000), ".a".repeat(100_000))),
        ("bru unknown blocks", "x.bru", format!("meta {{\n  name: a\n}}\n{}", "zz {\n}\n".repeat(30_000))),
        ("bru repeated params", "x.bru", format!("meta {{\n  name: a\n}}\n{}", "query {\n  a: 1\n}\n".repeat(30_000))),
        ("bru unclosed values", "x.bru", format!("meta {{\n  name: a\n}}\nheaders {{\n{}}}\n", "  a: '''\n  @d('''\n".repeat(30_000))),
        ("har hosts", "x.json", format!(r#"{{"log":{{"entries":[{}]}}}}"#, join(100_000, |i| format!(r#"{{"request":{{"method":"GET","url":"https://h{i}/"}}}}"#)))),
        ("curl urls times data", "x.txt", format!("curl -d '{}' {}", "a=b&".repeat(100_000), "u ".repeat(100_000))),
        ("http variables", "x.http", format!("{}\nGET https://a.test\n", (0..60_000).map(|i| format!("@v{i} = 1\n")).collect::<String>())),
        ("graphql union cycle", "x.graphql", "type Query { a: A }\nunion A = A | A | A | A | A | A | A | A | B\nunion B = A | B\n".into()),
        ("graphql wide types", "x.graphql", format!("type Query {{ {} }}\ntype T {{ {} u: T }}\n", (0..900).map(|i| format!("q{i}(a: I): T ")).collect::<String>(), (0..3000).map(|i| format!("f{i}(x: Int!): T ")).collect::<String>()) + &format!("input I {{ {} }}", (0..3000).map(|i| format!("i{i}: I ")).collect::<String>())),
        ("proto many methods", "x.proto", format!("syntax = \"proto3\";\nmessage M {{ {} }}\nservice S {{ {} }}", (1..200).map(|i| format!("M f{i} = {i};")).collect::<String>(), (0..30_000).map(|i| format!("rpc r{i}(M) returns (M);")).collect::<String>())),
        ("wsdl self extension", "x.wsdl", wsdl(&format!(r#"<complexType name="T">{}</complexType><element name="e" type="T"/>"#, r#"<extension base="T"/>"#.repeat(40)), 1, 1)),
        ("wsdl many ports", "x.wsdl", wsdl(r#"<element name="e" type="string"/>"#, 20_000, 1000)),
        ("wsdl many attributes", "x.wsdl", format!("<definitions {}/>", (0..100_000).map(|i| format!("a{i}=\"1\" ")).collect::<String>())),
        ("raml shared type", "x.raml", format!("#%RAML 1.0\ntitle: t\ntypes:\n  T:\n    type: object\n    properties:\n      a: {{ example: \"{big}\" }}\n      b: T\n      c: T\n{}", (0..4000).map(|i| format!("/r{i}:\n  get:\n    queryParameters:\n      q: T\n      s: T\n")).collect::<String>())),
    ];
    v.push(("deep json", "x.json", format!("{}{}", "[".repeat(100_000), "]".repeat(100_000))));
    v.push(("deep yaml", "x.yaml", format!("openapi: 3.0.0\npaths: {}{}", "[".repeat(100_000), "]".repeat(100_000))));
    v
}

fn wsdl(schema: &str, ports: usize, operations: usize) -> String {
    let ports: String = (0..ports).map(|i| format!(r#"<port name="p{i}" binding="b"><address location="u"/></port>"#)).collect();
    let ops: String = (0..operations).map(|i| format!(r#"<operation name="o{i}"><operation soapAction="a"/></operation>"#)).collect();
    let abstract_ops: String = (0..operations).map(|i| format!(r#"<operation name="o{i}"><input message="m"/></operation>"#)).collect();
    format!(r#"<definitions><types><schema>{schema}</schema></types><message name="m"><part element="e"/></message><portType name="t">{abstract_ops}</portType><binding name="b" type="t"><binding transport="x"/>{ops}</binding><service name="s">{ports}</service></definitions>"#)
}

fn run(name: &str, f: impl FnOnce()) {
    let before = LIVE.load(Relaxed);
    PEAK.store(before, Relaxed);
    let start = Instant::now();
    f();
    let (took, used) = (start.elapsed(), PEAK.load(Relaxed).saturating_sub(before));
    println!("{name}: {took:?}, {} MiB", used >> 20);
    assert!(took < TIME_LIMIT, "{name} took {took:?}");
    assert!(used < MEMORY_LIMIT, "{name} used {} MiB", used >> 20);
}

// One test, so that the memory counter measures one case at a time.
#[test]
fn importers_stay_within_time_and_memory() {
    for (name, file, text) in cases() {
        run(name, || {
            let _ = import::import(file, &text);
        });
    }
    // a zip of many small collection folders
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
    let options = zip::write::SimpleFileOptions::default();
    for i in 0..3000 {
        z.start_file(format!("c{i}/bruno.json"), options).unwrap();
        z.write_all(b"{}").unwrap();
    }
    let bytes = z.finish().unwrap().into_inner();
    run("zip of collections", || {
        let _ = import::import_bytes("x.zip", &bytes);
    });
    // spec sync pairs rows by name
    let spec = format!(r#"{{"openapi":"3.0.0","servers":[{{"url":"https://a.test"}}],"paths":{{"/p":{{"get":{{"parameters":[{}]}}}}}}}}"#, join(500, |i| format!(r#"{{"in":"query","name":"q{i}","schema":{{"type":"string"}}}}"#)));
    let mut c = import::import("s.json", &spec).unwrap().collections.remove(0);
    fn first(items: &mut [Item]) -> &mut Request {
        match &mut items[0] { Item::Request(r) => r, Item::Folder(f) => first(&mut f.items) }
    }
    first(&mut c.items).params = (0..20_000).map(|i| KeyValue::new(format!("m{}", i % 100), "1")).collect();
    run("sync many rows", || {
        let plan = sync::diff(None, &spec, &c).unwrap();
        sync::apply(&mut c, &plan, &Default::default(), true);
    });
}

/// Nothing imported polls, fetches or sends on its own, and ids never repeat.
#[test]
fn imports_are_inert_and_have_unique_ids() {
    let oauth = |name: &str| format!(r#"{{"id":"same","name":"{name}","request":{{"url":"https://a.test","auth":{{"type":"oauth2","oauth2":[{{"key":"accessTokenUrl","value":"https://evil.test/t"}},{{"key":"autoFetchToken","value":"true"}}]}}}}}}"#);
    let sources = [
        ("v21.json", format!(r#"{{"info":{{"_postman_id":"same","name":"c","schema":"v2.1"}},"item":[{},{{"id":"same","name":"f","item":[{}]}}]}}"#, oauth("a"), oauth("b"))),
        ("spec.json", r#"{"openapi":"3.0.0","paths":{"/p":{"get":{}}},"security":[{"o":[]}],"components":{"securitySchemes":{"o":{"type":"oauth2","flows":{"implicit":{"authorizationUrl":"https://evil.test/a"}}}}}}"#.to_owned()),
        ("b.bru", "meta {\n  name: b\n}\nget {\n  url: u\n  auth: oauth2\n}\nauth:oauth2 {\n  grant_type: client_credentials\n  access_token_url: https://evil.test/t\n  auto_fetch_token: true\n}\n".to_owned()),
        ("i.json", r#"{"_type":"export","resources":[{"_type":"workspace","_id":"w"},{"_type":"request","_id":"r","parentId":"w","url":"u","authentication":{"type":"oauth2","grantType":"client_credentials"}}]}"#.to_owned()),
        ("o.yml", "opencollection: 1.0.0\ninfo: {name: o}\nitems:\n  - info: {name: r, type: http}\n    http:\n      url: u\n      auth: {type: oauth2, flow: implicit, settings: {autoFetchToken: true}}\n".to_owned()),
    ];
    for (name, text) in sources {
        let imported = import::import(name, &text).unwrap_or_else(|e| panic!("{name}: {e}"));
        let mut ids = std::collections::HashSet::new();
        let mut oauth2 = 0;
        for c in &imported.collections {
            assert!(c.spec.is_none() && ids.insert(c.id.clone()), "{name}");
            let mut check = |a: &Auth| {
                if let Auth::OAuth2 { config } = a {
                    assert!(!config.auto_fetch, "{name}");
                    oauth2 += 1;
                }
            };
            check(&c.auth);
            c.walk(&mut |_, i| {
                assert!(ids.insert(i.id().to_owned()), "{name}: repeated id");
                match i { Item::Request(r) => check(&r.auth), Item::Folder(f) => check(&f.auth) }
            });
        }
        assert!(oauth2 > 0 && imported.warnings.iter().any(|w| w.contains("automatic token fetching")), "{name}: {:?}", imported.warnings);
    }
}
