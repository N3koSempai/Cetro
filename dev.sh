#!/usr/bin/env bash
# Ejecuta la app en el SDK de GNOME 51: mismo WebKitGTK que usará el Flatpak.
# Uso: ./dev.sh [URL]      (ej. ./dev.sh rust-lang.org)
set -euo pipefail
cd "$(dirname "$0")"
exec flatpak run \
  --share=network --share=ipc \
  --socket=wayland --socket=fallback-x11 --device=dri \
  --talk-name=org.freedesktop.Flatpak \
  --filesystem=home \
  --command=bash org.gnome.Sdk//51 \
  -c 'export PATH="$HOME/.cargo/bin:$PATH"; cargo run --release -- "$@"' _ "$@"
