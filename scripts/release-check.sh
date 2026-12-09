#!/usr/bin/env bash
# Checks, before a release is built, that everything that names the version agrees with it:
#   scripts/release-check.sh X.Y.Z [--undated-ok]
# - the Cargo workspace (Cargo.toml, [workspace.package]) and the Tauri shell (apps/desktop/src-tauri/Cargo.toml);
# - package.json at the root, in apps/desktop/ui and in apps/desktop/e2e, and apps/desktop/src-tauri/tauri.conf.json;
# - the documents that say which version they are about: the Status line of README.md and README.zh-TW.md, and the
#   first line of docs/STATUS.md and docs/zh-TW/STATUS.md (not for a version with a pre-release part);
# - CHANGELOG.md has the section `## [X.Y.Z] - YYYY-MM-DD` (a version's section is its release notes).
#   With --undated-ok (a dry run before the release day) a section `## [X.Y.Z] (unreleased)` only warns.
# Prints every problem it finds and exits 1 when there is one. Needs bash, grep, sed and node. It changes nothing.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

version="${1:-}"
undated_ok=0
[ "${2:-}" = "--undated-ok" ] && undated_ok=1
if ! [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  echo "usage: scripts/release-check.sh X.Y.Z [--undated-ok]" >&2
  exit 2
fi

problems=0
problem() {
  echo "release-check: $1" >&2
  problems=$((problems + 1))
}

# The first `version = "..."` line after a section header in a Cargo.toml.
toml_version() { # file, section header
  sed -n "/^\[$2\]/,/^\[/p" "$1" | sed -n 's/^version = "\(.*\)"$/\1/p' | head -n 1
}
expect() { # what, found
  [ "$2" = "$version" ] || problem "$1 says \"$2\", not \"$version\""
}

expect "Cargo.toml [workspace.package] version" "$(toml_version Cargo.toml 'workspace\.package')"
expect "apps/desktop/src-tauri/Cargo.toml [package] version" "$(toml_version apps/desktop/src-tauri/Cargo.toml 'package')"
for file in package.json apps/desktop/ui/package.json apps/desktop/e2e/package.json apps/desktop/src-tauri/tauri.conf.json; do
  expect "$file version" "$(node -p 'JSON.parse(require("node:fs").readFileSync(process.argv[1], "utf8")).version ?? ""' "$file")"
done

# The documents name the released version in one fixed sentence each. A pre-release leaves them as they are.
names() { # file, the sentence with the version in it
  grep -Fq -- "$2" "$1" || problem "$1 does not say \"$2\""
}
if [[ "$version" != *-* ]]; then
  names README.md "**Version $version.**"
  names README.zh-TW.md "**$version 版。**"
  names docs/STATUS.md "For version $version and the code on \`main\`."
  names docs/zh-TW/STATUS.md "這裡說的是 $version 版和 \`main\` 上的程式。"
fi

escaped="${version//./\\.}"
if grep -Eq "^## \[$escaped\] - [0-9]{4}-[0-9]{2}-[0-9]{2}\$" CHANGELOG.md; then
  :
elif grep -Eq "^## \[$escaped\]" CHANGELOG.md; then
  if [ "$undated_ok" = 1 ]; then
    echo "release-check: warning: CHANGELOG.md has a section for $version without a date (\`## [$version] - YYYY-MM-DD\`)" >&2
  else
    problem "CHANGELOG.md has a section for $version, but its heading is not \`## [$version] - YYYY-MM-DD\`"
  fi
else
  problem "CHANGELOG.md has no section \`## [$version] - YYYY-MM-DD\`"
fi

if [ "$problems" -gt 0 ]; then
  echo "release-check: $problems problem(s); nothing was built" >&2
  exit 1
fi
echo "release-check: $version is named the same everywhere"
