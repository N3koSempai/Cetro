#!/usr/bin/env bash
# Ejecuta un comando dentro de org.gnome.Sdk//51 (mismo WebKit/GTK que el Flatpak).
# Uso: tools/in-sdk.sh cargo test
set -euo pipefail
cd "$(dirname "$0")/.."
exec flatpak run \
  --share=network --share=ipc \
  --socket=wayland --socket=fallback-x11 --socket=pulseaudio --device=dri \
  --talk-name=io.github.N3kosempai.hetairos-ai \
  --own-name=io.github.N3koSempai.Cetro \
  --filesystem=home \
  --env=FONTCONFIG_FILE="$PWD/packaging/fonts.conf" \
  --command=bash org.gnome.Sdk//51 \
  -c 'export PATH="$HOME/.cargo/bin:$PATH"; exec "$@"' _ "$@"
