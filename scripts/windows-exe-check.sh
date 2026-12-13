#!/usr/bin/env bash
# Checks a Windows executable without running it, and prints the DLLs it imports:
#   scripts/windows-exe-check.sh [--gui] <file.exe>
# - it is a PE32+ program for x86-64 (machine 0x8664), not a DLL; a console program (smurg.exe), or with --gui a
#   program with a window and no console (the desktop app, smurg-desktop.exe);
# - none of the DLLs it imports (normally or delay-loaded) is a C runtime that a Windows computer may lack:
#   vcruntime*.dll and msvcp*.dll (the Visual C++ redistributable), msvcr*.dll, the MinGW ones (libgcc_s*,
#   libstdc++*, libwinpthread*), nor api-ms-win-crt-*.dll and ucrtbase.dll, which a build with the C runtime
#   linked in (-C target-feature=+crt-static) never imports. With --gui the Universal C Runtime
#   (api-ms-win-crt-*.dll, ucrtbase.dll) is allowed: it is part of Windows 10 and 11, and Tauri links only the
#   Visual C++ runtime into the app (tauri.conf.json, build.windows.staticVCRuntime, on by default).
# It reads the file with bash, od and dd only: Git Bash on the Windows runner has them (Git for Windows carries
# coreutils), and so do Linux and macOS, where its tests run (crates/smurg-site/tests/release.rs). The Visual Studio
# tools (dumpbin) are not on Git Bash's PATH there, and `file` is not certain to be.
# Exits 1 and names the problem; exits 2 on wrong use.
set -euo pipefail

gui=0
if [ "${1:-}" = "--gui" ]; then
  gui=1
  shift
fi
exe="${1:-}"
if [ -z "$exe" ] || [ ! -f "$exe" ]; then
  echo "usage: scripts/windows-exe-check.sh [--gui] <file.exe>" >&2
  exit 2
fi

fail() {
  echo "windows-exe-check: $exe: $1" >&2
  exit 1
}

size="$(wc -c <"$exe" | tr -d ' ')"

# The unsigned little-endian number of $2 bytes (1, 2 or 4) at offset $1. A call is always the whole right side of
# an assignment, so that a failure in it stops the script (set -e).
num() {
  local at="$1" n="$2" v=0 i
  local -a b
  if [ "$at" -lt 0 ] || [ $((at + n)) -gt "$size" ]; then
    fail "it is cut short or damaged (a read at offset $at is past its end)"
  fi
  read -r -a b <<<"$(od -An -v -tu1 -j "$at" -N "$n" "$exe")"
  [ "${#b[@]}" -eq "$n" ] || fail "cannot read $n bytes at offset $at"
  for ((i = n - 1; i >= 0; i--)); do v=$((v * 256 + b[i])); done
  echo "$v"
}

# The text that ends with a zero byte at offset $1 (at most 255 bytes: a DLL name).
cstring() {
  local text
  text="$(dd if="$exe" bs=1 skip="$1" count=256 2>/dev/null | tr '\0' '\n')"
  printf '%s\n' "${text%%$'\n'*}"
}

mz="$(num 0 2)"
[ "$mz" -eq $((0x5A4D)) ] || fail "it is not a Windows program (no MZ header)"
pe="$(num 60 4)"
sig="$(num "$pe" 4)"
[ "$sig" -eq $((0x4550)) ] || fail "it is not a Windows program (no PE header)"
machine="$(num $((pe + 4)) 2)"
[ "$machine" -eq $((0x8664)) ] || fail "it is not for x86-64 (machine 0x$(printf '%04x' "$machine"))"
sections="$(num $((pe + 6)) 2)"
optional_size="$(num $((pe + 20)) 2)"
characteristics="$(num $((pe + 22)) 2)"
[ $((characteristics & 0x0002)) -ne 0 ] || fail "it is not marked as an executable image"
[ $((characteristics & 0x2000)) -eq 0 ] || fail "it is a DLL, not a program"
opt=$((pe + 24))
magic="$(num "$opt" 2)"
[ "$magic" -eq $((0x20b)) ] || fail "it is not PE32+ (a 64-bit program): magic 0x$(printf '%x' "$magic")"
subsystem="$(num $((opt + 68)) 2)"
if [ "$gui" = 1 ]; then
  [ "$subsystem" -eq 2 ] || fail "it is not a program with a window (subsystem $subsystem, not 2)"
else
  [ "$subsystem" -eq 3 ] || fail "it is not a console program (subsystem $subsystem)"
fi
directories="$(num $((opt + 108)) 4)"

# The sections, to turn an address in memory (RVA) into an offset in the file.
section_va=()
section_span=()
section_raw=()
table=$((opt + optional_size))
for ((s = 0; s < sections; s++)); do
  at=$((table + s * 40))
  virtual_size="$(num $((at + 8)) 4)"
  va="$(num $((at + 12)) 4)"
  raw_size="$(num $((at + 16)) 4)"
  raw="$(num $((at + 20)) 4)"
  span="$virtual_size"
  [ "$raw_size" -gt "$span" ] && span="$raw_size"
  section_va+=("$va")
  section_span+=("$span")
  section_raw+=("$raw")
done

offset_of() { # rva
  local s
  for ((s = 0; s < ${#section_va[@]}; s++)); do
    if [ "$1" -ge "${section_va[s]}" ] && [ "$1" -lt $((section_va[s] + section_span[s])) ]; then
      echo $(($1 - section_va[s] + section_raw[s]))
      return 0
    fi
  done
  fail "the address 0x$(printf '%x' "$1") is in no section"
}

dlls=()
# The import table (data directory 1): descriptors of 20 bytes, the DLL's name at +12, ended by one of zeros.
# The delay-load table (data directory 13): descriptors of 32 bytes, the name at +4.
for spec in "1 20 12" "13 32 4"; do
  read -r index width name_at <<<"$spec"
  [ "$directories" -gt "$index" ] || continue
  rva="$(num $((opt + 112 + index * 8)) 4)"
  [ "$rva" -ne 0 ] || continue
  at="$(offset_of "$rva")"
  for ((d = 0; d < 4096; d++)); do
    name_rva="$(num $((at + d * width + name_at)) 4)"
    [ "$name_rva" -ne 0 ] || break
    name_offset="$(offset_of "$name_rva")"
    dlls+=("$(cstring "$name_offset")")
  done
done

# ${a[@]+...}: an empty array is "unbound" to set -u in the bash 3.2 of macOS.
for dll in ${dlls[@]+"${dlls[@]}"}; do
  lower="$(printf '%s' "$dll" | tr '[:upper:]' '[:lower:]')"
  case "$lower" in
    ucrtbase* | api-ms-win-crt-*)
      [ "$gui" = 1 ] || fail "it needs $dll: the C runtime is not linked in (build with -C target-feature=+crt-static)"
      ;;
    vcruntime* | msvcp* | msvcr* | libgcc_s* | libstdc++* | libwinpthread*)
      fail "it needs $dll: the C runtime is not linked in (build with -C target-feature=+crt-static)"
      ;;
  esac
done

if [ "$gui" = 1 ]; then kind="program with a window"; else kind="console program"; fi
echo "x86-64 $kind; imports: ${dlls[*]:-nothing}"
