# guiapi (GUI wave 2) - done
- Pages: views/{apispecs,git,vault,ai,data}.rs (+ subfolders); rail section "Data" (sources + pm.require packages). Demo views: "api specs", "api specs outline", git, vault, "vault locked", ai, data, "data chart", packages.
- Shared edits: views/mod.rs (Data section, vault::tick + apispecs::tick in root), state.rs (Section::Data, data state, data::load_into + vault::load), demo.rs (arms), app Cargo.toml (serde_yaml_ng, similar).
- Headless tests: views/data/tests.rs (7, all pages, real engine + 127.0.0.1 fake AI provider). Light/dark screenshots checked.
- Open (engine, not fixed here): agent tool results send unmasked response headers/bodies, run_collection resolved URLs and errors to the AI provider.
- Untested: keychain, real AI provider, Postgres/MySQL from GUI, git pull/push against a remote, native file dialogs.
