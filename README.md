<div align="center">

<img src="crates/app/assets/icon.png" alt="Packet icon" width="96">

# Packet

**A fast, offline API client. The Postman, Insomnia and Bruno alternative built in Rust.**

Test REST, GraphQL, gRPC, WebSocket, MQTT and more from one native desktop app.<br>
No account. No cloud. No telemetry. No run limits.

[![CI](https://github.com/NgDotNet/packet/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/NgDotNet/packet/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Platforms: macOS, Windows, Linux](https://img.shields.io/badge/platforms-macOS%20%7C%20Windows%20%7C%20Linux-lightgrey.svg)

[Install](#install) · [Features](#features) · [Switch to Packet](#switching-from-postman-insomnia-or-bruno) · [Command line](#command-line) · [FAQ](#faq) · [Contributing](#contributing)

<img src="docs/images/hero.png" alt="Packet API client: sending a REST request in dark mode" width="900">

</div>

Packet is a local-first API client and API testing tool for developers who want their requests, tests and secrets to stay on their own machine. It is a native Rust app, not a browser in a window: about 34 MB, with nothing to sign in to.

## Why Packet?

| Benefit | What it means |
|---|---|
| 🔒 **Private by design** | Collections are readable files on your disk, and secret values are encrypted outside them. Packet talks only to the servers you point it at. |
| 🚫 **No login, no paywall** | Collection runs, load tests, mock servers and monitors are unlimited, because they run on your machine. |
| ⚡ **Native and light** | Rust from the HTTP engine to the interface. No Electron. |
| 🧰 **One tool, many protocols** | HTTP, GraphQL, gRPC, WebSocket, Socket.IO, SSE, MQTT, Kafka, MCP and AI model requests. |
| 🧪 **Your scripts still work** | The familiar `pm.*` API, `pm.test`, `pm.expect` and collection v2.1 import and export. |
| 🌿 **Git-friendly** | One readable YAML file per request, so changes are easy to review and merge. |

## Install

### Download

Packages appear on the [releases page](https://github.com/NgDotNet/packet/releases) once a version is published.

| Platform | Package | Command line tool |
|---|---|---|
| **macOS 11+** | `.dmg` for Apple Silicon or Intel | separate `.tar.xz` |
| **Windows x64** | installer or portable `.zip` | included |
| **Linux x64, arm64** (glibc 2.35+) | `.deb` or `.tar.xz` | included |

> [!NOTE]
> If macOS blocks the first launch, allow Packet under **System Settings > Privacy & Security**. On Windows, SmartScreen may warn about an unknown publisher.

### Build from source

You need a recent stable [Rust toolchain](https://rustup.rs). On Linux, also install `pkg-config` and `libfontconfig1-dev`.

```sh
git clone https://github.com/NgDotNet/packet.git
cd packet
cargo run --release -p packet                  # desktop app
cargo run --release -p packet-cli -- --help    # command line
```

The test suite runs on macOS, Windows and Linux. The desktop app itself has mostly been used on macOS (Apple Silicon).

## Features

<table>
<tr>
<td width="50%" valign="top">

**GraphQL client and schema explorer**<br>
Fetch the schema, tick the fields you want and let Packet write the query. Subscriptions included.

<img src="docs/images/graphql.png" alt="GraphQL client with schema explorer and query builder">

</td>
<td width="50%" valign="top">

**Collection runner and automated API testing**<br>
Data-driven runs from CSV or JSON, JavaScript tests, run history, and JSON, JUnit, HTML or CSV reports.

<img src="docs/images/runner.png" alt="API collection runner with test results">

</td>
</tr>
<tr>
<td width="50%" valign="top">

**API load testing**<br>
Fixed, ramp-up, spike and peak profiles, with live p90 / p95 / p99 charts and pass criteria.

<img src="docs/images/performance.png" alt="API load testing with live response time charts">

</td>
<td width="50%" valign="top">

**Local mock server**<br>
Serve saved examples on localhost, then add latency, rate limits, random failures or stateful CRUD.

<img src="docs/images/mocks.png" alt="Local API mock server with request log">

</td>
</tr>
</table>

### Requests and authentication

- **HTTP/1.1 and HTTP/2** with every body type, cookies, proxies, client certificates and a real DNS / TCP / TLS / download timing breakdown
- **Authentication:** OAuth 2.0 (with PKCE and auto-refresh), OAuth 1.0, JWT, AWS Signature v4, Digest, NTLM, Hawk, Akamai EdgeGrid, ASAP, API key, Basic and Bearer
- **Variables:** workspace and collection environments with inheritance and colours, folder and request variables, `.env` files, values asked for when sending (`{{?Code}}`) and 117 dynamic values such as `{{$guid}}`
- **Checks without code:** compare status, headers, time or body values with 28 conditions, and save response values to variables
- **Response filter** with JSONPath or XPath
- **Code snippets** for 34 targets, including cURL, Python, JavaScript, Go, Java, C#, PHP, Ruby, Rust and Swift

### AI assistant, with your own key

Writes tests, explains responses and edits requests. It asks before it sends or changes anything, and it masks known secrets and credential-like values first.

<div align="center">
<img src="docs/images/assistant.png" alt="AI assistant proposing API tests for approval" width="800">
</div>

### And also

| Area | What you can do |
|---|---|
| **OpenAPI** | Edit specs, lint them, generate collections, and review and apply spec changes while keeping your edits |
| **Mock rules** | Choose a response by header, query, path or body, and see why it was chosen |
| **Encrypted vault** | AES-256-GCM secrets, limited to the hosts you allow |
| **Secret managers** | HashiCorp Vault, AWS, Azure, Google Cloud and 1Password Connect |
| **Git** | Clone, branches, stash, history, request history and merge conflicts |
| **MCP** | Test MCP servers, or expose your collections as MCP tools |
| **Monitors** | Scheduled runs with failure alerts while the app is open |
| **Traffic** | Capture proxy and webhook listener |
| **Data** | SQL over CSV, JSON, Excel and SQLite |
| **Workspace** | Secret scanner, API docs export, ZIP backup, custom shortcuts and 11 colour themes |

## Switching from Postman, Insomnia or Bruno

| Coming from | How to bring your work over |
|---|---|
| **Postman** | Export a collection (v1, v2.0 or v2.1), environment or data dump, then drop it on **Import** |
| **Insomnia** | Import a v4 (JSON) or v5 (YAML) export |
| **Bruno** | Import a collection folder (`.bru` or YAML), a ZIP or a JSON export. Common script calls are translated; the rest are listed as warnings |
| **Anything else** | cURL, OpenAPI 3 / Swagger 2, HAR, GraphQL SDL, WSDL, RAML, `.proto` and `.http` files |

You can also import from a web address or a Git repository.

You can leave just as easily: export to Postman v2.1, Bruno (JSON, folder or ZIP), OpenCollection YAML or OpenAPI at any time. Packet lists anything the chosen format cannot hold.

## Command line

`packet-cli` runs the same engine in your terminal or CI. `packet-cli run` exits with code 1 when a test fails.

```sh
# Run a collection and write a JUnit report
packet-cli run api.json -e staging.json -r cli,junit --reporter-junit-export report.xml

# Load test, and fail when p95 reaches 500 ms
packet-cli perf api.json --profile ramp-up --peak-vu 50 -d 2m --pass-if "less_than(p95,500)"

# Serve saved examples as a mock API
packet-cli mock api.json --port 4010

# Run only the smoke tests, and answer a prompt
packet-cli run api.json --tags smoke --prompt "Code=1234"

# Export to Bruno
packet-cli export api.json -f bruno -o api.bruno.json

# Lint an OpenAPI file
packet-cli lint openapi.yaml
```

Run `packet-cli --help` for every command.

## FAQ

<details>
<summary><b>Is Packet a free Postman alternative?</b></summary>

Yes. It is open source under the MIT license, with no paid plans, accounts or usage limits. Everything runs on your computer.
</details>

<details>
<summary><b>Does it work offline?</b></summary>

Yes. You only need a connection for the APIs you call and, if you use it, the AI assistant.
</details>

<details>
<summary><b>Can I use my existing Postman scripts?</b></summary>

Most of them. The main `pm.*` API is covered and older `postman.*` commands still run. A few libraries, such as Backbone, are not available.
</details>

<details>
<summary><b>Where is my data stored?</b></summary>

In your system's app-data folder, with one YAML file per request; set `PACKET_HOME` to move it. Variables marked *secret* are encrypted outside the workspace, with the key in your system keychain. Passwords and tokens typed straight into a request are saved as written, so use a secret variable or the vault for those.
</details>

<details>
<summary><b>What happens to workspaces from Packet 0.1?</b></summary>

Packet asks before converting them to one file per request. The originals are kept in the workspace's `backup` folder, and you can undo the conversion under Settings > Data or with `packet-cli convert --undo`. Older versions cannot read converted workspaces. The backup holds secret values in plain text, so delete it once you no longer need it.
</details>

<details>
<summary><b>What is missing?</b></summary>

Team workspaces, a visual flow builder, a built-in terminal and automatic installation of updates (an optional check is under Settings). HTML previews open in your browser. Kafka, Postgres, MySQL and the secret managers have not been tested against real servers.
</details>

## Project layout

| Crate | Purpose |
|---|---|
| [`app`](crates/app), [`cli`](crates/cli) | desktop app and command line |
| [`engine`](crates/engine) | runner, load tests, mocks, monitors, assistant |
| [`net`](crates/net) | HTTP engine and authentication |
| [`proto`](crates/proto) | WebSocket, Socket.IO, gRPC, MQTT, Kafka, MCP, AI |
| [`script`](crates/script) | JavaScript sandbox |
| [`convert`](crates/convert) | import, export, code generation, docs, linting |
| [`data`](crates/data) | file and database queries |
| [`core`](crates/core) | data model, variables, storage, vault |

More documentation: [protocol options](docs/PROTOCOL_OPTIONS.md) · [releasing](docs/RELEASING.md)

## Contributing

Bug reports, ideas and pull requests are welcome. Start with the [contributing guide](CONTRIBUTING.md), and please follow the [code of conduct](CODE_OF_CONDUCT.md). Report vulnerabilities privately, as described in the [security policy](SECURITY.md).

## License

Packet is released under the [MIT license](LICENSE).

---

<sub>Packet is an independent project. It is not affiliated with or endorsed by Postman, Insomnia or Bruno; those names belong to their respective owners and are used only to describe compatibility and alternatives.</sub>
