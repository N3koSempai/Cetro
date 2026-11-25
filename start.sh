#!/usr/bin/env bash
# Levanta Cetro Browser en modo desarrollo (build debug, incremental) dentro
# del SDK de GNOME 51 (mismo WebKitGTK que producción).
# Uso: ./start.sh [URL]      (ej. ./start.sh rust-lang.org)
# Variables: RUST_LOG=debug ./start.sh
set -euo pipefail
cd "$(dirname "$0")"
export RUST_BACKTRACE="${RUST_BACKTRACE:-1}"
exec tools/in-sdk.sh env RUST_BACKTRACE="$RUST_BACKTRACE" ${RUST_LOG:+RUST_LOG="$RUST_LOG"} cargo run -- "$@"
