#!/usr/bin/env bash
# The Windows part of scripts/release-collect.sh: on the windows-2025 release runner, in Git Bash, after
#   CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS='-C target-feature=+crt-static' \
#     cargo build --release --locked -p smurg-cli --target x86_64-pc-windows-msvc
# and the desktop app's `tauri build --bundles nsis` (in apps/desktop/ui; its beforeBuildCommand stages that same
# smurg.exe beside the app: apps/desktop/src-tauri/scripts/stage-smurg.sh), checks the files and copies them, under
# the names a release uses, into one folder:
#   scripts/release-collect-windows.sh X.Y.Z <out dir>
# Files written to <out dir>:
#   smurg-X.Y.Z-windows-x64.zip                  smurg-X.Y.Z-windows-x64/{smurg.exe, LICENSE, NOTICE, THIRD-PARTY-NOTICES.txt}
#   smurg-desktop-X.Y.Z-windows-x64-setup.exe    the desktop app: an installer (NSIS) for the current user, no
#                                                administrator rights; it carries smurg-desktop.exe and smurg.exe
# Checks (each failure names itself and exits 1): smurg.exe is an x86-64 console program that imports no C runtime
# a Windows computer may lack (scripts/windows-exe-check.sh) and says the version; the zip, unpacked by
# PowerShell's own Expand-Archive (what a person uses; scripts/install.ps1 takes smurg.exe out with .NET), holds
# exactly that one folder with those four files, and its smurg.exe is the one that was checked.
# The installer: exactly one was built; unpacked by 7-Zip (without running it) it holds the app's
# smurg-desktop.exe, an x86-64 program with a window that needs no Visual C++ runtime (windows-exe-check.sh
# --gui; Tauri marks the bundle kind in that copy, so the copy itself is checked), the smurg.exe that was
# checked, LICENSE and THIRD-PARTY-NOTICES.txt. Then it is run as a person's computer would run it, silently
# (/S) into a folder of the test: it installs both programs, and the installed
# smurg.exe says the version; with a daemon running from that smurg.exe (in a state folder of the test), a second
# install still succeeds (it sets the running file aside: apps/desktop/src-tauri/windows/installer-hooks.nsh);
# the daemon is stopped and the uninstaller removes the programs. The app is not started here (the window is
# scripts/windows-window-check.sh).
#
# The zip is made by 7-Zip (`7z`, which the runner image installs), not by Compress-Archive: the Compress-Archive of
# Windows PowerShell 5.1 writes `\` between folder and file inside a zip, which the zip format does not allow and
# which other unzip programs read as one file named `smurg-…\smurg.exe`. 7-Zip writes `/`. `zip` is not part of
# Git for Windows.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

version="${1:-}"
out="${2:-}"
if [ -z "$version" ] || [ -z "$out" ]; then
  echo "usage: scripts/release-collect-windows.sh X.Y.Z <out dir>" >&2
  exit 2
fi

fail() {
  echo "release-collect-windows: $1" >&2
  exit 1
}

case "$(uname -s)" in
  MINGW* | MSYS* | CYGWIN*) ;;
  *) fail "the Windows files are made on Windows (Git Bash), this is $(uname -s)" ;;
esac

# The version line of a smurg executable ("smurg X.Y.Z (protocol N)"); `version` needs no daemon.
says_version() { # path, what
  local line
  line="$(env -u CLAUDECODE "$1" version </dev/null 2>&1 | head -n 1)" || fail "$2 does not run: $line"
  line="${line%$'\r'}"
  case "$line" in
    "smurg $version "* | "smurg $version") ;;
    *) fail "$2 says \"$line\", not smurg $version" ;;
  esac
  echo "release-collect-windows: $2: $line"
}

target=windows-x64
bin=target/x86_64-pc-windows-msvc/release/smurg.exe
[ -f "$bin" ] || fail "$bin is missing (cargo build --release --locked -p smurg-cli --target x86_64-pc-windows-msvc)"
checked="$(scripts/windows-exe-check.sh "$bin")" || fail "$bin is not a program to release (see above)"
echo "release-collect-windows: $bin: $checked"
says_version "$bin" "$bin"
[ -s THIRD-PARTY-NOTICES.txt ] || fail "THIRD-PARTY-NOTICES.txt is missing (pnpm run notices)"

sevenzip=7z
if ! command -v 7z >/dev/null 2>&1; then
  sevenzip="/c/Program Files/7-Zip/7z.exe"
  [ -x "$sevenzip" ] || fail "7-Zip (7z) is not on PATH nor in C:\\Program Files\\7-Zip"
fi

mkdir -p "$out"
out="$(cd "$out" && pwd -P)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

name="smurg-$version-$target"
mkdir "$work/$name"
cp "$bin" LICENSE NOTICE THIRD-PARTY-NOTICES.txt "$work/$name/"
# Relative names only, from inside the work folder: the entries are then `smurg-X.Y.Z-windows-x64/…`.
(cd "$work" && "$sevenzip" a -tzip -mx=9 -bd -bso0 -- "$name.zip" "$name") || fail "7-Zip could not make $name.zip"

# Unpack it the way a person on Windows does, and look at what came out.
mkdir "$work/unpacked"
zip_w="$(cygpath -w "$work/$name.zip")"
dest_w="$(cygpath -w "$work/unpacked")"
powershell.exe -NoLogo -NoProfile -NonInteractive -Command \
  "\$ErrorActionPreference = 'Stop'; \$ProgressPreference = 'SilentlyContinue'; Expand-Archive -LiteralPath '$zip_w' -DestinationPath '$dest_w'" ||
  fail "Expand-Archive cannot unpack $name.zip"
shopt -s nullglob dotglob
top=("$work/unpacked"/*)
inside=("$work/unpacked/$name"/*)
shopt -u nullglob dotglob
if [ "${#top[@]}" -ne 1 ] || [ ! -d "$work/unpacked/$name" ]; then
  fail "$name.zip does not hold exactly the folder $name: ${top[*]##*/}"
fi
[ "${#inside[@]}" -eq 4 ] || fail "$name.zip holds ${#inside[@]} entries in $name, not 4: ${inside[*]##*/}"
for f in smurg.exe LICENSE NOTICE THIRD-PARTY-NOTICES.txt; do
  [ -f "$work/unpacked/$name/$f" ] || fail "$name.zip has no $name/$f"
done
unpacked_sum="$(sha256sum "$work/unpacked/$name/smurg.exe")"
built_sum="$(sha256sum "$bin")"
[ "${unpacked_sum%% *}" = "${built_sum%% *}" ] || fail "the smurg.exe of $name.zip is not the one that was checked"
says_version "$work/unpacked/$name/smurg.exe" "smurg.exe of the .zip"

cp "$work/$name.zip" "$out/"

# The desktop app.
bundle=apps/desktop/src-tauri/target/release/bundle/nsis
app_exe=apps/desktop/src-tauri/target/release/smurg-desktop.exe
shopt -s nullglob
setups=("$bundle"/*-setup.exe)
shopt -u nullglob
[ "${#setups[@]}" -eq 1 ] || fail "expected exactly one installer in $bundle, found: ${setups[*]:-none} (pnpm tauri build --bundles nsis)"
setup="${setups[0]}"
[ -f "$app_exe" ] || fail "$app_exe is missing"
checked="$(scripts/windows-exe-check.sh --gui "$app_exe")" || fail "$app_exe is not a program to release (see above)"
echo "release-collect-windows: $app_exe: $checked"

# What the installer carries, unpacked by 7-Zip, which reads NSIS installers without running them.
mkdir "$work/setup"
setup_w="$(cygpath -aw "$setup")"
(cd "$work/setup" && "$sevenzip" x -bd -bso0 -y -- "$setup_w") || fail "7-Zip cannot unpack $setup"
one_file() { # name: the one file of that name in the unpacked installer
  local found
  found="$(find "$work/setup" -type f -name "$1")"
  if [ -z "$found" ] || [ "$(printf '%s\n' "$found" | wc -l | tr -d ' ')" -ne 1 ]; then
    fail "the installer does not hold exactly one $1: ${found:-none}"
  fi
  printf '%s\n' "$found"
}
same_file() { # a, b, what
  local a b
  a="$(sha256sum "$1")"
  b="$(sha256sum "$2")"
  [ "${a%% *}" = "${b%% *}" ] || fail "$3"
}
packed_smurg="$(one_file smurg.exe)"
packed_app="$(one_file smurg-desktop.exe)"
one_file LICENSE >/dev/null
one_file THIRD-PARTY-NOTICES.txt >/dev/null
same_file "$packed_smurg" "$bin" "the smurg.exe of the installer is not the one that was checked"
# Tauri writes the kind of bundle (nsis) into the copy of smurg-desktop.exe it packs, so that copy differs from the
# one built by a few bytes: it is checked itself.
checked="$(scripts/windows-exe-check.sh --gui "$packed_app")" || fail "the smurg-desktop.exe of the installer is not a program to release (see above)"
echo "release-collect-windows: smurg-desktop.exe of the installer: $checked"
says_version "$packed_smurg" "smurg.exe of the installer"

# Install it the way a person does, but silently and into a folder of this test. MSYS2_ARG_CONV_EXCL: Git Bash
# would otherwise read /S and /D=… as paths and rewrite them.
inst="$work/installed"
inst_w="$(cygpath -w "$inst")"
install_app() { # what
  MSYS2_ARG_CONV_EXCL='*' "$setup" /S "/D=$inst_w" || fail "the installer failed ($1)"
  [ -f "$inst/smurg-desktop.exe" ] || fail "the installer did not install smurg-desktop.exe ($1)"
  [ -f "$inst/smurg.exe" ] || fail "the installer did not install smurg.exe ($1)"
  says_version "$inst/smurg.exe" "the installed smurg.exe ($1)"
}
install_app "first install"

# A daemon runs from the installed smurg.exe, as when the app started it; a second install must still succeed.
state="$work/state"
mkdir "$state"
daemon_pid=
stop_daemon() {
  [ -n "$daemon_pid" ] || return 0
  SMURG_HOME="$(cygpath -w "$state")" "$inst/smurg.exe" stop </dev/null >/dev/null 2>&1 || true
  for _ in $(seq 1 100); do
    kill -0 "$daemon_pid" 2>/dev/null || break
    sleep 0.1
  done
  kill "$daemon_pid" 2>/dev/null || true
  daemon_pid=
}
trap 'stop_daemon; rm -rf "$work"' EXIT
env -u CLAUDECODE SMURG_HOME="$(cygpath -w "$state")" SMURG_CLAUDE_BIN=smurg-test-no-such-claude \
  SMURG_CODEX_BIN=smurg-test-no-such-codex SMURG_AGY_BIN=smurg-test-no-such-agy \
  "$inst/smurg.exe" daemon </dev/null >"$work/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 300); do
  [ -s "$state/run/daemon.sock" ] && break
  kill -0 "$daemon_pid" 2>/dev/null || fail "the installed smurg.exe daemon ended at once: $(cat "$work/daemon.log")"
  sleep 0.1
done
[ -s "$state/run/daemon.sock" ] || fail "the installed smurg.exe daemon wrote no address in 30 s: $(cat "$work/daemon.log")"
install_app "second install, with the daemon running from the installed smurg.exe"
shopt -s nullglob
aside=("$inst"/smurg.exe.*.old)
shopt -u nullglob
[ "${#aside[@]}" -eq 1 ] || fail "the second install did not set the running smurg.exe aside: ${aside[*]:-none}"
echo "release-collect-windows: a second install with a running daemon set ${aside[0]##*/} aside"
stop_daemon

MSYS2_ARG_CONV_EXCL='*' "$inst/uninstall.exe" /S "_?=$inst_w" || fail "the uninstaller failed"
for f in smurg-desktop.exe smurg.exe "${aside[0]##*/}"; do
  [ ! -e "$inst/$f" ] || fail "the uninstaller left $f"
done
echo "release-collect-windows: the installer installs, installs again over a running daemon, and uninstalls"

cp "$setup" "$out/smurg-desktop-$version-$target-setup.exe"
echo "release-collect-windows: $target:"
ls -l "$out"
