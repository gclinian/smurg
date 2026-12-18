#!/usr/bin/env bash
# Writes <dir>/SHA256SUMS for every file in <dir> and prints a release's notes (Markdown) to stdout:
#   scripts/release-notes.sh X.Y.Z <dir> >release-notes.md
# The notes are the section of CHANGELOG.md for the version, how to install, and the checksums.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

version="${1:-}"
dir="${2:-}"
if [ -z "$version" ] || [ ! -d "$dir" ]; then
  echo "usage: scripts/release-notes.sh X.Y.Z <dir>" >&2
  exit 2
fi

sum() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$@"; else shasum -a 256 "$@"; fi
}
(
  cd "$dir"
  rm -f SHA256SUMS
  files=()
  for f in *; do [ -f "$f" ] && files+=("$f"); done
  [ "${#files[@]}" -gt 0 ] || { echo "release-notes: $dir is empty" >&2; exit 1; }
  sum "${files[@]}" >SHA256SUMS
)

# The lines of the version's section, without its heading; stops at the next version's heading.
section="$(awk -v want="## [$version]" '
  index($0, want) == 1 { inside = 1; next }
  inside && /^## \[/ { exit }
  inside { print }
' CHANGELOG.md)"
[ -n "${section//[[:space:]]/}" ] || { echo "release-notes: CHANGELOG.md has no text for $version" >&2; exit 1; }

base="https://github.com/gclinian/smurg/releases/download/v$version"
cat <<EOF
$section

## Install

You watch and work in your browser, at https://web.smurg.ai (log in with Google; nothing to install there).
Each computer that runs agents needs the \`smurg\` command, with Claude Code (\`claude\`), Codex or Antigravity,
and git. It runs on Linux, macOS and Windows (Windows is new and tested only by automated checks).

**On macOS or Linux**, one line puts this version in \`~/.local/bin\`, after checking it against \`SHA256SUMS\`:

\`\`\`sh
curl -fsSL https://smurg.ai/install.sh | SMURG_VERSION=$version sh
\`\`\`

Or paste the install line into Claude Code; it runs \`smurg setup\` for you.

Or unpack \`smurg-$version-<target>.tar.gz\` yourself and put \`smurg\` on your \`PATH\`, for example:

\`\`\`sh
curl -fsSLO $base/smurg-$version-linux-x64.tar.gz
tar -xzf smurg-$version-linux-x64.tar.gz
install -m 755 smurg-$version-linux-x64/smurg ~/.local/bin/smurg
\`\`\`

**On Windows**, in PowerShell, one line puts the newest \`smurg.exe\` in \`%USERPROFILE%\\.local\\bin\` and on
your \`PATH\`, after checking it against \`SHA256SUMS\`:

\`\`\`powershell
irm https://smurg.ai/install.ps1 | iex
\`\`\`

(For this version exactly, run \`\$env:SMURG_VERSION = '$version'\` first.) Or unpack
[smurg-$version-windows-x64.zip]($base/smurg-$version-windows-x64.zip) yourself (x64; it needs no Visual C++
runtime) and put \`smurg.exe\` on your \`PATH\`.

Computers meet through a relay. The default is the shared relay \`https://relay.smurg.ai\` (login with Google),
which a maintainer deploys by hand. You can also use a relay of your own (\`smurg login --relay <origin>\`) or
the dev relay ([docs/TRY-FROM-SOURCE.md](https://github.com/gclinian/smurg/blob/main/docs/TRY-FROM-SOURCE.md)).

There is no desktop app any more: 0.10.0 was its last version, and the page in the browser replaces it.

The licenses of everything smurg is built from are in \`THIRD-PARTY-NOTICES.txt\` (in each archive and below).

## Checksums (sha256)

\`\`\`
$(cat "$dir/SHA256SUMS")
\`\`\`
EOF
