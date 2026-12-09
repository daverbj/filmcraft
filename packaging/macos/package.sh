#!/usr/bin/env bash
# Build, sign and (optionally) notarize the macOS release artifacts:
#
#   $DIST/filmcraft-<version>-macos-<arch>.dmg          FilmCraft.app on a drag-to-Applications DMG
#   $DIST/filmcraft-cli-<version>-macos-<arch>.zip      the headless CLI, for use without the app
#
# FilmCraft.app also carries the CLI matching it, at Contents/MacOS/filmcraft-cli (see below).
#
# Usage: packaging/macos/package.sh [--arch universal|aarch64|x86_64] [--skip-build]
#
# Signing (env):
#   MACOS_SIGN_IDENTITY   codesign identity (name or SHA-1). Default "-" = ad-hoc (local testing;
#                         Gatekeeper will reject the result on other Macs). In CI, import-cert.sh sets it.
#   MACOS_KEYCHAIN        keychain holding the identity (optional)
# Notarization (env, with a real identity): an App Store Connect API key
#   APPLE_API_KEY_PATH (the .p8), APPLE_API_KEY_ID, APPLE_API_ISSUER
# or an Apple ID: APPLE_ID, APPLE_PASSWORD (app-specific password), APPLE_TEAM_ID.
# Naming (env; defaults are FilmCraft's):
#   MACOS_APP_NAME   the .app and the DMG volume ("FilmCraft")
#   MACOS_EXEC_NAME  the executable and icon file inside it ("FilmCraft")
#   MACOS_DMG_PREFIX the DMG file name prefix ("filmcraft")
#   MACOS_DMG_LAYOUT 1: FilmCraft's DMG background and layout; 0: a plain window
#   MACOS_CLI        1: also the CLI zip; 0: the app only
set -euo pipefail
# shellcheck source=../env.sh
. "$(dirname "${BASH_SOURCE[0]}")/../env.sh"
HERE="$ROOT/packaging/macos"

ARCH=universal
SKIP_BUILD=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --arch) ARCH="$2"; shift 2 ;;
    --skip-build) SKIP_BUILD=1; shift ;;
    -h | --help) sed -n '2,16p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
case "$ARCH" in
  universal) TARGETS=(aarch64-apple-darwin x86_64-apple-darwin) ;;
  aarch64) TARGETS=(aarch64-apple-darwin) ;;
  x86_64) TARGETS=(x86_64-apple-darwin) ;;
  *) echo "unknown --arch $ARCH" >&2; exit 2 ;;
esac

# Keep in sync with LSMinimumSystemVersion in Info.plist.in.
export MACOSX_DEPLOYMENT_TARGET=11.0
IDENTITY="${MACOS_SIGN_IDENTITY:--}"
SHORT_VERSION="${VERSION%%-*}"
APP_NAME="${MACOS_APP_NAME:-FilmCraft}"
EXEC_NAME="${MACOS_EXEC_NAME:-FilmCraft}"
DMG_LAYOUT="${MACOS_DMG_LAYOUT:-1}"
WITH_CLI="${MACOS_CLI:-1}"
WORK="$CARGO_TARGET_DIR/macos-package"
APP="$WORK/$APP_NAME.app"
DMG="$DIST/${MACOS_DMG_PREFIX:-filmcraft}-$VERSION-macos-$ARCH.dmg"
CLI_ZIP="$DIST/filmcraft-cli-$VERSION-macos-$ARCH.zip"

NOTARIZE=0
NOTARY_AUTH=()
if [[ "$IDENTITY" = "-" ]]; then
  warn "macOS: ad-hoc signing (no MACOS_SIGN_IDENTITY); artifacts are not notarized"
elif [[ -n "${APPLE_API_KEY_PATH:-}" ]] && [[ -n "${APPLE_API_KEY_ID:-}" ]] && [[ -n "${APPLE_API_ISSUER:-}" ]]; then
  NOTARIZE=1
  NOTARY_AUTH=(--key "$APPLE_API_KEY_PATH" --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER")
elif [[ -n "${APPLE_ID:-}" ]] && [[ -n "${APPLE_PASSWORD:-}" ]] && [[ -n "${APPLE_TEAM_ID:-}" ]]; then
  NOTARIZE=1
  NOTARY_AUTH=(--apple-id "$APPLE_ID" --password "$APPLE_PASSWORD" --team-id "$APPLE_TEAM_ID")
else
  warn "macOS: no App Store Connect API key or Apple ID for notarization; signed but not notarized"
fi

echo "==> FilmCraft $VERSION for macOS ($ARCH), identity: $IDENTITY, notarize: $NOTARIZE"

# ---- build -------------------------------------------------------------------------------------
if [[ "$SKIP_BUILD" = 0 ]]; then
  args=()
  for t in "${TARGETS[@]}"; do args+=(--target "$t"); done
  # Official packages include Kokoro natural voices (downloaded on first use). #2318 #3773
  (cd "$ROOT" && cargo build --release --locked -p filmcraft -p filmcraft-cli --features filmcraft/neural-voices "${args[@]}")
fi

rm -rf "$WORK"
mkdir -p "$WORK/bin"
case "$ARCH" in
  universal) want_archs="arm64 x86_64" ;;
  aarch64)   want_archs="arm64" ;;
  x86_64)    want_archs="x86_64" ;;
esac
for bin in filmcraft filmcraft-cli; do
  inputs=()
  for t in "${TARGETS[@]}"; do inputs+=("$CARGO_TARGET_DIR/$t/release/$bin"); done
  if [[ "${#inputs[@]}" -eq 1 ]]; then
    cp "${inputs[0]}" "$WORK/bin/$bin"
  else
    lipo -create -output "$WORK/bin/$bin" "${inputs[@]}"
  fi
  lipo_info="$(lipo -info "$WORK/bin/$bin")"
  echo "$lipo_info"
  have_archs="$(lipo -archs "$WORK/bin/$bin" | tr ' ' '\n' | awk 'NF' | sort | paste -sd ' ' -)"
  if [[ "$have_archs" != "$want_archs" ]]; then
    echo "error: $bin architectures mismatch (want: $want_archs, has: $have_archs)" >&2
    exit 1
  fi
  if [[ "$ARCH" != universal && "$lipo_info" != "Non-fat file:"* ]]; then
    echo "error: $bin must be a thin Mach-O for $ARCH, got: $lipo_info" >&2
    exit 1
  fi
done

# ---- signing helpers ---------------------------------------------------------------------------
sign() {
  # Hardened runtime + secure timestamp for a real identity; ad-hoc can't be timestamped.
  local ts=(--timestamp)
  [[ "$IDENTITY" = "-" ]] && ts=(--timestamp=none)
  local kc=()
  [[ -n "${MACOS_KEYCHAIN:-}" ]] && kc=(--keychain "$MACOS_KEYCHAIN")
  codesign --force --sign "$IDENTITY" ${kc[@]+"${kc[@]}"} "${ts[@]}" "$@"
}

# `stapler staple` and `stapler validate` both fetch the ticket from Apple's CloudKit, and a dropped
# connection there (NSURLErrorDomain -1005, "Error 68") fails them although notarization worked.
# Both are idempotent, so retry with a pause; a missing or bad ticket still fails every try.
stapler_retry() {
  local try
  for try in 1 2 3 4; do
    xcrun stapler "$1" "$2" && return 0
    [[ "$try" = 4 ]] && break
    echo "stapler $1 failed (try $try of 4); retrying in $((try * 20)) s" >&2
    sleep $((try * 20))
  done
  echo "error: stapler $1 $(basename "$2") failed 4 times" >&2
  exit 1
}

notarize() {
  local file="$1" out id status
  echo "==> notarizing $(basename "$file") (this can take a few minutes)"
  out="$(xcrun notarytool submit "$file" "${NOTARY_AUTH[@]}" --wait --timeout 1h --output-format json)" || true
  echo "$out"
  id="$(printf '%s' "$out" | plutil -extract id raw -o - - 2>/dev/null || true)"
  status="$(printf '%s' "$out" | plutil -extract status raw -o - - 2>/dev/null || true)"
  if [[ "$status" != "Accepted" ]]; then
    if [[ -n "$id" ]]; then
      xcrun notarytool log "$id" "${NOTARY_AUTH[@]}" || true
    fi
    echo "error: notarization of $(basename "$file") failed (status: ${status:-unknown})" >&2
    exit 1
  fi
}

# ---- the app -----------------------------------------------------------------------------------
echo "==> assembling $APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
# Executable and icon carry the display name (CFBundleExecutable / CFBundleIconFile).
cp "$WORK/bin/filmcraft" "$APP/Contents/MacOS/$EXEC_NAME"
# The CLI rides along, so an agent always has the one matching this app. Contents/MacOS is where
# ArtCraft Launcher's AI agents switch looks for a Craft app's CLI on macOS, and from there
# `filmcraft-cli mcp` can open this app (`open -a`) when Settings > AI Integrations > When FilmCraft
# Is Closed says to launch it.
cp "$WORK/bin/filmcraft-cli" "$APP/Contents/MacOS/filmcraft-cli"
cp "$ROOT/assets/app-icon/filmcraft.icns" "$APP/Contents/Resources/$EXEC_NAME.icns"
cp "$ROOT/NOTICE" "$APP/Contents/Resources/"
sed -e "s/@VERSION@/$VERSION/g" -e "s/@SHORT_VERSION@/$SHORT_VERSION/g" \
  -e "s/@BUILD_SHA@/${FILMCRAFT_BUILD_SHA:-unknown}/g" \
  -e "s#<string>FilmCraft</string>#<string>$EXEC_NAME</string>#g" \
  "$HERE/Info.plist.in" >"$APP/Contents/Info.plist"
plutil -lint "$APP/Contents/Info.plist"
printf 'APPL????' >"$APP/Contents/PkgInfo"
# licences of the embedded craft-fonts fonts (builds with CRAFT_FONTS_DIR)
copy_font_licences "$APP/Contents/Resources"

# Sign inside-out: nested code first, then the bundle itself (no --deep on the final signature).
# The nested code is the main executable and the CLI; frameworks/helpers would be signed here too.
# The CLI gets the hardened runtime without the app's entitlements (microphone): it records
# nothing. A CLI that records would need entitlements.plist here too.
sign --options runtime "$APP/Contents/MacOS/filmcraft-cli"
sign --options runtime --entitlements "$HERE/entitlements.plist" "$APP/Contents/MacOS/$EXEC_NAME"
sign --options runtime --entitlements "$HERE/entitlements.plist" "$APP"
codesign --verify --strict --deep --verbose=2 "$APP"

if [[ "$NOTARIZE" = 1 ]]; then
  ditto -c -k --keepParent "$APP" "$WORK/app-notarize.zip"
  notarize "$WORK/app-notarize.zip"
  stapler_retry staple "$APP"
  stapler_retry validate "$APP"
  spctl --assess --type execute -vvv "$APP"
fi

# ---- DMG ---------------------------------------------------------------------------------------
echo "==> building $DMG"
STAGE="$WORK/dmg"
mkdir -p "$STAGE"
ditto "$APP" "$STAGE/$APP_NAME.app"
ln -s /Applications "$STAGE/Applications"
# Finder window layout: background, icon size and positions (packaging/macos/dmg/README.md). It is
# FilmCraft's (its art, and FilmCraft.app's place): other names get a plain window.
if [[ "$DMG_LAYOUT" = 1 ]]; then
  mkdir -p "$STAGE/.background"
  cp "$HERE/dmg/background.tiff" "$STAGE/.background/background.tiff"
  cp "$HERE/dmg/dmg-layout.DS_Store" "$STAGE/.DS_Store"
fi
rm -f "$DMG" "$WORK/raw.dmg"
# makehybrid + convert builds the image without attaching a device, unlike `create -srcfolder`,
# which is flaky on CI runners ("Resource busy") and hangs in sandboxed sessions.
# The volume name has no version: .DS_Store finds the background through an alias that includes it.
hdiutil makehybrid -hfs -hfs-volume-name "$APP_NAME" -hfs-openfolder "$STAGE" -o "$WORK/raw.dmg" "$STAGE"
hdiutil convert "$WORK/raw.dmg" -format UDZO -imagekey zlib-level=9 -o "$DMG"
rm -f "$WORK/raw.dmg"
sign "$DMG"
codesign --verify --strict --verbose=2 "$DMG"
if [[ "$NOTARIZE" = 1 ]]; then
  notarize "$DMG"
  stapler_retry staple "$DMG"
  stapler_retry validate "$DMG"
  spctl --assess --type open --context context:primary-signature -vvv "$DMG"
fi

# ---- CLI ---------------------------------------------------------------------------------------
if [[ "$WITH_CLI" != 1 ]]; then
  echo "==> done"
  ls -lh "$DMG"
  exit 0
fi
echo "==> building $CLI_ZIP"
CLI_DIR="$WORK/filmcraft-cli-$VERSION-macos-$ARCH"
mkdir -p "$CLI_DIR"
cp "$WORK/bin/filmcraft-cli" "$CLI_DIR/"
copy_docs "$CLI_DIR"
sign --options runtime "$CLI_DIR/filmcraft-cli"
codesign --verify --strict --verbose=2 "$CLI_DIR/filmcraft-cli"
rm -f "$CLI_ZIP"
ditto -c -k --keepParent "$CLI_DIR" "$CLI_ZIP"
# A bare Mach-O can't carry a stapled ticket; Gatekeeper looks the notarization up online.
if [[ "$NOTARIZE" = 1 ]]; then notarize "$CLI_ZIP"; fi
# The same CLI also ships inside FilmCraft.app; this zip is for using it without the app.

# Smoke-test both signed copies: the one inside the app and the standalone one. Each runs where
# this host can: natively when the build's architecture matches (or is universal), through Rosetta
# for an Intel build on Apple silicon, and otherwise it is skipped with a warning, so a
# cross-architecture build doesn't fail after it is packaged. The slice check above has already
# verified each binary's architectures, whether or not it can run here.
smoke_cli() {
  local cli="$1" host
  host="$(uname -m)"
  if [[ "$ARCH" = universal || ( "$ARCH" = aarch64 && "$host" = arm64 ) || ( "$ARCH" = x86_64 && "$host" = x86_64 ) ]]; then
    "$cli" --version
  elif [[ "$ARCH" = x86_64 ]] && arch -x86_64 /usr/bin/true 2>/dev/null; then
    arch -x86_64 "$cli" --version
  elif [[ "$ARCH" = x86_64 ]]; then
    warn "macOS: skipped $cli --version (cannot execute $ARCH binary on $host host without Rosetta)"
  else
    warn "macOS: skipped $cli --version (cannot execute $ARCH binary on $host host)"
  fi
}
smoke_cli "$APP/Contents/MacOS/filmcraft-cli"
smoke_cli "$CLI_DIR/filmcraft-cli"
echo "==> done"
ls -lh "$DMG" "$CLI_ZIP"
