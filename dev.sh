#!/usr/bin/env bash
# Ejecuta la app en el SDK de GNOME 51: mismo WebKitGTK que usará el Flatpak.
# Uso: ./dev.sh [URL]      (ej. ./dev.sh rust-lang.org)
exec "$(dirname "$0")/tools/in-sdk.sh" cargo run --release -- "$@"
