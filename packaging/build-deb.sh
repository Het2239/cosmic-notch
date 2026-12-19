#!/usr/bin/env bash
# Builds cosmic-notch_<version>_amd64.deb in target/deb/.
#
#   packaging/build-deb.sh
#   sudo apt install ./target/deb/cosmic-notch_*_amd64.deb
#
# gtk4-layer-shell isn't in Pop!_OS 24.04's repos, so the package carries
# its own copy in /usr/lib/cosmic-notch (from ~/.local, see plan.md 7.1, or
# LAYER_SHELL_LIB=/path/to/libgtk4-layer-shell.so.0).
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
ARCH=$(dpkg --print-architecture)
OUT=target/deb
ROOT="$OUT/root"
LAYER_SHELL_LIB="${LAYER_SHELL_LIB:-$HOME/.local/lib/x86_64-linux-gnu/libgtk4-layer-shell.so.0}"
[ -e "$LAYER_SHELL_LIB" ] || { echo "gtk4-layer-shell not found at $LAYER_SHELL_LIB" >&2; exit 1; }

# A separate target dir: the packaged binary finds the bundled library
# next to itself, unlike the dev build.
COSMIC_NOTCH_RPATH='$ORIGIN/../lib/cosmic-notch' CARGO_TARGET_DIR="$OUT/build" cargo build --release
BIN="$OUT/build/release/cosmic-notch"

rm -rf "$ROOT"
install -Dm755 "$BIN" "$ROOT/usr/bin/cosmic-notch"
strip --strip-unneeded "$ROOT/usr/bin/cosmic-notch"
install -Dm755 scripts/cosmic-notch-session "$ROOT/usr/bin/cosmic-notch-session"
install -Dm644 "$(readlink -f "$LAYER_SHELL_LIB")" "$ROOT/usr/lib/cosmic-notch/libgtk4-layer-shell.so.0"
install -Dm644 packaging/cosmic-notch.desktop "$ROOT/etc/xdg/autostart/cosmic-notch.desktop"
install -Dm644 packaging/org.cosmicnotch.Notch.desktop "$ROOT/usr/share/applications/org.cosmicnotch.Notch.desktop"
install -Dm644 packaging/org.cosmicnotch.Notch.svg "$ROOT/usr/share/icons/hicolor/scalable/apps/org.cosmicnotch.Notch.svg"
DOC="$ROOT/usr/share/doc/cosmic-notch"
install -Dm644 README.md "$DOC/README.md"
install -Dm644 packaging/copyright "$DOC/copyright"
install -Dm755 packaging/debian/prerm "$ROOT/DEBIAN/prerm"

# Library dependencies, as dpkg-shlibdeps finds them (the bundled
# gtk4-layer-shell is ours, not a dependency).
SHLIBS=$(cd "$OUT" && mkdir -p debian && touch debian/control &&
    dpkg-shlibdeps -O --ignore-missing-info -l"$PWD/root/usr/lib/cosmic-notch" -e root/usr/bin/cosmic-notch 2>/dev/null |
    sed -n 's/^shlibs:Depends=//p')
SIZE=$(du -sk --exclude=DEBIAN "$ROOT" | cut -f1)

cat >"$ROOT/DEBIAN/control" <<CONTROL
Package: cosmic-notch
Version: $VERSION
Architecture: $ARCH
Maintainer: Het2239 <Het2239@users.noreply.github.com>
Installed-Size: $SIZE
Depends: $SHLIBS, pulseaudio-utils
Recommends: gstreamer1.0-tools, gstreamer1.0-plugins-good, gstreamer1.0-pipewire, xdg-desktop-portal-cosmic
Section: x11
Priority: optional
Homepage: https://github.com/Het2239/cosmic-notch
Description: Dynamic Island-style notch for the COSMIC desktop
 A notch at the top of the screen that replaces COSMIC's top panel: the
 clock and status when closed; music with synced lyrics, calendar, mail,
 focus timer, clipboard shelf, app launcher, controls and a Gemini AI
 (typed or spoken) when open. Starts at login.
CONTROL

DEB="$OUT/cosmic-notch_${VERSION}_${ARCH}.deb"
dpkg-deb --build --root-owner-group -Zxz "$ROOT" "$DEB" >/dev/null
echo "$DEB ($(du -h "$DEB" | cut -f1))"
