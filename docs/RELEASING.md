# Releasing Packet

[Release Please](https://github.com/googleapis/release-please) prepares releases from the commits on `main`.

1. Squash-merge pull requests with a [conventional title](../CONTRIBUTING.md#send-a-pull-request). Release Please opens or updates a release pull request with the next version, `Cargo.toml`, `Cargo.lock` and `CHANGELOG.md`.
2. Merge the release pull request when you want to release. This creates the tag and a draft release.
3. The **Release** workflow tests on macOS, Windows and Linux, builds the packages, uploads them and publishes the release. Do not change the version, push tags or publish the draft by hand.

If a job fails, nothing is published. For a temporary failure, re-run the failed jobs. If the code needs a fix, merge the fix, release the next version and delete the unpublished draft.

Before 1.0, `feat` and `fix` raise the patch version and breaking changes (`feat!`) raise the minor version. To choose a version, add a `Release-As: 0.2.0` line to the end of a commit message on `main`.

CI does not start by itself on the release pull request, because GitHub ignores events made with the workflow token. The tests still run before publishing. To run CI earlier, close and reopen the pull request.

Release Please needs **Settings > Actions > General > Allow GitHub Actions to create and approve pull requests**. Set the default squash commit title to the pull request title under **Settings > General**.

To try the packaging without a release, run the workflow by hand from the Actions tab and download the artifacts.

| Platform | Files |
|---|---|
| macOS 11+ | a `.dmg` each for Apple Silicon and Intel; CLI as `.tar.xz` |
| Windows x64 | installer and portable `.zip`, both with the CLI |
| Linux x64 and arm64 (glibc 2.35+) | `.deb` and `.tar.xz`, both with the CLI |

`SHA256SUMS.txt` lists the checksums.

## Signing

**macOS.** Without signing, macOS blocks the first launch; users can allow the app under System Settings > Privacy & Security. To sign and notarize, join the Apple Developer Program and add these repository secrets:

| Secret | Value |
|---|---|
| `APPLE_CERTIFICATE` | Developer ID Application certificate with its key, exported as `.p12` and base64-encoded |
| `APPLE_CERTIFICATE_PASSWORD` | password of the `.p12` |
| `APPLE_ID` | Apple account email |
| `APPLE_TEAM_ID` | team ID |
| `APPLE_APP_PASSWORD` | app-specific password of that account |

**Windows.** The installer is not signed, so SmartScreen may warn about an unknown publisher.
