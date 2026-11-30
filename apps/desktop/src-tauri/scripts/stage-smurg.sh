#!/bin/sh
# Builds the `smurg` executable at the repository root and puts it where Tauri's `bundle.externalBin`
# ("binaries/smurg", tauri.conf.json) expects it: apps/desktop/src-tauri/binaries/smurg-<target triple>.
# tauri-build copies it next to the app's binary as `smurg` (target/<profile>/smurg) and the bundler installs it
# beside the app (the .deb: /usr/bin/smurg), where the shell finds it (src/supervisor.rs, find_smurg).
#
# `tauri build` runs it from beforeBuildCommand with TAURI_ENV_DEBUG=true for `--debug` (a debug smurg, else a
# release one) and TAURI_ENV_TARGET_TRIPLE (default: the host). It can also be run by hand. The copied file is
# git-ignored (apps/desktop/src-tauri/.gitignore).
set -eu

here=$(cd "$(dirname "$0")" && pwd -P)
tauri_dir=$(cd "$here/.." && pwd -P)
root=$(cd "$tauri_dir/../../.." && pwd -P)

cd "$root"
host=$(rustc -vV | sed -n 's/^host: //p')
triple=${TAURI_ENV_TARGET_TRIPLE:-$host}
if [ "${TAURI_ENV_DEBUG:-}" = "true" ]; then
  profile=debug
  set -- build -p smurg-cli --bin smurg
else
  profile=release
  set -- build -p smurg-cli --bin smurg --release
fi
target_dir=${CARGO_TARGET_DIR:-$root/target}
if [ "$triple" = "$host" ]; then
  built="$target_dir/$profile/smurg"
else
  set -- "$@" --target "$triple"
  built="$target_dir/$triple/$profile/smurg"
fi

echo "stage-smurg: cargo $* ($triple, $profile)" >&2
cargo "$@"

mkdir -p "$tauri_dir/binaries"
dest="$tauri_dir/binaries/smurg-$triple"
cp "$built" "$dest.tmp"
chmod 755 "$dest.tmp"
mv -f "$dest.tmp" "$dest"
echo "stage-smurg: $dest: $("$dest" version </dev/null 2>&1 | head -n 1)" >&2
