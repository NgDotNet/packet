# Contributing to Packet

Thanks for helping. Bug reports, ideas and pull requests are all welcome.

## Report a bug or suggest a feature

Open an [issue](https://github.com/NgDotNet/packet/issues). For a bug, include:

- your operating system and Packet version
- the steps that cause it, and what you expected instead
- a small collection or request that shows it, if you can

Remove tokens, passwords and private URLs first. Report vulnerabilities privately instead, as described in the [security policy](SECURITY.md).

## Set up

You need a recent stable [Rust toolchain](https://rustup.rs). On Linux, also install `pkg-config` and `libfontconfig1-dev`.

```sh
cargo run -p packet              # desktop app
cargo run -p packet-cli -- --help
cargo test --workspace           # all tests
cargo test -p packet-convert     # one crate
```

Set `PACKET_HOME` to an empty folder to develop without touching your own workspaces. The README lists [what each crate does](README.md#project-layout).

To check a screen without clicking through the app, render it with demo data:

```sh
cargo run -p packet -- --screenshot out.png --demo response --theme dark --size 1300x820
```

## Send a pull request

1. For a large change, open an issue first so we can agree on the approach.
2. Branch from `main` and keep the pull request to one topic.
3. Add or update tests for changed behaviour, and run `cargo test --workspace`.
4. Match the style of the code around your change. Do not reformat whole files.
5. Include a screenshot for visible interface changes.
6. Start the pull request title with a [conventional type](https://www.conventionalcommits.org), such as `feat: add X` or `fix: correct Y`. `feat` and `fix` appear in the changelog; `docs`, `ci`, `test`, `refactor` and `chore` do not. Add `!` for a breaking change, as in `feat!: remove Z`.

CI runs the tests on macOS, Windows and Linux. Leave the version number and `CHANGELOG.md` alone: they are updated by the [release process](docs/RELEASING.md).

## Ground rules

- Packet stays local: no accounts, no telemetry, and no connections the user did not ask for.
- New dependencies add to the download size, so explain why one is needed and enable only the features you use.
- By contributing, you agree that your work is released under the [MIT license](LICENSE) and that you have the right to submit it.

Everyone taking part is expected to follow the [code of conduct](CODE_OF_CONDUCT.md).
