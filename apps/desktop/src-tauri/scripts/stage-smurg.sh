#!/bin/sh
# Builds the `smurg` executable at the repository root and puts it where Tauri's `bundle.externalBin`
# ("binaries/smurg", tauri.conf.json) expects it: apps/desktop/src-tauri/binaries/smurg-<target triple>.
# tauri-build copies it next to the app's binary as `smurg` (target/<profile>/smurg) and the bundler installs it
# beside the app (the .deb: /usr/bin/smurg), where the shell finds it (src/supervisor.rs, find_smurg).
#
# `tauri build` runs it from beforeBuildCommand with TAURI_ENV_DEBUG=true for `--debug` (a debug smurg, else a
# release one) and TAURI_ENV_TARGET_TRIPLE (default: the host). It can also be run by hand. The copied file is
# git-ignored (apps/desktop/src-tauri/.gitignore).
#
# Windows (Git Bash; `tauri build` runs `sh` from cmd.exe, so Git's `usr\bin` must be on PATH, as it is in a Git
# Bash): the file is `smurg-<triple>.exe`, and smurg.exe is built with the C runtime linked in (+crt-static, as the
# release's smurg.exe is), so the installed app needs no Visual C++ runtime. The flag is given for that target
# only (`--target` named), so it does not reach build scripts and procedural macros.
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
exe=
case "$triple" in
  *-windows-*) exe=.exe ;;
esac
case "$triple" in
  *-windows-msvc)
    flags_var="CARGO_TARGET_$(printf '%s' "$triple" | tr 'a-z-' 'A-Z_')_RUSTFLAGS"
    if [ -z "$(printenv "$flags_var" || true)" ]; then
      export "$flags_var=-C target-feature=+crt-static"
    fi
    set -- "$@" --target "$triple"
    built="$target_dir/$triple/$profile/smurg$exe"
    ;;
  *)
    if [ "$triple" = "$host" ]; then
      built="$target_dir/$profile/smurg$exe"
    else
      set -- "$@" --target "$triple"
      built="$target_dir/$triple/$profile/smurg$exe"
    fi
    ;;
esac

echo "stage-smurg: cargo $* ($triple, $profile)" >&2
cargo "$@"

mkdir -p "$tauri_dir/binaries"
dest="$tauri_dir/binaries/smurg-$triple$exe"
cp "$built" "$dest.tmp"
chmod 755 "$dest.tmp"
mv -f "$dest.tmp" "$dest"
echo "stage-smurg: $dest: $("$dest" version </dev/null 2>&1 | head -n 1)" >&2
