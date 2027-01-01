# Packet: a fast, offline API client. The Postman, Insomnia and Bruno alternative built in Rust

**Test REST, GraphQL, gRPC, WebSocket, MQTT and more from one native desktop app. No account. No cloud. No telemetry. No run limits.**

![Packet API client: sending a REST request in dark mode](docs/images/hero.png)

Packet is a local-first API client and API testing tool for developers who want their requests, tests and secrets to stay on their own machine. It is a native Rust app, not a browser in a window: about 32 MB, with nothing to sign in to.

[Features](#features) · [Quick start](#quick-start) · [Import your collections](#switching-from-postman-insomnia-or-bruno) · [Command line](#api-testing-from-the-command-line) · [FAQ](#faq)

## Why Packet?

- 🔒 **Private by design.** Collections are plain JSON files on your disk. Packet talks only to the servers you point it at.
- 🚫 **No login, no paywall.** Collection runs, load tests, mock servers and monitors are unlimited, because they run on your machine.
- ⚡ **Native and light.** Rust from the HTTP engine to the interface. No Electron.
- 🧰 **One tool, many protocols.** HTTP, GraphQL, gRPC, WebSocket, Socket.IO, SSE, MQTT, Kafka, MCP and AI model requests.
- 🧪 **Your scripts still work.** The familiar `pm.*` API, `pm.test`, `pm.expect` and collection v2.1 import and export.
- 🌿 **Git-friendly.** Version, diff and commit your API collections like code.

## Quick start

Installers for macOS, Windows and Linux appear on the [releases page](https://github.com/NgDotNet/packet/releases) once a version is published.

To build from source you need a recent stable [Rust toolchain](https://rustup.rs). On Linux, also install `pkg-config` and `libfontconfig1-dev`.

```sh
cargo run --release -p packet                  # desktop app
cargo run --release -p packet-cli -- --help    # command line
```

Built and tested on macOS (Apple Silicon). The code is meant to be cross-platform, but Windows and Linux builds have not been tested yet.

## Features

### API requests and authentication
- HTTP/1.1 and HTTP/2, every body type, cookies, proxies, client certificates and a real DNS / TCP / TLS / download timing breakdown
- OAuth 2.0 (with PKCE and auto-refresh), OAuth 1.0, JWT, AWS Signature v4, Digest, NTLM, Hawk, Akamai EdgeGrid, ASAP, API key, Basic and Bearer
- Environments, globals, nested variables and 117 dynamic values such as `{{$guid}}`
- Code snippets for 34 targets, including cURL, Python, JavaScript, Go, Java, C#, PHP, Ruby, Rust and Swift

### GraphQL client and schema explorer
Fetch the schema, tick the fields you want and let Packet write the query. Subscriptions included.

![GraphQL client with schema explorer and query builder](docs/images/graphql.png)

### Collection runner and automated API testing
Data-driven runs from CSV or JSON, JavaScript tests, run history, and JSON, JUnit, HTML or CSV reports.

![API collection runner with test results](docs/images/runner.png)

### API load testing
Fixed, ramp-up, spike and peak profiles, with live p90 / p95 / p99 charts and pass criteria.

![API load testing with live response time charts](docs/images/performance.png)

### Local mock server
Serve saved examples on localhost, then add latency, rate limits, random failures or stateful CRUD.

![Local API mock server with request log](docs/images/mocks.png)

### AI assistant, with your own key
Writes tests, explains responses and edits requests. It asks before it sends or changes anything, and it masks known secrets and credential-like values first.

![AI assistant proposing API tests for approval](docs/images/assistant.png)

### And also
- **OpenAPI:** edit specs, lint them, generate collections, detect drift
- **Encrypted vault:** AES-256-GCM secrets, limited to the hosts you allow
- **MCP:** test MCP servers, or expose your collections as MCP tools
- **Monitors:** scheduled runs with failure alerts while the app is open
- **Capture proxy and webhook listener**
- **SQL over CSV, JSON, Excel and SQLite**
- **Secret scanner, API docs export, Git panel and 11 colour themes**

## Switching from Postman, Insomnia or Bruno

| Coming from | How to bring your work over |
|---|---|
| **Postman** | Export a collection (v1, v2.0 or v2.1), environment or data dump, then drop it on **Import** |
| **Insomnia** | Export as HAR or OpenAPI, then import. There is no direct Insomnia import yet |
| **Bruno** | Export as a Postman collection, then import. `.bru` files are not read directly yet |
| **Anything else** | cURL, OpenAPI 3 / Swagger 2, HAR, GraphQL SDL, WSDL, RAML, `.proto` and `.http` files |

You can leave just as easily: export to collection v2.1 or OpenAPI at any time.

## API testing from the command line

`packet-cli` runs the same engine in your terminal or CI. It exits with code 1 when a test fails.

```sh
packet-cli run api.json -e staging.json -r cli,junit --reporter-junit-export report.xml
packet-cli perf api.json --profile ramp-up --peak-vu 50 -d 2m --pass-if "less_than(p95,500)"
packet-cli mock api.json --port 4010
packet-cli lint openapi.yaml
```

## FAQ

**Is Packet a free Postman alternative?**
There are no paid plans, accounts or usage limits in Packet. Everything runs on your computer.

**Does it work offline?**
Yes. You only need a connection for the APIs you call and, if you use it, the AI assistant.

**Can I use my existing Postman scripts?**
Most of them. The main `pm.*` API is covered and older `postman.*` commands still run. A few libraries, such as Backbone, are not available.

**Where is my data stored?**
In your system's app-data folder as plain JSON; set `PACKET_HOME` to move it. Keep real credentials in the vault: variables marked *secret* are hidden on screen but saved as plain text.

**What is missing?**
Team workspaces, a visual flow builder, a built-in terminal and auto-update. HTML previews open in your browser. Kafka, Postgres and MySQL support is written but has not been tested against real servers.

## Development

```sh
cargo test --workspace
```

To publish a version, see [Releasing Packet](docs/RELEASING.md).

| Crate | Purpose |
|---|---|
| `core` | data model, variables, storage, vault |
| `net` | HTTP engine and authentication |
| `proto` | WebSocket, Socket.IO, gRPC, MQTT, Kafka, MCP, AI |
| `script` | JavaScript sandbox |
| `convert` | import, export, code generation, docs, linting |
| `data` | file and database queries |
| `engine` | runner, load tests, mocks, monitors, assistant |
| `app`, `cli` | desktop app and command line |

---

<sub>Packet is an independent project. It is not affiliated with or endorsed by Postman, Insomnia or Bruno; those names belong to their respective owners and are used only to describe compatibility and alternatives.</sub>
