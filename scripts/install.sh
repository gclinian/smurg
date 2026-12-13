#!/bin/sh
# Installs the `smurg` command on Linux or macOS. One line:
#
#   curl -fsSL https://smurg.ai/install.sh | sh
#
# What it does:
#   1. finds the newest release (the address GitHub redirects `releases/latest` to), or takes SMURG_VERSION;
#   2. downloads that release's `smurg-X.Y.Z-<target>.tar.gz` for this computer and its `SHA256SUMS`, and stops
#      unless the file's SHA-256 is the one listed (no checksum tool, no entry or another sum: nothing is installed);
#   3. runs the downloaded `smurg version` and stops unless it answers with that version (a build that this
#      computer cannot run is not installed);
#   4. puts it at <dir>/smurg (mode 755), replacing an older one in one step, and says what to do next.
# It writes <dir>/smurg and a temporary folder, nothing else: no sudo, no package, no shell profile. It contacts
# the release address and nothing else.
#
# Settings (environment variables; with the one line: `curl -fsSL https://smurg.ai/install.sh | SMURG_VERSION=0.8.3 sh`):
#   SMURG_VERSION       the version to install, X.Y.Z (default: the newest release)
#   SMURG_INSTALL_DIR   where `smurg` goes (default: ~/.local/bin)
#   SMURG_UPDATE        set by `smurg update` to the version that runs: nothing is installed unless the release
#                       is newer, and the closing lines for a first install are left out
#   SMURG_UPDATE_CHECK  with SMURG_UPDATE: only say whether a newer release exists
#   SMURG_RELEASES      the address of the releases (default: https://github.com/gclinian/smurg/releases); another
#                       address must hold the same files at `download/vX.Y.Z/<file>` and redirect `latest` to
#                       `tag/vX.Y.Z`
#
# Only the command is installed. The desktop app (which carries the command too) is at https://smurg.ai.
# From 0.8.3 the Linux command is a static program: it runs on any Linux of its processor, whatever the libc.
# The 0.8.0 to 0.8.2 builds are linked to glibc 2.39 (they warn on an older glibc and fail below 2.34).
#
# Written for POSIX sh (dash, bash, zsh as sh, the /bin/sh of macOS). Everything runs from `main` on the last
# line, so a download that the network cut short runs nothing.
set -eu

RELEASES_DEFAULT='https://github.com/gclinian/smurg/releases'
FIRST_MINOR=8 # 0.8.0 is the first release whose files have these names

say() { printf '%s\n' "$*"; }
fail() {
  printf 'smurg install: %s\n' "$*" >&2
  exit 1
}

# fetch URL FILE: downloads URL into FILE. https only, unless the releases address itself is another kind (a test).
fetch() {
  case "$releases" in
    https://*) curl --fail --silent --show-error --location --retry 2 --proto '=https' --tlsv1.2 -o "$2" "$1" ;;
    *) curl --fail --silent --show-error --location -o "$2" "$1" ;;
  esac
}

# The address a request for URL ends at, after every redirect.
final_address() {
  case "$releases" in
    https://*)
      curl --fail --silent --show-error --location --retry 2 --proto '=https' --tlsv1.2 \
        --head -o /dev/null -w '%{url_effective}' "$1"
      ;;
    *) curl --fail --silent --show-error --location --head -o /dev/null -w '%{url_effective}' "$1" ;;
  esac
}

# True for X.Y.Z: three plain numbers.
is_version() {
  case "$1" in
    '' | *[!0-9.]* | .* | *. | *..* | *.*.*.*) return 1 ;;
    *.*.*) return 0 ;;
    *) return 1 ;;
  esac
}

# Prints the SHA-256 of a file, or nothing when this computer has no tool for it.
sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  elif command -v openssl >/dev/null 2>&1; then
    openssl dgst -sha256 -r "$1" | awk '{print $1}'
  fi
}

# Sets $target: linux-x64, linux-arm64, darwin-arm64 or darwin-x64.
pick_target() {
  system="$(uname -s)"
  machine="$(uname -m)"
  case "$system" in
    Linux) os=linux ;;
    Darwin) os=darwin ;;
    *) fail "this installer is for Linux and macOS (this is $system). On Windows, run in PowerShell: irm https://smurg.ai/install.ps1 | iex" ;;
  esac
  case "$machine" in
    x86_64 | amd64) arch=x64 ;;
    aarch64 | arm64) arch=arm64 ;;
    *) fail "there is no smurg for this processor ($machine): the builds are for x86-64 and 64-bit ARM" ;;
  esac
  # A shell that Rosetta translates on Apple silicon says x86_64: the computer runs the arm64 build.
  if [ "$os" = darwin ] && [ "$arch" = x64 ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || true)" = 1 ]; then
    arch=arm64
  fi
  target="$os-$arch"
}

# newer A B: true when version A is above version B (both X.Y.Z).
newer() {
  a1="${1%%.*}" a2="${1#*.}" a3="${1##*.}"
  a2="${a2%%.*}"
  b1="${2%%.*}" b2="${2#*.}" b3="${2##*.}"
  b2="${b2%%.*}"
  [ "$a1" -gt "$b1" ] && return 0
  [ "$a1" -lt "$b1" ] && return 1
  [ "$a2" -gt "$b2" ] && return 0
  [ "$a2" -lt "$b2" ] && return 1
  [ "$a3" -gt "$b3" ]
}

main() {
  releases="${SMURG_RELEASES:-$RELEASES_DEFAULT}"
  releases="${releases%/}"
  dir="${SMURG_INSTALL_DIR:-}"
  if [ -z "$dir" ]; then
    [ -n "${HOME:-}" ] || fail 'HOME is not set: name the folder with SMURG_INSTALL_DIR'
    dir="$HOME/.local/bin"
  fi
  case "$dir" in
    /*) ;;
    *) fail "SMURG_INSTALL_DIR must be a full path (it is \"$dir\")" ;;
  esac

  command -v curl >/dev/null 2>&1 || fail 'curl is needed'
  command -v tar >/dev/null 2>&1 || fail 'tar is needed'
  pick_target

  version="${SMURG_VERSION:-}"
  version="${version#v}"
  if [ -z "$version" ]; then
    latest="$(final_address "$releases/latest")" || fail "the newest release could not be found at $releases/latest"
    case "$latest" in
      */tag/v*) version="${latest##*/tag/v}" ;;
      *) fail "the newest release could not be read from \"$latest\"" ;;
    esac
    is_version "$version" || fail "the newest release has no plain version (\"$version\")"
  else
    is_version "$version" || fail "SMURG_VERSION must be like 0.8.3 (it is \"$version\")"
  fi
  major="${version%%.*}"
  minor="${version#*.}"
  minor="${minor%%.*}"
  if [ "$major" -eq 0 ] && [ "$minor" -lt "$FIRST_MINOR" ]; then
    fail "this installer is for smurg 0.$FIRST_MINOR.0 and later, not $version"
  fi

  # `smurg update`: only a newer release is installed.
  update="${SMURG_UPDATE:-}"
  if [ -n "$update" ]; then
    is_version "$update" || fail "SMURG_UPDATE must be like 0.8.3 (it is \"$update\")"
    if [ -z "${SMURG_VERSION:-}" ] && ! newer "$version" "$update"; then
      say "Up to date: smurg $update (the newest release is $version)"
      exit 0
    fi
    if [ -n "${SMURG_UPDATE_CHECK:-}" ]; then
      say "Available: smurg $version (this is $update). To install it: smurg update"
      exit 0
    fi
  fi

  name="smurg-$version-$target"
  work="$(mktemp -d)"
  # shellcheck disable=SC2064 # the folder's name is fixed now, on purpose
  trap "rm -rf '$work'" EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM

  say "Downloading smurg $version for $target..."
  fetch "$releases/download/v$version/$name.tar.gz" "$work/$name.tar.gz" ||
    fail "$name.tar.gz could not be downloaded from $releases/download/v$version/"
  fetch "$releases/download/v$version/SHA256SUMS" "$work/SHA256SUMS" ||
    fail "SHA256SUMS could not be downloaded from $releases/download/v$version/"

  listed="$(awk -v file="$name.tar.gz" '$2 == file { print $1; exit }' "$work/SHA256SUMS")"
  [ -n "$listed" ] || fail "SHA256SUMS of $version does not list $name.tar.gz: nothing was installed"
  found="$(sha256_of "$work/$name.tar.gz")"
  [ -n "$found" ] || fail 'no tool for SHA-256 here (sha256sum, shasum or openssl): nothing was installed'
  [ "$found" = "$listed" ] ||
    fail "the checksum of $name.tar.gz is $found, but SHA256SUMS lists $listed: nothing was installed"

  tar -xzf "$work/$name.tar.gz" -C "$work" || fail "$name.tar.gz could not be unpacked"
  new="$work/$name/smurg"
  [ -f "$new" ] || fail "$name.tar.gz has no $name/smurg"
  chmod 755 "$new"

  # The downloaded program must run here and be the version asked for. (`smurg version` answers everywhere, also
  # inside a Claude Code session.)
  if line="$("$new" version 2>"$work/version.err")"; then
    line="$(printf '%s\n' "$line" | head -n 1)"
    case "$line" in
      "smurg $version" | "smurg $version "*) ;;
      *) fail "the downloaded program says \"$line\", not smurg $version: nothing was installed" ;;
    esac
  else
    cat "$work/version.err" >&2
    fail 'this build of smurg does not run on this computer: nothing was installed'
  fi

  mkdir -p "$dir" || fail "the folder $dir could not be made"
  had=no
  [ -e "$dir/smurg" ] && had=yes
  # A copy beside the old one, then one rename: a daemon that runs the old file is not disturbed, and no moment
  # exists at which <dir>/smurg is half written.
  part="$dir/.smurg.$$.part"
  cp "$new" "$part" || fail "$dir is not writable"
  chmod 755 "$part"
  mv -f "$part" "$dir/smurg" || {
    rm -f "$part"
    fail "$dir/smurg could not be replaced"
  }

  say "Installed: $dir/smurg ($line)"
  # `smurg update` says the rest itself: it knows the daemon and its sessions.
  [ -z "$update" ] || exit 0

  # `smurg status` answers 0 only when a daemon runs (3 when none does).
  if [ "$had" = yes ] && "$dir/smurg" status >/dev/null 2>&1; then
    say ''
    if [ -n "${CLAUDECODE:-}" ]; then
      # Stopping the daemon ends sessions; a Claude Code leaves that to its user.
      say 'A smurg daemon is running. It stays the version it was started as. Ask your user before'
      say 'restarting it: smurg setup says how.'
    else
      say 'A smurg daemon is running. It stays the version it was started as. To use this one, stop it'
      say "(smurg stop: its sessions end) and start it again."
    fi
  fi

  first="$(command -v smurg 2>/dev/null || true)"
  case ":${PATH:-}:" in
    *":$dir:"*)
      if [ -n "$first" ] && [ "$first" != "$dir/smurg" ]; then
        say ''
        say "Another smurg comes first on your PATH: $first"
      fi
      ;;
    *)
      say ''
      if [ -n "${CLAUDECODE:-}" ]; then
        # A Claude Code does not change its user's shell profile; it uses the full path.
        say "$dir is not on PATH here: use the full path $dir/smurg. Your user can add it to PATH in"
        say "their shell's profile."
      else
        # The file a new terminal of this person's shell reads; other shells have other files and other words.
        shell="${SHELL:-}"
        case "${shell##*/}" in
          zsh) profile="$HOME/.zshrc" ;;
          bash) if [ "$os" = darwin ]; then profile="$HOME/.bash_profile"; else profile="$HOME/.bashrc"; fi ;;
          *) profile='' ;;
        esac
        if [ -n "$profile" ]; then
          say "$dir is not on your PATH. To add it, run this and open a new terminal:"
          say "  echo 'export PATH=\"$dir:\$PATH\"' >> $profile"
        else
          say "$dir is not on your PATH. Add it in your shell's profile (for sh: export PATH=\"$dir:\$PATH\"),"
          say 'then open a new terminal.'
        fi
      fi
      ;;
  esac

  say ''
  if [ -n "${CLAUDECODE:-}" ]; then
    say "Next (for Claude Code): run $dir/smurg setup and do what its Next line says;"
    say "run it again after each step. The guide: $dir/smurg skills get smurg --reference references/setup.md"
  else
    say "Next: $dir/smurg setup   (it starts smurg, logs this computer in and says what is left)"
    say 'Or paste the install line into Claude Code: it runs smurg setup for you.'
  fi
  say 'The guide: https://github.com/gclinian/smurg#readme'
}

main "$@"
