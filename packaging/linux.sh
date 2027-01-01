#!/usr/bin/env bash
# Builds a .deb and a .tar.xz of the app and CLI in dist/.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(packaging/version.sh)
arch=$(uname -m); deb=$(dpkg --print-architecture)
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
cargo build --release --locked -p packet -p packet-cli
target/release/packet-cli --help > /dev/null
mkdir -p dist

root=$work/deb; tree=$work/packet-$version-linux-$arch
for r in "$root/usr" "$tree"; do
  install -Dm755 target/release/packet "$r/bin/packet"
  install -Dm755 target/release/packet-cli "$r/bin/packet-cli"
  install -Dm644 packaging/packet.desktop "$r/share/applications/dev.packet.app.desktop"
  install -Dm644 crates/app/assets/icon.png "$r/share/icons/hicolor/512x512/apps/dev.packet.app.png"
done
XZ_OPT=-9 tar -cJf "dist/packet-$version-linux-$arch.tar.xz" -C "$work" "$(basename "$tree")"

# Window-system and graphics libraries are loaded at run time, so dpkg-shlibdeps cannot see them.
mkdir -p "$root/DEBIAN"
cat > "$root/DEBIAN/control" <<EOF
Package: packet-api-client
Version: ${version/-/\~}
Architecture: $deb
Maintainer: NgDotNet <iabu94.dev@gmail.com>
Section: devel
Priority: optional
Homepage: https://github.com/NgDotNet/packet
Depends: libc6 (>= 2.35), libgcc-s1, libfontconfig1, libxkbcommon0, libxkbcommon-x11-0, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxrandr2, libwayland-client0, libwayland-egl1, libegl1, libgl1
Recommends: mesa-vulkan-drivers, xdg-desktop-portal, xdg-utils
Description: Offline API client
 Test REST, GraphQL, gRPC, WebSocket, MQTT and more from one native app.
EOF
dpkg-deb -Zxz -z9 --root-owner-group --build "$root" "dist/packet_${version}_$deb.deb"
