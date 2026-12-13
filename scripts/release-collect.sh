#!/usr/bin/env bash
# After `pnpm tauri build` on a release runner: checks what was built and copies it, under the names a release
# uses, into one folder.
#   scripts/release-collect.sh X.Y.Z <target> <out dir>      target: linux-x64 | linux-arm64 | darwin-arm64 | darwin-x64
# Files written to <out dir>:
#   smurg-X.Y.Z-<target>.tar.gz            smurg-X.Y.Z-<target>/{smurg, LICENSE, NOTICE, THIRD-PARTY-NOTICES.txt}
#                                          Linux: a static `smurg` (musl), built beside the desktop app's, so it
#                                          runs on any Linux of that processor; macOS: the same `smurg` as the app's
#   smurg-desktop-X.Y.Z-<target>.deb       Linux: the desktop app; installs /usr/bin/smurg-desktop and /usr/bin/smurg
#   smurg-desktop-X.Y.Z-<target>.AppImage  Linux: the desktop app as one file, `smurg` inside
#   smurg-desktop-X.Y.Z-<target>.dmg       macOS: smurg.app (ad hoc signature), `smurg` inside
# Checks (each failure names itself and exits 1): the executable is built for this target and says the version;
# the Linux .tar.gz's executable is static;
# each package really contains `smurg`, and that copy says the version too; exactly one package of each kind exists.
# Windows (windows-x64, the command only) has its own script: scripts/release-collect-windows.sh.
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
# Exactly one file matching a glob.
only() { # what, files...
  local what="$1"
  shift
  if [ "$#" -ne 1 ] || [ ! -e "$1" ]; then fail "expected exactly one $what, found: $*"; fi
  printf '%s\n' "$1"
}

bin=target/release/smurg
[ -x "$bin" ] || fail "$bin is missing (pnpm tauri build makes it through stage-smurg.sh)"
kind="$(file -b "$bin")"
case "$kind" in
  *"$arch_words"*) ;;
  *) fail "$bin is not a $target executable: $kind" ;;
esac
says_version "$bin" "$bin"
[ -s THIRD-PARTY-NOTICES.txt ] || fail "THIRD-PARTY-NOTICES.txt is missing (pnpm run notices)"

mkdir -p "$out"
out="$(cd "$out" && pwd -P)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# The executable of the .tar.gz: on Linux the static build (it needs no library of the computer it runs on, so one
# file serves every distribution; the one linked to this runner's glibc warns or fails on an older glibc).
cli="$bin"
if [ -n "$static" ]; then
  cli="target/$static/release/smurg"
  [ -x "$cli" ] || fail "$cli is missing (cargo build --release -p smurg-cli --target $static)"
  kind="$(file -b "$cli")"
  case "$kind" in
    *"$arch_words"*) ;;
    *) fail "$cli is not a $target executable: $kind" ;;
  esac
  case "$kind" in
    *"statically linked"* | *"static-pie linked"*) ;;
    *) fail "$cli is not a static executable: $kind" ;;
  esac
  says_version "$cli" "$cli"
fi

name="smurg-$version-$target"
mkdir "$work/$name"
cp "$cli" LICENSE NOTICE THIRD-PARTY-NOTICES.txt "$work/$name/"
chmod 755 "$work/$name/smurg"
tar -C "$work" -czf "$out/$name.tar.gz" "$name"

bundle=apps/desktop/src-tauri/target/release/bundle
if [ "$os" = Linux ]; then
  shopt -s nullglob
  deb="$(only ".deb in $bundle/deb" "$bundle"/deb/*.deb)"
  appimage="$(only ".AppImage in $bundle/appimage" "$bundle"/appimage/*.AppImage)"
  shopt -u nullglob

  mkdir "$work/deb"
  dpkg-deb -x "$deb" "$work/deb"
  [ -x "$work/deb/usr/bin/smurg-desktop" ] || fail "$deb has no /usr/bin/smurg-desktop"
  [ -x "$work/deb/usr/bin/smurg" ] || fail "$deb has no /usr/bin/smurg"
  says_version "$work/deb/usr/bin/smurg" "/usr/bin/smurg of the .deb"
  cp "$deb" "$out/smurg-desktop-$version-$target.deb"

  chmod 755 "$appimage"
  (cd "$work" && "$OLDPWD/$appimage" --appimage-extract 'usr/bin/smurg' >/dev/null) || fail "$appimage cannot be unpacked"
  [ -x "$work/squashfs-root/usr/bin/smurg" ] || fail "$appimage has no usr/bin/smurg"
  says_version "$work/squashfs-root/usr/bin/smurg" "usr/bin/smurg of the .AppImage"
  cp "$appimage" "$out/smurg-desktop-$version-$target.AppImage"
else
  shopt -s nullglob
  dmg="$(only ".dmg in $bundle/dmg" "$bundle"/dmg/*.dmg)"
  shopt -u nullglob
  app="$bundle/macos/smurg.app"
  [ -d "$app" ] || fail "$app is missing"
  [ -x "$app/Contents/MacOS/smurg" ] || fail "$app has no Contents/MacOS/smurg"
  says_version "$app/Contents/MacOS/smurg" "Contents/MacOS/smurg of the app"
  codesign --verify --deep --strict "$app" || fail "$app has no valid (ad hoc) signature"
  cp "$dmg" "$out/smurg-desktop-$version-$target.dmg"
fi

echo "release-collect: $target:"
ls -l "$out"
