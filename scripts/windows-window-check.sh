#!/usr/bin/env bash
# Opens the desktop app's window once on Windows, without a person:
#   scripts/windows-window-check.sh <smurg-desktop.exe> <picture.png>
# On the windows-2025 release runner (Git Bash), after `tauri build`: the app's executable, with the smurg.exe
# that Tauri copies beside it (apps/desktop/src-tauri/target/release).
# Checks (each failure names itself and exits 1): the app starts and keeps running, and shows a window titled
# "smurg"; the app starts a daemon of its own from the smurg.exe beside it, in the state folder of this check
# (SMURG_HOME), which then answers `smurg status`. It saves a picture of the screen, which a person looks at: what
# the interface shows is not checked here. Then it closes the app and stops that daemon.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

app="${1:-}"
shot="${2:-}"
if [ -z "$app" ] || [ ! -f "$app" ] || [ -z "$shot" ]; then
  echo "usage: scripts/windows-window-check.sh <smurg-desktop.exe> <picture.png>" >&2
  exit 2
fi

fail() {
  echo "windows-window-check: $1" >&2
  exit 1
}

case "$(uname -s)" in
  MINGW* | MSYS* | CYGWIN*) ;;
  *) fail "the window is checked on Windows (Git Bash), this is $(uname -s)" ;;
esac

smurg="$(dirname "$app")/smurg.exe"
[ -f "$smurg" ] || fail "$smurg is missing (the app starts the daemon from the smurg.exe beside it)"

work="$(mktemp -d)"
mkdir "$work/state"
# The app and the daemon it starts get this environment: their own state folder, no agent under these names.
export SMURG_HOME
SMURG_HOME="$(cygpath -aw "$work/state")"
export SMURG_CLAUDE_BIN=smurg-test-no-such-claude SMURG_CODEX_BIN=smurg-test-no-such-codex
export SMURG_AGY_BIN=smurg-test-no-such-agy
unset CLAUDECODE

pwsh_run() { # script: Windows PowerShell, which the runner image carries
  powershell.exe -NoLogo -NoProfile -NonInteractive -Command "\$ErrorActionPreference = 'Stop'; $1"
}

app_pid=
cleanup() {
  if [ -n "$app_pid" ]; then pwsh_run "Stop-Process -Id $app_pid -Force -ErrorAction SilentlyContinue" || true; fi
  "$smurg" stop </dev/null >/dev/null 2>&1 || true
  sleep 1
  rm -rf "$work" 2>/dev/null || true
}
trap cleanup EXIT

app_w="$(cygpath -aw "$app")"
app_pid="$(pwsh_run "(Start-Process -FilePath '$app_w' -PassThru).Id" | tr -d '\r')"
[ -n "$app_pid" ] || fail "the app did not start"
echo "windows-window-check: the app runs (process $app_pid)"

# The title of the app's main window, once it has one; "exited" when the process is gone.
title=""
for _ in $(seq 1 120); do
  title="$(pwsh_run "\$p = Get-Process -Id $app_pid -ErrorAction SilentlyContinue; if (\$p) { \$p.MainWindowTitle } else { 'exited' }" | tr -d '\r')"
  [ "$title" = exited ] && fail "the app ended before it showed a window"
  [ -n "$title" ] && break
  sleep 0.5
done
[ "$title" = smurg ] || fail "the app's window is titled \"$title\", not smurg (an empty title: no window in 60 s)"
echo "windows-window-check: the app shows a window titled \"$title\""

# The app finds no daemon in its new state folder and starts one from the smurg.exe beside it.
status=""
for _ in $(seq 1 120); do
  if status="$("$smurg" status </dev/null 2>&1)"; then break; fi
  status=""
  sleep 0.5
done
[ -n "$status" ] || fail "the app started no daemon in 60 s"
echo "windows-window-check: the app started its daemon: $(printf '%s' "$status" | head -n 1 | tr -d '\r')"

# Time for the interface to show that it is connected, then a picture of the screen.
sleep 5
[ "$(pwsh_run "if (Get-Process -Id $app_pid -ErrorAction SilentlyContinue) { 'yes' } else { 'no' }" | tr -d '\r')" = yes ] ||
  fail "the app ended after it started its daemon"
mkdir -p "$(dirname "$shot")"
shot_w="$(cygpath -aw "$shot")"
pwsh_run "Add-Type -AssemblyName System.Windows.Forms, System.Drawing
\$b = [System.Windows.Forms.SystemInformation]::VirtualScreen
\$bmp = New-Object System.Drawing.Bitmap \$b.Width, \$b.Height
\$g = [System.Drawing.Graphics]::FromImage(\$bmp)
\$g.CopyFromScreen(\$b.Left, \$b.Top, 0, 0, \$bmp.Size)
\$bmp.Save('$shot_w', [System.Drawing.Imaging.ImageFormat]::Png)" || fail "no picture of the screen"
echo "windows-window-check: a picture of the screen is in $shot"
