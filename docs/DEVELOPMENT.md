# Developing smurg

How to build smurg 0.8.0, run its checks and tests, and the rules for working on it. What the product is:
[README](../README.md) and [HOW-IT-WORKS.md](HOW-IT-WORKS.md). The design: [design/v0.8.0/DESIGN.md](design/v0.8.0/DESIGN.md).

## Prerequisites

- A Unix computer (Linux or macOS) for the whole repository. The command and the daemon (`smurg-proto`,
  `smurg-files`, `smurg-daemon`, `smurg-cli`) also build and run their tests on Windows; CI's job
  `Rust (windows-2025)` is what runs those tests on Windows. The tests that type into a terminal, or run shell
  scripts as stand-in programs, run on Unix only (`#![cfg(unix)]`). Everything that names the operating system
  lives in `smurg_daemon::os` and `smurg_daemon::local` ([DESIGN.md](design/v0.8.0/DESIGN.md), section 11a); keep it there. The
  desktop app's shell (`apps/desktop/src-tauri`) also builds and runs its tests on Windows (CI's job
  `Tauri shell (windows-2025)`); what it does differently there is in its `src/os.rs` and `src/local.rs`. The
  handshake of the Windows local connection is defined once, in `smurg_proto::local_tcp`, for the daemon and the
  shell.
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

  Only the Tauri shell needs them (`pnpm check:shell`, and so `pnpm check`).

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
| `crates/smurg-web` | the hosted page's core: a browser as a machine of its own, with no I/O; native for the tests (`crates/smurg-cli/tests/peers_web`), WASM for the page (`scripts/build-web-core.mjs`) |
| `crates/smurg-site` | <https://smurg.ai>: the list of a release's files with the site's addresses for them, and `smurg-site build`, the generator of the pages (from `apps/site/`) |
| `crates/smurg-site-worker` | the site as a Cloudflare Worker (workers-rs): static pages, and `/download/<name>` redirected to the newest release |

The rest:

| Path | What it is |
|---|---|
| `apps/desktop/ui` | the interface: React, Vite, TypeScript, xterm.js, Monaco with Yjs (`@smurg/desktop-ui`) |
| `apps/web` | the hosted page's deployment: the Worker's configuration and the page's headers; the page itself is the web build of `apps/desktop/ui` (`src/web/`) |
| `apps/desktop/e2e` | the end-to-end tests of the interface against two to four real daemons (`@smurg/desktop-e2e`, playwright-core driving the system Chrome) |
| `apps/desktop/src-tauri` | the Tauri 2 shell (`smurg-desktop`), its own Cargo workspace with its own `Cargo.lock` |
| `apps/site` | the site's pages: templates, the words of both languages, pictures ([its README](../apps/site/README.md)) |
| `docs/design/v0.8.0` | the design |
| `scripts/env.sh`, `scripts/bootstrap-tools.sh` | the repo-local Node and pnpm setup |

## The checks

| Command | What it runs |
|---|---|
| `pnpm check:rust` | `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo check -p smurg-relay-worker -p smurg-site-worker --target wasm32-unknown-unknown` |
| `pnpm check:ui` | the root `typecheck` script (the root `tsc -p tsconfig.json`, the interface's type check and the end-to-end tests' type check), the interface's tests (vitest) and its build |
| `pnpm check:shell` | in `apps/desktop/src-tauri`: `cargo fmt -- --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (needs the WebKitGTK libraries above; no window is opened) |
| `pnpm check:notices` | `THIRD-PARTY-NOTICES.txt` is what the lock files give (below, "Third-party notices"); about a second |
| `pnpm check` | `check:notices`, then `check:ui`, then `check:rust`, then `check:shell` |
| `pnpm check:e2e` | the end-to-end tests (below); not part of `pnpm check`, they need Chrome |

One at a time:

```sh
cargo test --workspace                                       # every Rust test
cargo test -p smurg-cli --test peers                         # one test file (machines, relay, grants)
cargo check -p smurg-relay-worker -p smurg-site-worker --target wasm32-unknown-unknown
pnpm --filter @smurg/desktop-ui typecheck
pnpm --filter @smurg/desktop-ui test
pnpm --filter @smurg/desktop-ui build
pnpm --filter @smurg/desktop-e2e typecheck
pnpm --filter @smurg/desktop-e2e test                       # = pnpm check:e2e
(cd apps/desktop/src-tauri && cargo test)                    # the Tauri shell
# the shell against the real daemon of this checkout (a state folder of its own in the system's temp folder):
cargo build -p smurg-cli && (cd apps/desktop/src-tauri && SMURG_DESKTOP_TEST_SMURG="$PWD/../../../target/debug/smurg" cargo test --test real_daemon)
```

CI (`.github/workflows/ci.yml`) has five jobs: `rust`, the Rust checks on `ubuntu-24.04` and `macos-15`
(formatting, the WASM check and the TypeScript drift check on Linux only); `rust-windows` (shown as
`Rust (windows-2025)`), clippy and the tests of `smurg-proto`, `smurg-files`, `smurg-daemon` and `smurg-cli` on
`windows-2025`; `ui`, the interface checks on
`ubuntu-24.04` (the root `typecheck` script, the interface's tests and its build); `shell` (shown as
`Tauri shell (<runner>)`), the Tauri shell on `ubuntu-24.04` and `windows-2025` (on Linux apt installs the
WebKitGTK libraries; then it builds the `smurg` of the checkout and runs `cargo fmt -- --check`,
`cargo clippy --all-targets -- -D warnings` and `cargo test` in `apps/desktop/src-tauri`, with
`SMURG_DESKTOP_TEST_SMURG` naming that `smurg` for `tests/real_daemon.rs`, which starts it as the daemon and talks
to it through the shell; no window is opened); and `e2e`, the end-to-end tests
on `ubuntu-24.04` with the runner's Google Chrome (it also checks that `THIRD-PARTY-NOTICES.txt` is up to date).
A release is built by a second workflow, `.github/workflows/release.yml`, from a tag ([RELEASING.md](RELEASING.md)).

What was and was not verified is listed in one place: [STATUS.md](STATUS.md).

## How the tests work

- **No real Claude Code.** The daemon runs whatever `SMURG_CLAUDE_BIN` names (default `claude` on `PATH`). The
  tests point it at `smurg-test-claude`, a stand-in that never talks to a model. It loads the plugin's
  `hooks/hooks.json` and runs the hooks the way Claude Code does, and its "turns" are scripted by the prompt text:
  `run: <command>`, `task-done: <outcome> <text>`, `hook: <Event>`, `hold: <seconds>`, `exit-now` and more (the
  list is at the top of `crates/smurg-cli/src/bin/test_claude.rs`). It takes the arguments the daemon passes to
  `claude`: `--plugin-dir <dir>` (or `--plugin-dir=<dir>`), `--name=<title>` (or `--name <title>`) and a first
  prompt.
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

- makes one short temporary folder (`/tmp/sme…`) holding everything: the state directories (`SMURG_HOME`:
  `<root>/a`, `<root>/b`, and `<root>/c` when the third daemon starts), A's project `<root>/proj` (a git repository
  with a commit, a `src/app.ts`, a `README.md` and a `.env`), B's empty folder `<root>/proj-bo`, C's
  `<root>/proj-c`, the logs (`relay.log`, `daemon-a.log`, …), Chrome's temp files;
- starts `smurg-relay-dev` on a free port and two daemons A and B, `smurg daemon --ui-bridge <free port>`, with
  `SMURG_CLAUDE_BIN` set to `target/debug/smurg-test-claude`, and logs them in as two people (Ann on A, Bo on B)
  with `smurg login --relay <url> --dev-name … --dev-email …`;
- starts a third daemon C on demand (`startThird`): Bo's second computer, with its own state directory, UI bridge
  and page, logged in as Bo;
- starts one more computer of a person's account on demand (`startComputer`, label `d`, …): a daemon logged in
  with that account, in no workspace, with its own state directory, UI bridge and page;
- gives every process it starts (the relay, the daemons, the CLI) the test's environment without `SMURG_*`,
  `CLAUDECODE` and `CLAUDE_CODE_*` (inside a smurg session the commands act as that session, and inside a session
  that works for another member the people commands answer `owner_only`, so a run started from a Claude Code
  terminal must not pass them on), with `target/debug` first on `PATH`;
- serves `apps/desktop/ui/dist` on 127.0.0.1 and opens it in headless system Chrome (playwright-core, which
  downloads no browser; `SMURG_TEST_CHROME=<absolute path>` names another Chrome), one browser context per daemon,
  at `?bridge=<port>&token=<owner token>`. Chrome resolves no name but the loopback ones;
- stops everything it started by its pid (the daemons, C and the later ones too, with `smurg stop`, then SIGTERM and SIGKILL to the
  same pid if needed) and removes the temporary folder in `afterAll`, also when a scenario fails.

The scenarios (`tests/team.e2e.test.ts`) run in order on that one stack, with clicks and keys in the pages and
checks on what the pages show; they wait for visible conditions with timeouts, never for a fixed time:

1. onboarding on a fresh daemon; create the workspace, make and revoke invites, join; both pages show both
   members and both machines online;
2. a Claude session started from the dialog (A first closes the default with `smurg grant --default --role
   viewer`: by default Bo could type at once); a prompt typed into its terminal runs a turn (working, then idle);
   the teammate watches it read-only at the owner's terminal size, then types into it after the owner gives the
   agent role in Settings;
3. a Claude Code A started herself (a stand-in, registered with the plugin's hooks): B reads its conversation in
   his own window through the relay and writes it a prompt; A's window names Bo as its writer; its `Stop` hands it
   over under the sentence for a member, and B's window says it was handed over;
4. mail from B's agent to A's agent held in A's inbox (A first sets Bo back to viewer with `ask`: by default it would be delivered),
   allowed once; A's agent is woken and replies; the thread in
   both mail panels;
5. a task from B's agent held in A's inbox (Bo still has `ask`; "Always allow" is offered), run once in a new
   worktree; the worker in both trees;
   the result in B's tasks panel;
6. "Always allow": B's agent gives A's machine a second task; A answers it with "Always allow" in the inbox; the
   task runs and is done in B's tasks panel, and Bo's row in A's settings then says "Let it through";
7. the default: in A's settings Bo follows the default again ("Follow the default"; the row says "default"), A sets
   the default to "Ask me" ("Everyone else in the workspace"), Bo's row follows it, and the next mail from B's
   agent waits in A's inbox (A denies it; the CLI opens the default again and sets Bo back to viewer with `ask`);
8. code mode: B reads A's file as a viewer (no `.env` in the tree), then edits it together with A after the editor
   role (both texts, both cursor names, the merged file on disk, a change on disk reaching both editors);
9. A's daemon stops and starts again: B shows A offline, the terminal and the editor read-only with their notes,
   then back, with the session the restart ended said so. A's page is loaded again: the bridge's owner token is
   new at every start;
10. a second computer of an existing member: C (Bo's second computer) joins with a fresh invite; its join form says
    it waits for the owner's approval and counts the seconds; A's inbox shows who asks (name and email), the
    computer's name, its key (the first 16 hex characters of C's machine id) and no "Always allow"; A allows it
    once; C enters the workspace, all three pages show `bo-laptop` online, and the invite still has its use;
11. code mode: B, an editor, opens A's `.claude/settings.json`: read-only with the tool configuration note, typing
    changes nothing, a new file in `.claude` is refused with a notice saying why; `src/app.ts` stays editable and
    B's edit reaches the disk;
12. held mail: B's agent sends 17 messages to a new agent on A while Bo has `ask` there; A's inbox holds 16, the
    17th is refused, and B's mail panel shows it "Not delivered" with smurg's notice and the plain reason;
13. a damaged state file: A's daemon stops, its `invites.json` is overwritten with bad JSON, and A starts again;
    A's page shows a problems banner (the file set aside as `invites.json.damaged-<time>`, nothing deleted), the
    set-aside file keeps the bad bytes, the members and machines are there with B online, the invites list starts
    empty, and the banner can be dismissed;
14. the computers of one account: D, a computer of Bo's account in no workspace, lists Bo's other computers on
    its welcome page; it opens `bo-box`'s workspace (the top bar says where the window is, with the fingerprint,
    because the computers have the same name here), starts a session there from the dialog and types a prompt
    into it; `bo-box`'s own daemon lists the session and its own window shows what D typed; Bo then blocks D in
    `bo-box`'s Settings, Your computers, and D's window says that the link is lost, why, and offers the way back;
15. hardening: in every page `Object.prototype` is frozen (a property cannot be added to it) while an object can
    still take its own `toString`, and no page raised an uncaught script error in any scenario above.

When a scenario fails, the test prints the end of every daemon's log and the text of every page; the later
scenarios are skipped (`bail`). The stand-in for Claude Code is driven through the terminal: a typed line
`run: <command>` runs the command (for example `smurg send …`), and mail whose body has a line `reply: <text>` is
answered by `smurg check` and `smurg reply` (`crates/smurg-cli/src/bin/test_claude.rs`).

## Running things by hand

The walkthrough in [TRY-FROM-SOURCE.md](TRY-FROM-SOURCE.md) runs a dev relay and two daemons on one computer.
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

The hosted page: `pnpm dev:web` builds its core (it needs the Rust target `wasm32-unknown-unknown`; `wasm-bindgen`'s
command is installed into `.tools/` the first time) and serves it on `http://localhost:5180` with reload on every
change of the interface. Against a dev relay: `smurg-relay-dev --web-origin http://localhost:5180`, then open
`http://localhost:5180/?relay=http://127.0.0.1:8787` (a page on loopback may name its relay). After a change in
`crates/smurg-web` run `node scripts/build-web-core.mjs` again. `SMURG_E2E_SHOTS=<folder>` makes its end-to-end test
(`tests/web.e2e.test.ts`) save pictures of the page.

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

## The Workers under wrangler

There are two: the relay (below) and the site (`crates/smurg-site-worker`, see [apps/site/README.md](../apps/site/README.md)
for running it). Each is built by `worker-build` (it runs from the crate's `wrangler.toml`) and run by wrangler,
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
login are not exercised this way. Deploying the shared relay is a person's job, described in [RELEASING.md](RELEASING.md): no workflow deploys it.

## The TypeScript API types

The interface's types for the local API (`apps/desktop/ui/src/api/generated/`) are generated from `smurg-proto`
with ts-rs. After changing a type in `crates/smurg-proto/src/local.rs` or `types.rs`, run:

```sh
cargo test -p smurg-proto --features ts --test export_ts
```

and commit the changed files. CI runs the same command and fails when `git diff` shows a change.

## Third-party notices

`THIRD-PARTY-NOTICES.txt` at the root lists every third-party crate and npm package built into a distributed smurg
(the `smurg` executable, the relay Worker, the desktop app and the interface it embeds) with its version, license,
repository and license texts. Regenerate it whenever `Cargo.lock`, `apps/desktop/src-tauri/Cargo.lock` or
`pnpm-lock.yaml` changes, and commit it with the lock file:

```sh
pnpm run notices          # node scripts/third-party-notices.mjs
pnpm run check:notices    # node scripts/third-party-notices.mjs --check
```

The script reads `cargo metadata --locked` (both workspaces, every platform, normal and build dependencies) and
`pnpm licenses list --prod` for `@smurg/desktop-ui`; it needs no network once the cargo registry and `node_modules`
are populated. `--check` regenerates in memory and exits 1 when the committed file differs. Either form exits 1,
naming the package, when a dependency has no license among the accepted permissive ids: that needs a person's
decision (recorded in the script's `REVIEWED` set), not a workaround.

## Working rules

1. **Never signal a process you did not start.** Only the daemon's own recorded children get signals; in tests and
   scripts, stop what you started by its handle or pid, never by name or pattern.
2. **No real credentials, no real `claude`.** Tests use `smurg-test-claude` and the dev relay's dev login. Never run
   a test, an experiment or a demo against a real Claude account or a real relay account. The exceptions are the
   maintainer's own, on the maintainer's computers with the maintainer's own Claude Code login: the tests with
   the real Claude Code that the README lists, and the pictures of the site ([apps/site/README.md](../apps/site/README.md)).
3. **Nothing global.** No global installs, no writes outside the checkout and temporary folders (tests use short
   temporary folders and remove them; cargo keeps its usual download cache). pnpm's store and cache are in `.tools/`, wrangler's state in `.xdg/` and `.wrangler/`. Every
   dependency is pinned to an exact version (`.npmrc` `save-exact`, `=` versions in `Cargo.toml`).
4. **Fail closed** on checks that protect a computer (grants, the roster signature, a peer's key); **fail open** on
   hooks (a hook that cannot reach the daemon must never block Claude Code).
5. `unsafe` is forbidden in the workspace; clippy runs with `-D warnings`, and `unwrap`/`expect` are warned outside
   tests.
6. When the code and the design disagree, fix one of them; the user documents describe the code.
