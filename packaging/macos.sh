#!/usr/bin/env bash
# Builds dist/Packet-<version>-macos-<arch>.dmg and the CLI archive.
# TARGETS: space-separated Rust targets, by default this Mac's own; two of them make a universal build.
# Signs with a Developer ID and notarizes when the APPLE_* variables are set; otherwise signs ad hoc.
set -euo pipefail
cd "$(dirname "$0")/.."
export MACOSX_DEPLOYMENT_TARGET=11.0
version=$(packaging/version.sh)
host=$(uname -m)
read -ra targets <<< "${TARGETS:-${host/arm64/aarch64}-apple-darwin}"
case "${targets[*]}" in
  *" "*) arch=universal ;;
  aarch64-*) arch=apple-silicon ;;
  *) arch=intel ;;
esac
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
app=$work/dmg/Packet.app
mkdir -p dist "$app/Contents/MacOS" "$app/Contents/Resources"

for t in "${targets[@]}"; do cargo build --release --locked --target "$t" -p packet -p packet-cli; done
join() { # binary, output
  local bins=(); for t in "${targets[@]}"; do bins+=("target/$t/release/$1"); done
  lipo -create -output "$2" "${bins[@]}"
}
join packet "$app/Contents/MacOS/packet"
join packet-cli "$work/packet-cli"
cp packaging/packet.icns "$app/Contents/Resources/"
sed "s/@VERSION@/$version/g" packaging/Info.plist > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"

identity=-; flags=()
if [ -n "${APPLE_CERTIFICATE:-}" ]; then
  keychain=$work/sign.keychain-db; pass=$(uuidgen)
  security create-keychain -p "$pass" "$keychain"
  security set-keychain-settings -lut 3600 "$keychain"
  security unlock-keychain -p "$pass" "$keychain"
  base64 --decode <<< "$APPLE_CERTIFICATE" > "$work/cert.p12"
  security import "$work/cert.p12" -k "$keychain" -P "$APPLE_CERTIFICATE_PASSWORD" -T /usr/bin/codesign
  security set-key-partition-list -S apple-tool:,apple: -s -k "$pass" "$keychain" > /dev/null
  # Keep the existing search list; codesign only looks there.
  security list-keychains -d user -s "$keychain" $(security list-keychains -d user | tr -d '"')
  identity=$(security find-identity -v -p codesigning "$keychain" | awk '/Developer ID Application/ {print $2; exit}')
  [ -n "$identity" ] || { echo "APPLE_CERTIFICATE holds no Developer ID Application identity" >&2; exit 1; }
  flags=(--options runtime --timestamp)
fi
codesign --force ${flags[@]+"${flags[@]}"} -s "$identity" "$work/packet-cli"
codesign --force ${flags[@]+"${flags[@]}"} -s "$identity" "$app"
codesign --verify --strict --verbose=2 "$app"

ln -s /Applications "$work/dmg/Applications"
dmg=dist/Packet-$version-macos-$arch.dmg
hdiutil create -volname Packet -srcfolder "$work/dmg" -format ULMO -ov "$dmg"
if [ "$identity" != - ]; then
  codesign --force --timestamp -s "$identity" "$dmg"
  notary=(--apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" --password "$APPLE_APP_PASSWORD" --wait)
  xcrun notarytool submit "$dmg" "${notary[@]}"
  xcrun stapler staple "$dmg"
  ditto -c -k "$work/packet-cli" "$work/cli.zip"
  xcrun notarytool submit "$work/cli.zip" "${notary[@]}"
fi
tar -cJf "dist/packet-cli-$version-macos-$arch.tar.xz" --options xz:compression-level=9 -C "$work" packet-cli
# An Intel build only runs here on an Intel Mac or with Rosetta.
if [ "$arch" != intel ] || arch -x86_64 /usr/bin/true 2> /dev/null; then "$work/packet-cli" --help > /dev/null; fi
