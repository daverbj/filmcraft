#!/usr/bin/env bash
# The Zorg Drama Studio release for macOS: package.sh with this fork's names, a plain DMG window
# (FilmCraft's DMG art is not ours) and no CLI zip.
#
#   $DIST/zorg-drama-studio-<version>-macos-<arch>.dmg   "Zorg Drama Studio.app", signed and notarized
#
# Usage: packaging/macos/package-zorg.sh [--arch universal|aarch64|x86_64] [--skip-build]
#
# Needs (env, nothing is stored here):
#   MACOS_SIGN_IDENTITY   the "Developer ID Application" identity (name or SHA-1)
#   APPLE_API_KEY_PATH, APPLE_API_KEY_ID, APPLE_API_ISSUER   App Store Connect API key (notarization)
# Release builds talk to the production ZorgSocial services; they never show which server.
set -euo pipefail
export MACOS_APP_NAME="Zorg Drama Studio"
export MACOS_EXEC_NAME="ZorgDramaStudio"
export MACOS_DMG_PREFIX="zorg-drama-studio"
export MACOS_DMG_LAYOUT=0
export MACOS_CLI=0
if [[ -z "${MACOS_SIGN_IDENTITY:-}" ]]; then
  echo "error: set MACOS_SIGN_IDENTITY to the Developer ID Application identity" >&2
  exit 2
fi
exec "$(dirname "${BASH_SOURCE[0]}")/package.sh" "$@"
