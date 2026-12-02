#!/usr/bin/env bash
# Wrap a source-tree build in a macOS app bundle, so the menu bar, Dock and app switcher show
# "Zorg Drama Studio" and its icon. A bare `target/<profile>/filmcraft` is named after its file.
#
#   packaging/macos/dev-app.sh [profile]      # default: debug
#   "target/debug/Zorg Drama Studio.app/Contents/MacOS/ZorgDramaStudio" --control 9886
#
# The executable is hard-linked (no copy of a large debug binary); run this again after each build,
# since cargo replaces the file. Nothing is signed or installed.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
PROFILE="${1:-debug}"
BIN="$ROOT/target/$PROFILE/filmcraft"
APP="$ROOT/target/$PROFILE/Zorg Drama Studio.app"
[ -x "$BIN" ] || { echo "build first: cargo build -p filmcraft${PROFILE/debug/}" >&2; exit 1; }
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
ln -f "$BIN" "$APP/Contents/MacOS/ZorgDramaStudio"
cp "$ROOT/assets/app-icon/filmcraft.icns" "$APP/Contents/Resources/ZorgDramaStudio.icns"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
SHORT="${VERSION%%-*}"
sed -e "s/@VERSION@/$VERSION/g" -e "s/@SHORT_VERSION@/$SHORT/g" -e "s/@BUILD_SHA@/dev/g" \
  -e "s#<string>FilmCraft</string>#<string>ZorgDramaStudio</string>#g" \
  -e "s#com.zorgsocial.zorgdramastudio#com.zorgsocial.zorgdramastudio.dev#" \
  "$ROOT/packaging/macos/Info.plist.in" >"$APP/Contents/Info.plist"
plutil -lint -s "$APP/Contents/Info.plist"
touch "$APP"  # Finder and the Dock read the bundle again
echo "$APP"
