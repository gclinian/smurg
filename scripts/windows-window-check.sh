#!/usr/bin/env bash
# Opens the desktop app's window once on Windows and looks at it, without a person:
#   scripts/windows-window-check.sh <smurg-desktop.exe> <screenshot.png>
# On the windows-2025 release runner (Git Bash), after `tauri build`: the app's executable and the smurg.exe beside
# it (apps/desktop/src-tauri/target/release). It drives the app through Microsoft Edge WebDriver (msedgedriver,
# which the runner image carries; $EDGEWEBDRIVER names its folder), the way tauri-driver does on Windows: a
# session with `browserName: webview2` and the app as `ms:edgeOptions.binary`. Node (for JSON) and curl must be on
# PATH.
# Checks (each failure names itself and exits 1): the window opens and its title is "smurg"; the interface renders
# text; the app starts a daemon of its own in the state folder of this check (SMURG_HOME), which then answers
# `smurg status`. It saves a picture of the window, closes the app and stops that daemon.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

app="${1:-}"
shot="${2:-}"
if [ -z "$app" ] || [ ! -f "$app" ] || [ -z "$shot" ]; then
  echo "usage: scripts/windows-window-check.sh <smurg-desktop.exe> <screenshot.png>" >&2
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

driver=""
for d in "${EDGEWEBDRIVER:-}" "/c/SeleniumWebDrivers/EdgeDriver"; do
  [ -n "$d" ] || continue
  d="$(cygpath -u "$d")"
  if [ -f "$d/msedgedriver.exe" ]; then
    driver="$d/msedgedriver.exe"
    break
  fi
done
[ -n "$driver" ] || fail "no msedgedriver.exe (\$EDGEWEBDRIVER, C:\\SeleniumWebDrivers\\EdgeDriver)"
smurg="$(dirname "$app")/smurg.exe"
[ -f "$smurg" ] || fail "$smurg is missing (the app starts the daemon from the smurg.exe beside it)"

work="$(mktemp -d)"
state="$work/state"
mkdir "$state"
state_w="$(cygpath -w "$state")"
port=9515
base="http://127.0.0.1:$port"
driver_pid=
session=
cleanup() {
  if [ -n "$session" ]; then curl -s -X DELETE "$base/session/$session" >/dev/null 2>&1 || true; fi
  if [ -n "$driver_pid" ]; then kill "$driver_pid" 2>/dev/null || true; fi
  SMURG_HOME="$state_w" "$smurg" stop </dev/null >/dev/null 2>&1 || true
  sleep 1
  rm -rf "$work" 2>/dev/null || true
}
trap cleanup EXIT

# A value of a JSON answer: node prints `value` of the answer's path, or nothing.
json() { # path (JavaScript after `v`), answer
  node -e 'let v = JSON.parse(process.argv[2]); try { v = eval("v" + process.argv[1]); } catch { v = undefined; } if (v !== undefined && v !== null) process.stdout.write(typeof v === "string" ? v : JSON.stringify(v));' "$1" "$2"
}

# The app inherits the driver's environment: its own state folder, and no agent program under these names.
SMURG_HOME="$state_w" SMURG_CLAUDE_BIN=smurg-test-no-such-claude SMURG_CODEX_BIN=smurg-test-no-such-codex \
  SMURG_AGY_BIN=smurg-test-no-such-agy "$driver" --port="$port" >"$work/driver.log" 2>&1 &
driver_pid=$!
for _ in $(seq 1 100); do
  [ "$(json '.value.ready' "$(curl -s "$base/status" || true)")" = true ] && break
  sleep 0.2
done
[ "$(json '.value.ready' "$(curl -s "$base/status" || true)")" = true ] || fail "msedgedriver did not start: $(cat "$work/driver.log")"
echo "windows-window-check: $("$driver" --version)"

app_w="$(cygpath -aw "$app")"
caps="$(node -e 'process.stdout.write(JSON.stringify({capabilities: {alwaysMatch: {browserName: "webview2", "ms:edgeChromium": true, "ms:edgeOptions": {binary: process.argv[1], args: []}}}}))' "$app_w")"
answer="$(curl -s -X POST -H 'Content-Type: application/json' -d "$caps" "$base/session")"
session="$(json '.value.sessionId' "$answer")"
[ -n "$session" ] || fail "no WebDriver session with the app: $answer"

title=""
for _ in $(seq 1 100); do
  title="$(json '.value' "$(curl -s "$base/session/$session/title")")"
  [ "$title" = smurg ] && break
  sleep 0.2
done
[ "$title" = smurg ] || fail "the window's title is \"$title\", not smurg"
echo "windows-window-check: the window is open, its title is \"$title\""

run_js() { # script
  local body
  body="$(node -e 'process.stdout.write(JSON.stringify({script: process.argv[1], args: []}))' "$1")"
  json '.value' "$(curl -s -X POST -H 'Content-Type: application/json' -d "$body" "$base/session/$session/execute/sync")"
}
text=""
for _ in $(seq 1 150); do
  text="$(run_js 'return document.body ? document.body.innerText.trim() : "";')"
  [ -n "$text" ] && break
  sleep 0.2
done
[ -n "$text" ] || fail "the interface shows no text in 30 s"
echo "windows-window-check: the interface shows: $(printf '%s' "$text" | tr '\r\n' '  ' | cut -c1-200)"

# The app finds no daemon in its new state folder and starts one from the smurg.exe beside it.
for _ in $(seq 1 300); do
  SMURG_HOME="$state_w" "$smurg" status </dev/null >/dev/null 2>&1 && break
  sleep 0.2
done
status="$(SMURG_HOME="$state_w" "$smurg" status </dev/null 2>&1)" || fail "the app started no daemon in 60 s: $status"
echo "windows-window-check: the app started the daemon: $(printf '%s' "$status" | head -n 1)"

# Give the interface a moment to show the connected state, then a picture of the window.
sleep 3
picture="$(json '.value' "$(curl -s "$base/session/$session/screenshot")")"
[ -n "$picture" ] || fail "no picture of the window"
mkdir -p "$(dirname "$shot")"
printf '%s' "$picture" | base64 -d >"$shot" || fail "the picture could not be decoded"
echo "windows-window-check: a picture of the window is in $shot"
