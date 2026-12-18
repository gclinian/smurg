#!/usr/bin/env bash
# The Windows part of scripts/release-collect.sh: on the windows-2025 release runner, in Git Bash, after
#   CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS='-C target-feature=+crt-static' \
#     cargo build --release --locked -p smurg-cli --target x86_64-pc-windows-msvc
# checks the command and packs it, under the name a release uses, into one folder:
#   scripts/release-collect-windows.sh X.Y.Z <out dir>
# File written to <out dir>:
#   smurg-X.Y.Z-windows-x64.zip                  smurg-X.Y.Z-windows-x64/{smurg.exe, LICENSE, NOTICE, THIRD-PARTY-NOTICES.txt}
# Checks (each failure names itself and exits 1): smurg.exe is an x86-64 console program that imports no C runtime
# a Windows computer may lack (scripts/windows-exe-check.sh) and says the version; the zip, unpacked by
# PowerShell's own Expand-Archive (what a person uses; scripts/install.ps1 takes smurg.exe out with .NET), holds
# exactly that one folder with those four files, and its smurg.exe is the one that was checked.
# (Until 0.10.0 a release also carried the desktop app's installer; the app was removed in 0.11.0.)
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

echo "release-collect-windows: $target:"
ls -l "$out"
