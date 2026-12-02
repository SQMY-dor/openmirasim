#!/usr/bin/env bash
# Builds om-server for the desktop shell and puts it where Tauri's `externalBin` expects it:
# apps/tauri/src-tauri/binaries/om-server-<target triple>[.exe].
set -euo pipefail
cd "$(dirname "$0")/.."
triple="${TAURI_TARGET_TRIPLE:-$(rustc -vV | sed -n 's/^host: //p')}"
cargo build --locked --release -p om-server --bin om-server --target "$triple"
target_dir="$(cargo metadata --locked --no-deps --format-version 1 | node -p 'JSON.parse(require("fs").readFileSync(0, "utf8")).target_directory')"
ext=""
case "$triple" in *windows*) ext=".exe" ;; esac
out="$PWD/apps/tauri/src-tauri/binaries"
mkdir -p "$out"
sidecar="$out/om-server-$triple$ext"
cp "$target_dir/$triple/release/om-server$ext" "$sidecar"
echo "bundled $sidecar"

if [[ ${1:-} == --dev ]]; then
  shift
  cd apps/tauri
  export OM_SERVER_BIN="$sidecar"
  exec cargo tauri dev "$@"
fi
