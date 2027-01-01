# Releasing Packet

1. Set the new `version` under `[workspace.package]` in `Cargo.toml`, run `cargo check` to update `Cargo.lock`, and commit both.
2. Tag that commit and push it:
   ```sh
   git tag v0.2.0
   git push origin main v0.2.0
   ```
3. The **Release** workflow tests on macOS, Windows and Linux, builds the packages and creates a **draft** release. Check the files, then publish the draft on GitHub.

The tag must match the version in `Cargo.toml`, or the workflow stops. To try the packaging without a release, run the workflow by hand from the Actions tab and download the artifacts.

| Platform | Files |
|---|---|
| macOS 11+ | universal `.dmg`; CLI as `.tar.gz` |
| Windows x64 | installer and portable `.zip`, both with the CLI |
| Linux x64 and arm64 (glibc 2.35+) | `.deb` and `.tar.gz`, both with the CLI |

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
