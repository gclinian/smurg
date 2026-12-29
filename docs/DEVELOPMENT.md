# Developing smurg

How to build smurg 0.8.0, run its checks and tests, and the rules for working on it. What the product is:
[README](../README.md) and [HOW-IT-WORKS.md](HOW-IT-WORKS.md). The design: [design/v0.8.0/DESIGN.md](design/v0.8.0/DESIGN.md).

## Prerequisites

- A Unix computer (Linux or macOS) for the whole repository. The command and the daemon (`smurg-proto`,
  `smurg-files`, `smurg-daemon`, `smurg-cli`) also build and run their tests on Windows; CI's job
  `Rust (windows-2025)` is what runs those tests on Windows. The tests that type into a terminal, or run shell
  scripts as stand-in programs, run on Unix only (`#![cfg(unix)]`). Everything that names the operating system
  lives in `smurg_daemon::os` and `smurg_daemon::local` ([DESIGN.md](design/v0.8.0/DESIGN.md), section 11a); keep it there. The
  handshake of the Windows local connection is defined once, in `smurg_proto::local_tcp`, for the daemon and the
  command.
- **Rust** as `rust-toolchain.toml` says: the stable channel with `rustfmt`, `clippy` and the target
  `wasm32-unknown-unknown`. rustup installs them on first use in this folder (or run `rustup toolchain install`).
- **git** (worktrees, and the tests make git repositories).
- **Node.js and pnpm**, only for the interface and wrangler, through the repository's own setup. Node 22
  (>= 22.18, see `.nvmrc`) or 24 must be installed (for example with nvm); pnpm is installed into `.tools/`:

  ```sh
  scripts/bootstrap-tools.sh        # the pinned pnpm (package.json "packageManager"), into .tools/
  source scripts/env.sh             # in every shell: Node, the repo's pnpm, tool state kept inside the checkout
  pnpm install
  ```

  `scripts/env.sh` also sets `XDG_CONFIG_HOME` to `.xdg/` (wrangler's state), keeps npm's cache in `.tools/` and
  sets `CI=true` (non-interactive tools).
- **Google Chrome**, only for the end-to-end tests (`pnpm check:e2e`).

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
| `apps/web` | the interface (`@smurg/web`): React, Vite, TypeScript, xterm.js, Monaco with Yjs. Its web build (`src/web/`, `pnpm build:web`, into `dist-web`) is the hosted page <https://web.smurg.ai>, deployed with the Worker configuration and the headers kept here; its plain build (`dist`) talks to a daemon's `--ui-bridge` or to the mock, for development and the tests |
| `apps/e2e` | the end-to-end tests of the interface against two to four real daemons (`@smurg/e2e`, playwright-core driving the system Chrome) |
| `apps/stats` | the maintainer's own dashboard of smurg's numbers, <https://stats.smurg.ai> (`@smurg/stats`): one Cloudflare Worker in TypeScript, and its page in plain TypeScript and SVG ([STATISTICS.md](STATISTICS.md#the-page-statssmurgai)) |
| `apps/site` | the site's pages: templates, the words of both languages, pictures ([its README](../apps/site/README.md)) |
| `docs/design/v0.8.0` | the design |
| `scripts/env.sh`, `scripts/bootstrap-tools.sh` | the repo-local Node and pnpm setup |

## The checks

| Command | What it runs |
|---|---|
| `pnpm check:rust` | `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo check -p smurg-relay-worker -p smurg-site-worker --target wasm32-unknown-unknown` |
| `pnpm check:ui` | the root `typecheck` script (the root `tsc -p tsconfig.json`, the type checks of the interface, the end-to-end tests and the statistics page), the tests of the interface and of the statistics page (vitest) and the interface's build |
| `pnpm check:notices` | `THIRD-PARTY-NOTICES.txt` is what the lock files give (below, "Third-party notices"); about a second |
| `pnpm check` | `check:notices`, then `check:ui`, then `check:rust` |
| `pnpm check:e2e` | the end-to-end tests (below); not part of `pnpm check`, they need Chrome |

One at a time:

```sh
cargo test --workspace                                       # every Rust test
cargo test -p smurg-cli --test peers                         # one test file (machines, relay, grants)
cargo check -p smurg-relay-worker -p smurg-site-worker --target wasm32-unknown-unknown
pnpm --filter @smurg/web typecheck
pnpm --filter @smurg/web test
pnpm --filter @smurg/web build
pnpm --filter @smurg/stats test                              # the statistics page and its Worker
pnpm --filter @smurg/e2e typecheck
pnpm --filter @smurg/e2e test                                # = pnpm check:e2e
```

CI (`.github/workflows/ci.yml`) has four jobs: `rust`, the Rust checks on `ubuntu-24.04` and `macos-15`
(formatting, the WASM check and the TypeScript drift check on Linux only); `rust-windows` (shown as
`Rust (windows-2025)`), clippy and the tests of `smurg-proto`, `smurg-files`, `smurg-daemon` and `smurg-cli` on
`windows-2025`; `ui`, the interface checks on
`ubuntu-24.04` (the root `typecheck` script, the tests of the interface and of the statistics page, and the interface's build); and `e2e`, the end-to-end tests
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
- **Interface tests** run in jsdom against an in-memory mock of the daemon (`apps/web/src/api/mock`).
  `pnpm --filter @smurg/web dev:mock` shows the same mock in a browser.
- **End-to-end tests** run the interface against the real daemon (next section).
- **Yjs compatibility.** `crates/smurg-files/tests/fixtures/yjs_vectors.json` holds bytes made by the JavaScript
  yjs and y-protocols (`gen_yjs_vectors.cjs`); the Rust documents are tested against them.

## The end-to-end tests

`apps/e2e` (`pnpm check:e2e`) builds the interface (`vite build`, and the hosted page with `build:web`) and the binaries (`cargo build -p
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
- serves `apps/web/dist` on 127.0.0.1 and opens it in headless system Chrome (playwright-core, which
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
   agent role in the workspace's settings;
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
| `SMURG_HOME` | daemon, `smurg` | the state directory (default `~/.smurg/node`) |
| `SMURG_CLAUDE_BIN` | daemon | the program for `claude` sessions (default `claude`) |
| `SMURG_TEST_CHROME` | the end-to-end tests | another Chrome to drive (an absolute path) |
| `SMURG_RELAY_SIGNING_KEY` | `smurg-relay-dev` | a fixed signing key (64 hex), so tokens survive a restart |
| `SMURG_RELAY_SMOKE_URL` | the relay smoke test | run the smoke test against a relay that is already running |

The interface against a daemon: start `smurg daemon --ui-bridge <port>`, run
`pnpm --filter @smurg/web dev` (port 5174), open `http://localhost:5174/?bridge=<port>&token=<token>` with
the content of `$SMURG_HOME/run/owner.token`. This is the interface as the daemon's owner on this computer, over
the development bridge; nothing released works this way.

The hosted page: `pnpm dev:web` builds its core (it needs the Rust target `wasm32-unknown-unknown`; `wasm-bindgen`'s
command is installed into `.tools/` the first time) and serves it on `http://localhost:5180` with reload on every
change of the interface. Against a dev relay: `smurg-relay-dev --web-origin http://localhost:5180`, then open
`http://localhost:5180/?relay=http://127.0.0.1:8787` (a page on loopback may name its relay). After a change in
`crates/smurg-web` run `node scripts/build-web-core.mjs` again. `SMURG_E2E_SHOTS=<folder>` makes its end-to-end test
(`tests/web.e2e.test.ts`) save pictures of the page.

The screens without a daemon or a relay: `pnpm --filter @smurg/web dev:mock` (port 5174) runs the interface on the
in-memory mock, and the address picks the screen:

| Address | Screen |
|---|---|
| `http://localhost:5174/?mock` | a workspace with sessions, mail and tasks, as the owner of the computer |
| `…/?mock=web` | the hosted page inside a workspace |
| `…/?mock=web-empty` | the hosted page's home: the workspaces of the account's computers (one of them on two computers), and the computers; "Create a workspace" folded, with its three ways |
| `…/?mock=web-new` | the home of a new account: no workspace, no computer; "Create a workspace" open, with two ways |
| `…/?mock=web&plan=trial` | the same with a plan, for Settings → Plan and the home's line. The states: `new`, `trial`, `ending`, `paid`, `full` (somebody waits for a place), `cancelled`, `past_due`, `unpaid`, `over`, `free` |
| `…/?mock=login`, `…/?mock=signup` | the login card, and the same card from Sign up |

The language follows the browser, or the choice in Settings. The build of the hosted page (`--mode web`) has none
of these addresses.

There is no desktop app any more: 0.11.0 removed the Tauri shell (`apps/desktop/src-tauri`) and its packaging.
Its last code is at the tag `v0.10.0`.

## The Workers under wrangler

There are three with code: the relay (below), the site (`crates/smurg-site-worker`, see [apps/site/README.md](../apps/site/README.md)
for running it) and the statistics page (`apps/stats`, in TypeScript, at the end of this section). The first two are
built by `worker-build` (it runs from the crate's `wrangler.toml`) and run by wrangler,
which is a root dev dependency (`wrangler@4.176.0`).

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

4. The relay with a plan (paid shared workspaces, off unless `PLAN_STARTS_AT` is set): start the Worker of step 2 with
   `--var PLAN_STARTS_AT:2026-01-01T00:00:00Z --var PLAN_TRIAL_DAYS:0.00029` as well (a trial of 25 seconds), and run

   ```sh
   SMURG_RELAY_PLAN_URL=http://127.0.0.1:8787 cargo test -p smurg-cli --test peers -- --ignored a_running_relay
   ```

   The smoke test of step 3 fails at such a relay: its owner does not say who the members are, as an old smurg does not.
   All the tests of `peers.rs` can run at a dev relay with a plan: `SMURG_TEST_PLAN=1 cargo test -p smurg-cli --test
   peers`. One fails there, and should: in `hostile_peer_is_refused_and_others_are_unaffected` a machine that connected before
   it was a member sends 7 MiB, and the relay closes it at 512 KiB.

   To pay at it, use Polar's sandbox ([RELEASING.md](RELEASING.md), "The plan"): `--var POLAR_API:https://sandbox-api.polar.sh`,
   `--var POLAR_PRODUCT_ID:…`, and the token and the webhook's secret in `.dev.vars`. The test card is 4242 4242 4242 4242. No webhook reaches
   a relay on your computer, and it needs none: the page asks for the news itself when it comes back from the payment.

The statistics page runs with `pnpm exec wrangler dev --env dev --port 8799` in `apps/stats`: it pretends that
Cloudflare Access let you in, keeps its history locally, and reads the **real** numbers of the account, because
Analytics SQL has no local stand-in. So it needs `CLOUDFLARE_API_TOKEN` with `Account Analytics: Read`.

The local run of the relay uses wrangler's local runtime: no Cloudflare account. Durable Object hibernation and the Google
login are not exercised this way. Deploying the shared relay is a person's job, described in [RELEASING.md](RELEASING.md): no workflow deploys it.

## The TypeScript API types

The interface's types for the local API (`apps/web/src/api/generated/`) are generated from `smurg-proto`
with ts-rs. After changing a type in `crates/smurg-proto/src/local.rs` or `types.rs`, run:

```sh
cargo test -p smurg-proto --features ts --test export_ts
```

and commit the changed files. CI runs the same command and fails when `git diff` shows a change.

## Third-party notices

`THIRD-PARTY-NOTICES.txt` at the root lists every third-party crate and npm package built into a distributed smurg
(the `smurg` executable, the relay Worker, the hosted page's core and its interface) with its version, license,
repository and license texts. Regenerate it whenever `Cargo.lock` or
`pnpm-lock.yaml` changes, and commit it with the lock file:

```sh
pnpm run notices          # node scripts/third-party-notices.mjs
pnpm run check:notices    # node scripts/third-party-notices.mjs --check
```

The script reads `cargo metadata --locked` (every platform, normal and build dependencies) and
`pnpm licenses list --prod` for `@smurg/web`; it needs no network once the cargo registry and `node_modules`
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
