#!/usr/bin/env bash
# After the `smurg` command was built on a release runner: checks it and packs it, under the name a release uses,
# into one folder.
#   scripts/release-collect.sh X.Y.Z <target> <out dir>      target: linux-x64 | linux-arm64 | darwin-arm64 | darwin-x64
# File written to <out dir>:
#   smurg-X.Y.Z-<target>.tar.gz            smurg-X.Y.Z-<target>/{smurg, LICENSE, NOTICE, THIRD-PARTY-NOTICES.txt}
#                                          Linux: a static `smurg` (musl), so it runs on any Linux of that
#                                          processor (cargo build --release --locked -p smurg-cli --target
#                                          <arch>-unknown-linux-musl); macOS: target/release/smurg
# Checks (each failure names itself and exits 1): the executable is built for this target and says the version;
# the Linux executable is static; the .tar.gz holds exactly that folder with those four files.
# Windows (windows-x64) has its own script: scripts/release-collect-windows.sh.
# (Until 0.10.0 a release also carried the desktop app: .deb, .AppImage, .dmg and a Windows installer. It was
# removed in 0.11.0; the interface is the hosted page https://web.smurg.ai.)
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

version="${1:-}"
target="${2:-}"
out="${3:-}"
if [ -z "$version" ] || [ -z "$out" ]; then
  echo "usage: scripts/release-collect.sh X.Y.Z <target> <out dir>" >&2
  exit 2
fi
case "$target" in
  linux-x64) os=Linux arch_words='x86-64' static=x86_64-unknown-linux-musl ;;
  linux-arm64) os=Linux arch_words='aarch64' static=aarch64-unknown-linux-musl ;;
  darwin-arm64) os=Darwin arch_words='arm64' static= ;;
  darwin-x64) os=Darwin arch_words='x86_64' static= ;;
  *)
    echo "release-collect: unknown target \"$target\"" >&2
    exit 2
    ;;
esac

fail() {
  echo "release-collect: $1" >&2
  exit 1
}

[ "$(uname -s)" = "$os" ] || fail "target $target is built on $os, this is $(uname -s)"

# The version line of a smurg executable ("smurg X.Y.Z (protocol N)"). A local try may run inside a Claude Code;
# `version` needs no daemon, and CLAUDECODE is dropped so nothing there takes it for an agent's session.
says_version() { # path, what
  local line
  line="$(env -u CLAUDECODE "$1" version </dev/null 2>&1 | head -n 1)" || fail "$2 does not run: $line"
  case "$line" in
    "smurg $version "* | "smurg $version") ;;
    *) fail "$2 says \"$line\", not smurg $version" ;;
  esac
  echo "release-collect: $2: $line"
}
# The executable of the .tar.gz: on Linux the static build (it needs no library of the computer it runs on, so one
# file serves every distribution; one linked to this runner's glibc warns or fails on an older glibc).
if [ -n "$static" ]; then
  cli="target/$static/release/smurg"
  how="cargo build --release --locked -p smurg-cli --target $static"
else
  cli=target/release/smurg
  how="cargo build --release --locked -p smurg-cli"
fi
[ -x "$cli" ] || fail "$cli is missing ($how)"
kind="$(file -b "$cli")"
case "$kind" in
  *"$arch_words"*) ;;
  *) fail "$cli is not a $target executable: $kind" ;;
esac
if [ -n "$static" ]; then
  case "$kind" in
    *"statically linked"* | *"static-pie linked"*) ;;
    *) fail "$cli is not a static executable: $kind" ;;
  esac
fi
says_version "$cli" "$cli"
[ -s THIRD-PARTY-NOTICES.txt ] || fail "THIRD-PARTY-NOTICES.txt is missing (pnpm run notices)"

mkdir -p "$out"
out="$(cd "$out" && pwd -P)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

name="smurg-$version-$target"
mkdir "$work/$name"
cp "$cli" LICENSE NOTICE THIRD-PARTY-NOTICES.txt "$work/$name/"
chmod 755 "$work/$name/smurg"
tar -C "$work" -czf "$out/$name.tar.gz" "$name"

# What a person unpacks: exactly that folder with those four files, and its smurg says the version.
mkdir "$work/unpacked"
tar -C "$work/unpacked" -xzf "$out/$name.tar.gz"
listed="$(cd "$work/unpacked" && find . -mindepth 1 | LC_ALL=C sort | tr '\n' ' ')"
[ "$listed" = "./$name ./$name/LICENSE ./$name/NOTICE ./$name/THIRD-PARTY-NOTICES.txt ./$name/smurg " ] || fail "$name.tar.gz holds: $listed"
says_version "$work/unpacked/$name/smurg" "smurg of the .tar.gz"

echo "release-collect: $target:"
ls -l "$out"
