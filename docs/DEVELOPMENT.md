# Developing smurg

How to build smurg 0.8.0, run its checks and tests, and the rules for working on it. What the product is:
[README](../README.md) and [HOW-IT-WORKS.md](HOW-IT-WORKS.md). The design: [design/v0.8.0/DESIGN.md](design/v0.8.0/DESIGN.md).

## Prerequisites

- A Unix computer (Linux or macOS). The daemon uses Unix sockets and Unix file APIs; there is no Windows support.
- **Rust** as `rust-toolchain.toml` says: the stable channel with `rustfmt`, `clippy` and the target
  `wasm32-unknown-unknown`. rustup installs them on first use in this folder (or run `rustup toolchain install`).
- **git** (worktrees, and the tests make git repositories).
- **Node.js and pnpm**, only for the desktop interface and wrangler, through the repository's own setup. Node 22
  (>= 22.18, see `.nvmrc`) or 24 must be installed (for example with nvm); pnpm is installed into `.tools/`:

  ```sh
  scripts/bootstrap-tools.sh        # the pinned pnpm (package.json "packageManager"), into .tools/
  source scripts/env.sh             # in every shell: Node, the repo's pnpm, tool state kept inside the checkout
  pnpm install
  ```

  `scripts/env.sh` also sets `XDG_CONFIG_HOME` to `.xdg/` (wrangler's state), keeps npm's cache in `.tools/` and
  sets `CI=true` (non-interactive tools).
- **For the Tauri shell on Linux**, the WebKitGTK system libraries (Debian and Ubuntu package names):

  ```sh
  sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev librsvg2-dev libayatana-appindicator3-dev
  ```

  Nothing else in the repository needs them.

You do not need Claude Code or a Claude account to build or to run the tests.

## The layout

The Rust workspace (`Cargo.toml`, `members = ["crates/*"]`):

| Crate | What it is |
|---|---|
| `crates/smurg-proto` | the wire types: ids, the signed roster, invites, the Noise channel, relay frames and tokens, peer messages, the local API types (and their TypeScript export) |
| `crates/smurg-relay-core` | the relay's logic with no I/O: the room, tokens, the device login, the HTTP router; builds natively and for WASM |
| `crates/smurg-relay-dev` | `smurg-relay-dev`, a native relay (tokio) around the core, for development and tests |
| `crates/smurg-relay-worker` | the relay as a Cloudflare Worker (workers-rs, Durable Objects) around the core |
| `crates/smurg-daemon` | the daemon as a library: state, sessions (PTYs), hooks, mail, tasks, grants, inbox, peers, roster, worktrees, the local API, the WebSocket bridge |
| `crates/smurg-files` | the file tree and the shared editor's documents (yrs), with a path guard; the daemon serves them as `files.*` and `doc.*` |
| `crates/smurg-cli` | the `smurg` executable (daemon, people and agent commands, hook entry, the built-in guide in `skill/`) and `smurg-test-claude`, the stand-in for Claude Code used by tests |

The rest:

| Path | What it is |
|---|---|
| `apps/desktop/ui` | the interface: React, Vite, TypeScript, xterm.js, Monaco with Yjs (`@smurg/desktop-ui`) |
| `apps/desktop/e2e` | the end-to-end tests of the interface against two real daemons (`@smurg/desktop-e2e`, playwright-core driving the system Chrome) |
| `apps/desktop/src-tauri` | the Tauri 2 shell (`smurg-desktop`), its own Cargo workspace with its own `Cargo.lock` |
| `apps/site` | smurg.ai. It still describes 0.7.0 and is kept unchanged until it is rewritten. Its tests depend on 0.7.0 packages that were removed, so they do not pass, and no default check (`pnpm check`, `pnpm test`, CI) runs them. |
| `docs/design/v0.8.0` | the design |
| `scripts/env.sh`, `scripts/bootstrap-tools.sh` | the repo-local Node and pnpm setup |
| `scripts/assert-env.mjs` | a guard used by `apps/site`'s scripts |

## The checks

| Command | What it runs |
|---|---|
| `pnpm check:rust` | `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo check -p smurg-relay-worker --target wasm32-unknown-unknown` |
| `pnpm check:ui` | the root `tsc -p tsconfig.json` and the interface's type check, its tests (vitest) and its build |
| `pnpm check` | both |
| `pnpm check:e2e` | the end-to-end tests (below); not part of `pnpm check`, they need Chrome and take about a minute with warm builds |

One at a time:

```sh
cargo test --workspace                                       # every Rust test
cargo test -p smurg-cli --test peers                         # one test file (machines, relay, grants)
cargo check -p smurg-relay-worker --target wasm32-unknown-unknown
pnpm --filter @smurg/desktop-ui typecheck
pnpm --filter @smurg/desktop-ui test
pnpm --filter @smurg/desktop-ui build
pnpm --filter @smurg/desktop-e2e test                       # = pnpm check:e2e
```

CI (`.github/workflows/ci.yml`) runs the Rust checks on `ubuntu-24.04` and `macos-15` (formatting, the WASM check
and the TypeScript drift check on Linux only), the interface checks on `ubuntu-24.04`, and the end-to-end tests on
`ubuntu-24.04` with the runner's Google Chrome. The Tauri shell is not in
CI; test it with `cargo test` in `apps/desktop/src-tauri` (needs the system libraries above).

## How the tests work

- **No real Claude Code.** The daemon runs whatever `SMURG_CLAUDE_BIN` names (default `claude` on `PATH`). The
  tests point it at `smurg-test-claude`, a stand-in that never talks to a model. It loads the plugin's
  `hooks/hooks.json` and runs the hooks the way Claude Code does, and its "turns" are scripted by the prompt text:
  `run: <command>`, `task-done: <outcome> <text>`, `hook: <Event>`, `hold: <seconds>`, `exit-now` and more (the
  list is at the top of `crates/smurg-cli/src/bin/test_claude.rs`).
- **No real relay or account.** The tests start the dev relay in the same process (`smurg_relay_dev::spawn`) and
  log in with its dev login (`POST /api/dev/login`). `crates/smurg-cli/tests/peers.rs` runs two or three daemons
  against one relay, a hostile peer included.
- **Short state paths.** A Unix socket path is limited to about 100 bytes, so tests make their `SMURG_HOME` as a
  short temporary folder under `/tmp` (`sm…`, `sp…`), not under the long default temporary directory. Do the same
  when you run a daemon by hand.
- **Interface tests** run in jsdom against an in-memory mock of the daemon (`apps/desktop/ui/src/api/mock`).
  `pnpm --filter @smurg/desktop-ui dev:mock` shows the same mock in a browser.
- **End-to-end tests** run the interface against the real daemon (next section).
- **Yjs compatibility.** `crates/smurg-files/tests/fixtures/yjs_vectors.json` holds bytes made by the JavaScript
  yjs and y-protocols (`gen_yjs_vectors.cjs`); the Rust documents are tested against them.

## The end-to-end tests

`apps/desktop/e2e` (`pnpm check:e2e`) builds the interface (`vite build`) and the binaries (`cargo build -p
smurg-cli -p smurg-relay-dev`: `smurg`, `smurg-test-claude`, `smurg-relay-dev`) once, then its harness
(`src/harness.ts`):

- makes one short temporary folder (`/tmp/sme…`) holding everything: two state directories (`SMURG_HOME`), A's
  project (a git repository with a commit, a `src/app.ts` and a `.env`), B's empty folder, the logs, Chrome's temp
  files;
- starts `smurg-relay-dev` on a free port and two daemons, `smurg daemon --ui-bridge <free port>`, with
  `SMURG_CLAUDE_BIN` set to `target/debug/smurg-test-claude`, and logs them in as two people with
  `smurg login --relay <url> --dev-name … --dev-email …`;
- serves `apps/desktop/ui/dist` on 127.0.0.1 and opens it in headless system Chrome (playwright-core, which
  downloads no browser; `SMURG_TEST_CHROME=<absolute path>` names another Chrome), one browser context per daemon,
  at `?bridge=<port>&token=<owner token>`. Chrome resolves no name but the loopback ones;
- stops everything it started by its pid (the daemons with `smurg stop`, then SIGTERM and SIGKILL to the same pid
  if needed) and removes the temporary folder in `afterAll`, also when a scenario fails.

The scenarios (`tests/team.e2e.test.ts`) run in order on that one stack, with clicks and keys in the pages and
checks on what the pages show; they wait for visible conditions with timeouts, never for a fixed time:

1. onboarding on a fresh daemon; create the workspace, make and revoke invites, join; both pages show both
   members and both machines online;
2. a Claude session started from the dialog; a prompt typed into its terminal runs a turn (working, then idle); the
   teammate watches it read-only at the owner's terminal size, then types into it after the owner gives the agent
   role in Settings;
3. mail from B's agent to A's agent held in A's inbox, allowed once; A's agent is woken and replies; the thread in
   both mail panels;
4. a task from B's agent held in A's inbox (no "Always allow"), run in a new worktree; the worker in both trees;
   the result in B's tasks panel;
5. code mode: B reads A's file as a viewer (no `.env` in the tree), then edits it together with A after the editor
   role (both texts, both cursor names, the merged file on disk, a change on disk reaching both editors);
6. A's daemon stops and starts again: B shows A offline, the terminal and the editor read-only with their notes,
   then back, with the session the restart ended said so. A's page is loaded again: the bridge's owner token is
   new at every start.

When a scenario fails, the test prints the end of both daemons' logs and the text of both pages; the later
scenarios are skipped (`bail`). The stand-in for Claude Code is driven through the terminal: a typed line
`run: <command>` runs the command (for example `smurg send …`), and mail whose body has a line `reply: <text>` is
answered by `smurg check` and `smurg reply` (`crates/smurg-cli/src/bin/test_claude.rs`).

## Running things by hand

The walkthrough in the [README](../README.md#try-it-from-source) runs a dev relay and two daemons on one computer.
Useful variables:

| Variable | Used by | Meaning |
|---|---|---|
| `SMURG_HOME` | daemon, `smurg`, the Tauri shell | the state directory (default `~/.smurg/node`) |
| `SMURG_CLAUDE_BIN` | daemon | the program for `claude` sessions (default `claude`) |
| `SMURG_BIN` | the Tauri shell | the `smurg` executable to start when no daemon runs; it must say it is 0.8 (`smurg version`), else the shell reports `no_smurg` and keeps looking |
| `SMURG_TEST_CHROME` | the end-to-end tests | another Chrome to drive (an absolute path) |
| `SMURG_RELAY_SIGNING_KEY` | `smurg-relay-dev` | a fixed signing key (64 hex), so tokens survive a restart |
| `SMURG_RELAY_SMOKE_URL` | the relay smoke test | run the smoke test against a relay that is already running |

The interface against a daemon: start `smurg daemon --ui-bridge <port>`, run
`pnpm --filter @smurg/desktop-ui dev` (port 5174), open `http://localhost:5174/?bridge=<port>&token=<token>` with
the content of `$SMURG_HOME/run/owner.token`. The desktop app: `SMURG_BIN=$PWD/target/debug/smurg pnpm --filter
@smurg/desktop-ui tauri dev`. `cargo run --example probe` in `apps/desktop/src-tauri` talks to a running daemon
through the shell's bridge without a window.

The shell starts only a `smurg` that says it is 0.8: `SMURG_BIN`, else the `smurg` next to the app's binary, else
the first one on `PATH` whose `smurg version` answers 0.8 (an older one, such as a 0.7 in `~/.local/bin`, is
skipped). When there is none it starts nothing and the window says "smurg 0.8 was not found"; it keeps looking.

Packaging the desktop app (Linux, debug):

```sh
source scripts/env.sh
XDG_CACHE_HOME=$PWD/.xdg/cache pnpm --filter @smurg/desktop-ui tauri build --debug --bundles deb
```

It builds the interface, then `apps/desktop/src-tauri/scripts/stage-smurg.sh` builds `smurg` and puts it at
`apps/desktop/src-tauri/binaries/smurg-<target triple>` (git-ignored; Tauri's `externalBin`), and the `.deb` installs
it as `/usr/bin/smurg` next to `/usr/bin/smurg-desktop`. `XDG_CACHE_HOME` keeps the bundler's downloaded tools in the
checkout (`.xdg/`), not in `~/.cache`. Outside `tauri build`, `build.rs` writes a placeholder `smurg` there (a script
that only says what it is), which the shell refuses, so `cargo build` and `cargo test` in `src-tauri` work on a fresh
checkout.

## The Worker under wrangler

The Worker is built by `worker-build` (it runs from `crates/smurg-relay-worker/wrangler.toml`) and run by wrangler,
which is a root dev dependency (`wrangler@4.142.0`).

1. Install `worker-build` into a folder inside the checkout, not globally. Its version should match the `worker`
   crate (0.9.0):

   ```sh
   cargo install worker-build@0.9.0 --locked --root .tools/cargo
   export PATH="$PWD/.tools/cargo/bin:$PATH"
   ```

2. Make a signing key and start the Worker with the dev settings (`[env.dev]`: dev login on, issuer
   `http://127.0.0.1:8787`):

   ```sh
   source scripts/env.sh
   KEY=$(cargo run -q -p smurg-relay-dev -- --print-keys | head -1 | awk '{print $NF}')
   cd crates/smurg-relay-worker
   pnpm exec wrangler dev --env dev --ip 127.0.0.1 --port 8787 --var RELAY_SIGNING_KEY:$KEY
   ```

   Instead of `--var`, the key can go in `crates/smurg-relay-worker/.dev.vars` (gitignored). Never commit a key.

3. Run the relay smoke test against it:

   ```sh
   SMURG_RELAY_SMOKE_URL=http://127.0.0.1:8787 cargo test -p smurg-relay-dev --test smoke -- --ignored
   ```

The local run uses wrangler's local runtime: no Cloudflare account. Durable Object hibernation and the Google
login are not exercised this way. Deploying is not described here: there is no deploy job and no deploy script for
0.8.0.

## The TypeScript API types

The interface's types for the local API (`apps/desktop/ui/src/api/generated/`) are generated from `smurg-proto`
with ts-rs. After changing a type in `crates/smurg-proto/src/local.rs` or `types.rs`, run:

```sh
cargo test -p smurg-proto --features ts --test export_ts
```

and commit the changed files. CI runs the same command and fails when `git diff` shows a change.

## Working rules

1. **Never signal a process you did not start.** Only the daemon's own recorded children get signals; in tests and
   scripts, stop what you started by its handle or pid, never by name or pattern.
2. **No real credentials, no real `claude`.** Tests use `smurg-test-claude` and the dev relay's dev login. Never run
   a test, an experiment or a demo against a real Claude account or a real relay account.
3. **Nothing global.** No global installs, no writes outside the checkout and temporary folders (tests use short
   temporary folders and remove them; cargo keeps its usual download cache). pnpm's store and cache are in `.tools/`, wrangler's state in `.xdg/` and `.wrangler/`. Every
   dependency is pinned to an exact version (`.npmrc` `save-exact`, `=` versions in `Cargo.toml`).
4. **Fail closed** on checks that protect a computer (grants, the roster signature, a peer's key); **fail open** on
   hooks (a hook that cannot reach the daemon must never block Claude Code).
5. `unsafe` is forbidden in the workspace; clippy runs with `-D warnings`, and `unwrap`/`expect` are warned outside
   tests.
6. When the code and the design disagree, fix one of them; the user documents describe the code.
