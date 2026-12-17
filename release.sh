#!/usr/bin/env bash
# Builds a release of the version declared in Cargo.toml: the binary and the
# Flatpak bundle, with the SHA-256 of the Flatpak (SHA256SUMS.txt), into release/ at the project root.
# Usage: ./release.sh
set -euo pipefail
cd "$(dirname "$0")"

APP_ID="io.github.N3koSempai.Cetro"
MANIFEST="packaging/$APP_ID.yml"
VERSION="$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -n1)"
ARCH="$(uname -m)"
OUT="release"
BIN_NAME="cetro-browser-$VERSION-linux-$ARCH"
BUNDLE_NAME="cetro-browser-$VERSION-$ARCH.flatpak"

[ -n "$VERSION" ] || { echo "Could not read the version from Cargo.toml" >&2; exit 1; }
echo "==> Releasing Cetro Browser $VERSION"

rm -rf "$OUT"
mkdir -p "$OUT"

echo "==> Binary (inside org.gnome.Sdk//51, same WebKit as production)"
tools/in-sdk.sh cargo build --release --locked
install -m755 target/release/cetro-browser "$OUT/$BIN_NAME"

echo "==> Flatpak bundle"
flatpak-builder --force-clean --repo=repo build-dir "$MANIFEST"
flatpak build-bundle repo "$OUT/$BUNDLE_NAME" "$APP_ID"

echo "==> SHA-256"
(cd "$OUT" && sha256sum "$BUNDLE_NAME" > SHA256SUMS.txt)

echo
echo "Release $VERSION in $PWD/$OUT:"
(cd "$OUT" && ls -lh -- "$BIN_NAME" "$BUNDLE_NAME" && echo && cat SHA256SUMS.txt)
