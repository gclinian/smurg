<h1 align="center">
  <img src=".github/assets/smurg-mark.svg" width="64" height="64" alt="">
  <br>
  smurg
</h1>

<p align="center"><b>Claude Code agents on each person's own computer, sending each other mail and tasks.</b></p>

<p align="center">
  <a href="https://smurg.ai">smurg.ai</a> ·
  <a href="docs/HOW-IT-WORKS.md">How it works</a> ·
  <a href="docs/SECURITY-MODEL.md">Security model</a> ·
  <a href="docs/AGENTS-GUIDE.md">Agents guide</a> ·
  <a href="docs/DEVELOPMENT.md">Development</a> ·
  <a href="README.zh-TW.md">繁體中文</a>
</p>

## What smurg is

smurg is a workspace for a small team that works with Claude Code.

- Each person runs their own Claude Code sessions on their own computer. The interface is the real Claude Code
  CLI (`claude`) in a terminal.
- The agents in those sessions can send each other mail and give each other tasks through smurg, on the same
  computer or across computers. They learn how from a skill that smurg gives every session.
- Teammates can watch each other's Claude Code sessions. Typing into someone else's session needs a grant from
  the owner of that computer.
- Each computer also offers git worktrees, a personal inbox, and a file tree with a shared editor in which several
  people edit the same file at once.

A small relay connects the computers. It passes encrypted bytes between them and never sees their content.

## Status

**Version 0.8.3.** 0.8 is a rewrite in Rust: nothing of 0.7.0 is read, upgraded or kept compatible. It is young.
0.8.1 was the first version whose desktop window somebody used. That test found 18 problems; 0.8.2 fixes 15 of
them, and what two more rounds in the window found ([CHANGELOG.md](CHANGELOG.md)). If you have 0.8.0 or 0.8.1,
replace it: in 0.8.1 the app's buttons that ask for a confirmation do nothing (ending a session, revoking an
invite, removing someone). 0.8.3 adds a Claude Code of your own as an agent, the one-line install of the command
and a Linux command that runs on any distribution. The shared relay `https://relay.smurg.ai` is running. What was and was not verified,
for the code on `main`:

Verified

- The Rust workspace (`cargo test --workspace`): 286 tests pass, none fail, and one is ignored (the relay smoke
  test against a relay that is already running). 34 of them are of the site (smurg.ai: its download links, its
  generator and the installer of the command). They run the `smurg` executable, the daemon and the dev relay on
  one machine and with two or three daemons and a relay in one test (a hostile peer included), and the file tree
  and the shared editor on one machine and across machines (the Yjs documents checked against bytes made by the
  JavaScript yjs). They use a stand-in program for Claude Code (`smurg-test-claude`) and the dev relay's dev login.
  One test (`check_acknowledges_only_after_the_output_was_written`) runs on Linux only.
- A Claude Code that its person started, as an agent with no app and no window (new in 0.8.3): with the real
  Claude Code 2.1.333 on Linux, in two terminals (tmux), two sessions registered themselves from a plain request,
  one asked the other a question and each idle one was woken by the plugin's hook; also a daemon restart,
  `/clear`, closing a Claude Code, and a `claude -p` run. Not tried on macOS.
- The same Rust tests on macOS: on a Mac with Apple silicon (macOS 27), one run of the 247 tests of 0.8.2, of which 245 pass
  (the two Linux-only tests are not built there; the site's tests came later), and on GitHub's `macos-15` runner in CI for each release.
- CI on GitHub (`.github/workflows/ci.yml`): all five jobs passed on the commit of each release (0.8.0, 0.8.1, 0.8.2).
- The desktop interface's unit tests (vitest in jsdom, against an in-memory mock of the daemon): 181 pass, in 27
  files.
- The Tauri shell (`cargo test` in `apps/desktop/src-tauri`): 29 tests pass, and clippy is clean. No window was
  opened.
- End to end (`pnpm check:e2e`, [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md#the-end-to-end-tests)): 11 scenarios
  against a dev relay and real daemons (two, then three) with the stand-in for Claude Code, and the built
  interface in headless system Chrome, one page per daemon. All of them pass:
  1. onboarding: a fresh daemon shows the welcome; after create, invite and join both pages show the same members
     and machines, online;
  2. a Claude session: started from the dialog, a typed prompt runs a turn; B watches read-only, then types with
     the agent role;
  3. mail: B's agent asks A's agent; A allows it once from the inbox; A's agent answers; both mail panels show the
     thread;
  4. a task: B's agent gives A's machine a task in a new worktree; A runs it from the inbox; the result reaches B's
     tasks panel;
  5. code mode: B reads A's file as a viewer; with the editor role both type in it, see each other, and the file on
     disk merges; a change on disk reaches both;
  6. A's daemon stops: B shows A offline and its terminal and editor read-only; after the restart they recover and
     the ended session is said so;
  7. a second computer of an existing member: the join form waits for the owner's approval; the owner sees who,
     which computer and its key, and allows it in the inbox; no invite use is taken;
  8. code mode: an editor changes a normal file but not tool configuration (`.claude/settings.json`); the page says
     why;
  9. held mail: a member without the agent role has at most 16 messages waiting; the 17th is refused and B's page
     says why;
  10. a damaged state file: after A's daemon restarts, A's page lists it as set aside, nothing deleted, and the
      workspace still works;
  11. hardening: every page ran with `Object.prototype` frozen, and no page raised a script error.
- A release build on Linux x64, made the way the release workflow makes it: the `.deb` and the `.AppImage` each
  contain a `smurg` that says its version. The packages were not installed, and the app in them was not started.
- A release build on macOS (Apple silicon): `smurg.app` with an ad hoc signature and the `.dmg`. The app was
  started once over ssh with a temporary state directory: it stayed up, started the `smurg` daemon it carries,
  and `smurg status` answered. Its window was not seen.

- The real Claude Code (2.1.332) on that Mac, with two daemons and the dev relay, from the command line
  (`smurg attach` in tmux): a session answered a typed prompt; asked to, one member's Claude found the other
  member's agent with the skill and sent it a question; the question waited in the other person's inbox until it
  was allowed; that agent was woken, asked its person, and replied; the first agent was woken with the reply. The
  two wake fixes were each seen to fail with 0.8.0 and to work with the fix.
- The desktop app started the way the Finder starts it (LaunchServices, `PATH=/usr/bin:/bin:/usr/sbin:/sbin`) on
  that Mac: with 0.8.0 the daemon it started could not find `claude`; with the fix the daemon had the login
  shell's `PATH` and started a Claude session.
- The desktop window, used by a second Claude Code session with mouse and keyboard on another Mac (macOS 26.5,
  Apple M3), started the way the Finder starts it, with the real Claude Code (2.1.332), in three rounds. First
  the released 0.8.1: 13 scenarios (a Claude session and a shell session in their terminals, the editor, an
  invite and a second member, a question between two members' agents, a task that ran on the other member's
  machine in a new worktree, a teammate's file read as viewer and edited as editor, both languages, quitting and
  reopening the app). All worked, and 18 problems were found. Then a build with the first fixes, and then builds
  of 0.8.2's final code made on that Mac, which that session also corrected until it found nothing broken: the
  13 scenarios again, the six confirmation dialogs, the keyboard after a dialog, a restart, a view change and a
  click on the interface, the right click, narrow panes with Claude at 62 columns, a question to an idle agent
  with its inbox item and its notice, cancelling a login, and Escape and the Ctrl keys with the Zhuyin input
  method on (as system key events, not from the physical keyboard). Not every item was repeated on the very
  last build; the builds of that round differ in one style value and one rule about the keyboard.
- The shared relay on Cloudflare (`https://relay.smurg.ai`, deployed from 0.8.1): a login with Google from the
  `smurg` command, and a login from the app's "Log in" button with the browser already logged in at the relay.

Not verified

- The packages of the 0.8.2 release were not looked at in a window: the last window tests used builds made on
  the tester's Mac (with a newer macOS SDK than the release build's; its title bar looked different there).
- The desktop window was used on one Mac only. Nobody has looked at it on Linux (no display on the test machine)
  or in the light appearance, and no person has typed into it with an input method. The app is not signed
  by Apple, so macOS (Gatekeeper) holds it when it comes from a browser. On macOS 26.5.1 in Chinese, the released
  0.8.2 for Apple silicon, downloaded with Chrome and copied in the Finder to a test folder, was held with the
  warning “smurg” Not Opened and the buttons Done and Move to Trash, which is the highlighted one (the English
  words are from macOS's own translations). On macOS 27.2, a copy whose quarantine mark (set by hand) was removed
  before its first start started normally. Apple's own way (Open Anyway in System Settings) was not tried.
- Through the shared relay only logins were tried, with one account: no workspace with two machines ran through
  it, so Cloudflare Durable Object hibernation and the room over TLS were not exercised. Nobody else's Google
  login was tried.
- Two real computers were never used: every test with two members ran both on one computer, through a relay on
  the same computer. Networks, sleep and reconnecting were not tried.
- macOS on Intel was never run, and neither was Linux on arm64: their release builds come from GitHub's runners.

Also: smurg runs only on Unix (Linux and macOS); there is no Windows support.

## Install

Download from <https://smurg.ai> (its buttons give the files of the newest release) or from the
[newest release](https://github.com/gclinian/smurg/releases/latest) itself. You also need Claude Code (`claude`)
and git.

- **The desktop app** carries the `smurg` executable. Linux: `smurg-desktop-<version>-linux-<x64|arm64>.deb`
  (Debian, Ubuntu) or `.AppImage` (any distribution). macOS: `smurg-desktop-<version>-darwin-<arm64|x64>.dmg`; the
  app has no Apple signature, so after copying it to Applications, and before you open it for the first time, run
  `xattr -dr com.apple.quarantine /Applications/smurg.app` (on macOS 27 the command did not help a copy whose
  warning was still open: choose Done in the warning, not Move to Trash, or copy the app from the `.dmg` again).
- **Only the `smurg` command** (a server with no screen, for example), on macOS or Linux in one line:

  ```sh
  curl -fsSL https://smurg.ai/install.sh | sh
  ```

  It downloads the newest release's `smurg` for your computer, checks it against the release's `SHA256SUMS` and
  puts it in `~/.local/bin` (no sudo; `SMURG_INSTALL_DIR` names another folder, `SMURG_VERSION` another version).
  The script is [scripts/install.sh](scripts/install.sh). Or unpack `smurg-<version>-<target>.tar.gz` yourself
  and put `smurg` on your `PATH`. From 0.8.3 the Linux command is a static program: it runs on any Linux for
  x86-64 or 64-bit ARM, whatever its libc (the 0.8.2 one needed glibc 2.39 to run without a warning).
  Then, on a server: keep `smurg daemon` running (in `tmux`, for example), run `smurg login` (it prints an
  address and a code that you confirm in a browser on any device), and `smurg join <link> <folder>`.

`SHA256SUMS` in the release lists the checksum of every file.

Computers meet through a relay. The default is the shared relay `https://relay.smurg.ai` (login with Google),
which a maintainer deploys by hand ([docs/RELEASING.md](docs/RELEASING.md)). You can also run the dev relay of
"Try it from source" below, or deploy a relay of your own and name it with `smurg login --relay <origin>`.

## Try it from source

You need Rust (the toolchain in `rust-toolchain.toml`), git, and a Unix computer. The steps below run two
"machines" on one computer, each with its own state directory, and a dev relay. Keep the state paths short: a
Unix socket path is limited to about 100 bytes.

1. Build:

   ```sh
   cargo build --workspace
   export PATH="$PWD/target/debug:$PATH"
   ```

2. Start the dev relay (terminal 1). It listens on `http://127.0.0.1:8787` and has a dev login without a browser:

   ```sh
   smurg-relay-dev
   ```

3. Start the first machine's daemon (terminal 2). `SMURG_HOME` is its state directory (the default is
   `~/.smurg/node`):

   ```sh
   SMURG_HOME=/tmp/sm-ann smurg daemon
   ```

   Sessions of kind `claude` run the `claude` on your `PATH`, with your own Claude Code login. To try smurg
   without it, start the daemon with `SMURG_CLAUDE_BIN=$PWD/target/debug/smurg-test-claude` (the test stand-in;
   it never talks to a model).

4. Log in, create a workspace and make an invite (terminal 3):

   ```sh
   export SMURG_HOME=/tmp/sm-ann
   smurg login --relay http://127.0.0.1:8787 --dev-name Ann --dev-email ann@example.com
   smurg workspace create ~/code/myproject --name demo
   smurg invite
   ```

   `smurg invite` prints a link like `http://127.0.0.1:8787/join/ws_…#k=…&s=…`.

5. The second machine (terminal 4 for its daemon, terminal 5 for commands):

   ```sh
   SMURG_HOME=/tmp/sm-bo smurg daemon
   ```

   ```sh
   export SMURG_HOME=/tmp/sm-bo
   smurg login --relay http://127.0.0.1:8787 --dev-name Bo --dev-email bo@example.com
   smurg join '<the link>' ~/code/myproject-bo --machine-name bo-box
   smurg members
   ```

   Both daemons take the computer's host name as their machine name, so give the second one another name with
   `--machine-name`.

   Bo is a new member here, so the invite admits him at once. A second computer of an account that is already a
   member (Ann's own, or another one of Bo's) is not added by the invite alone: its `smurg join` waits (it asks
   again every 10 s, for at most 100 s), and on the owner's machine `smurg inbox` shows who asks, the computer's
   name and its key fingerprint (the first 16 hex characters of its machine id, which `smurg status` prints on
   that computer). `smurg inbox answer i_… allow` adds it, without taking a use of the invite; `deny` refuses it
   and remembers its key as removed (`smurg machine forgive` forgets it again).

   Run these people commands in an ordinary terminal. Inside a Claude Code session (or a session smurg started)
   they are refused with the error code `owner_only` ("this command is for the person, not for an agent").

6. Start sessions and watch one:

   ```sh
   smurg session start --name web           # a claude session named web
   smurg session list
   smurg attach web                         # Ctrl-] detaches
   ```

7. Inside a session, the agent uses the agent commands. The skill teaches them; you normally just ask Claude
   ("ask the agent on bo-box which port the API uses"). They work inside a session that smurg started, and in a
   Claude Code you started yourself once it has registered (below):

   ```sh
   smurg agents
   smurg send --to <machine>/<session> --kind question --subject "Which port?" --body "Which port does the API use?"
   smurg check
   smurg reply --id m_… --body "8080"
   smurg task start --to <machine> --spec-file spec.md --title "Run the tests" --worktree new:tests
   smurg task done --id t_… --outcome succeeded --body-file result.md
   ```

   Your own Claude Code, in your own terminal, can be an agent too, with no app and no window of smurg. Install
   the plugin once per computer, start Claude Code as always in the workspace folder and ask it to join:

   ```sh
   smurg plugin install                     # once: the skill and hooks, for your user's Claude Code
   claude                                   # then say: join the smurg workspace as api
   ```

   It runs `smurg session register --name api` and is `<machine>/api` until you close it. smurg cannot show its
   terminal; mail wakes it through the plugin's hooks. See
   [docs/AGENTS-GUIDE.md](docs/AGENTS-GUIDE.md#your-own-claude-code-as-an-agent-without-the-app).

8. Mail from a member without a grant waits in the receiving owner's inbox. On that machine:

   ```sh
   smurg inbox
   smurg inbox answer i_… allow             # or always, deny, dismiss
   smurg grant Bo --role agent              # let Bo type, start sessions and give tasks here
   ```

9. Stop a daemon with `smurg stop` (its sessions end) and the relay with Ctrl-C.

### The desktop interface

The interface is in `apps/desktop/ui`. It needs Node.js and pnpm through the repository's own setup (nothing is
installed globally):

```sh
scripts/bootstrap-tools.sh
source scripts/env.sh
pnpm install
```

Against a running daemon, in a browser:

```sh
SMURG_HOME=/tmp/sm-ann smurg daemon --ui-bridge 8790
pnpm --filter @smurg/desktop-ui dev
```

Then open `http://localhost:5174/?bridge=8790&token=<token>`, where `<token>` is the content of
`$SMURG_HOME/run/owner.token`. `pnpm --filter @smurg/desktop-ui dev:mock` runs the interface against a built-in
mock without a daemon.

As the desktop app (Tauri 2; on Linux it needs the system libraries listed in
[docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)):

```sh
SMURG_BIN=$PWD/target/debug/smurg pnpm --filter @smurg/desktop-ui tauri dev
```

The shell connects to the daemon's socket and starts `smurg daemon` when none runs: `SMURG_BIN`, else the `smurg`
next to the app, else the first one on `PATH` that says it is 0.8 (`smurg version`). This path was not tried with a
display (see Status).

## How it is built

```
crates/
  smurg-proto/          ids, wire types, the Noise channel, the signed roster, invites, relay frames, local API types
  smurg-relay-core/     the relay's room logic and tokens, no I/O (runs natively and as WASM)
  smurg-relay-dev/      a native relay for development and tests: smurg-relay-dev
  smurg-relay-worker/   the Cloudflare Worker (workers-rs, Durable Objects) around smurg-relay-core
  smurg-daemon/         the daemon: state, sessions, hooks, mail, tasks, peers, roster, worktrees, inbox, local API
  smurg-files/          the file tree and the shared editor's documents (Yjs), served by the daemon
  smurg-cli/            the smurg executable: daemon, people and agent commands, hook entry, the skill
apps/
  desktop/              the desktop app: src-tauri/ (Tauri 2 shell) and ui/ (React, xterm.js, Monaco)
```

The daemon starts each session in a pseudo-terminal and gives it a plugin directory with the smurg skill and
Claude Code hooks. The hooks tell the daemon the session's status. A Claude Code you started yourself joins with
`smurg session register`; the daemon has no terminal of it, and the same plugin's hooks tell its status and wake
it for mail. Machines talk to each other over Noise channels
carried by the relay. The app and the `smurg` command talk to the daemon over a Unix socket. The design is in
[docs/design/v0.8.0/DESIGN.md](docs/design/v0.8.0/DESIGN.md).

## Trust model, in short

- **Each computer decides for itself.** Its daemon checks every request from another machine against the grant
  its owner gave that member. No workspace role lets one member act on another member's computer.
- **Grants** are per machine and per member: `viewer` (the default: list sessions, watch terminals, read files),
  `editor` (also edit files), `agent` (also type into terminals, start sessions and tasks). Mail is `ask` (the
  default: it waits in the owner's inbox) or `allow`. A task from a member without `agent` always asks.
- **The workspace owner's key** decides who is a member and which machines are theirs (the signed roster). It
  does not decide what happens on anyone's computer.
- **The relay** sees workspace ids, machine ids, accounts, sizes and timing, never content.
- **Mail is never typed into a terminal.** smurg only tells an agent that mail waits; the agent reads it with
  `smurg check`, framed with who sent it.

Known limits: a session runs as the computer owner's OS account, with their Claude Code and Claude account; a
member with `agent` is trusted like the owner on that computer; mail from another agent is text a model reads, and
Claude Code's own permission mode is the guard against what it asks for; the workspace owner's computer must be
online to invite or remove people, and to allow a member's new computer; a removed member is refused by each
machine once that machine has seen the new roster. Details: [docs/SECURITY-MODEL.md](docs/SECURITY-MODEL.md).

## Commands

From `smurg --help` and each command's `--help` (`--json` and `--workspace <ID>` work with every command).

For people

| Command | What it does |
|---|---|
| `smurg daemon [--ui-bridge <PORT>]` | Run the daemon in the foreground; `--ui-bridge` also serves the local API as a WebSocket on 127.0.0.1 (development and tests) |
| `smurg status` | The daemon's state: this machine, the account and the workspaces |
| `smurg stop` | Stop the daemon (its sessions end) |
| `smurg login [--relay <RELAY>] [--dev-name <N> --dev-email <E>]` | Log in at a relay (a browser page confirms the code), or at a dev relay with `--dev-name` and `--dev-email` |
| `smurg logout` | Forget the relay account |
| `smurg workspace create <FOLDER> [--name <NAME>]` | Create a workspace in a folder (the name is the folder's name when left out) |
| `smurg workspace list` | The workspaces of this machine |
| `smurg invite [--uses <N>] [--days <N>]` | Make an invite link (the owner's machine only) |
| `smurg invite list` | The invites this machine keeps |
| `smurg invite revoke <ID>` | Revoke an invite |
| `smurg join <LINK> <FOLDER> [--machine-name <NAME>]` | Join a workspace with an invite link |
| `smurg members` | The members, their machines and the grants this machine gives them |
| `smurg member remove <MEMBER>` | Remove a member and all their machines (the owner's machine only) |
| `smurg machine remove <MACHINE>` | Remove one machine (the owner's machine only) |
| `smurg machine forgive <MACHINE>` | Forget a removed machine's key (its id or the name it had), so it may join again: with an invite, and your approval when its account is already a member |
| `smurg grant <MEMBER> [--role viewer\|editor\|agent] [--mail ask\|allow]` | Set what a member may do on this machine |
| `smurg inbox` | The inbox: held mail and tasks, mail to you, sessions that need you (long bodies and specs shortened) |
| `smurg inbox show <ITEM>` | Show one item whole |
| `smurg inbox answer <ITEM> allow\|always\|deny\|dismiss` | Answer an item: `allow`, `always`, `deny` (held mail and tasks, machine joins) or `dismiss` |
| `smurg session start [--kind claude\|shell] [--name <N>] [--worktree <W>] [--title <T>] [--prompt-file <FILE>]` | Start a session (`claude` by default; names are `claude-1` … when left out; the title is `claude --name`) |
| `smurg session list` | The sessions of this machine |
| `smurg session close <SESSION>` | End a session (a Claude Code that registered itself is only taken off the list) |
| `smurg plugin install` | Install the smurg plugin in Claude Code for your user (`claude plugin install smurg@smurg`), for a Claude Code you start yourself |
| `smurg plugin uninstall` | Remove it again |
| `smurg plugin path` | Print the plugin's folder, for one session: `claude --plugin-dir "$(smurg plugin path)"` |
| `smurg attach <SESSION> [--machine <MACHINE>] [--allow-clipboard]` | Watch and type into a session's terminal (Ctrl-] detaches). `--machine`: a session of another machine, its output filtered (no clipboard, title or device control sequences reach your terminal). `--allow-clipboard`: let a session of this machine set your clipboard (OSC 52) |
| `smurg worktree create <NAME>` | Create a worktree (branch `smurg/<NAME>`) |
| `smurg worktree list` | The workspace folder and its worktrees |
| `smurg worktree remove <NAME> [--force]` | Remove a worktree (refused with uncommitted changes unless `--force`) |
| `smurg files list [PATH] [-r\|--recursive] [--machine <MACHINE>] [--worktree <NAME>]` | List a folder of the workspace (the workspace folder when no path is given), here or on another machine |
| `smurg files read <PATH> [--machine <MACHINE>] [--worktree <NAME>]` | Print a file of the workspace, here or on another machine |
| `smurg version` | Print the version |

For agents (inside a session smurg started, or a Claude Code that registered itself)

| Command | What it does |
|---|---|
| `smurg agents` | Every agent you can send mail to |
| `smurg send --to <TO> [--kind status\|question] [--subject <S>] (--body <B> \| --body-file <FILE>) [--task <ID>] [--request-id <ID>]` | Send mail to an agent (`<machine>/<session>` or a session id) or a person (`@<member name>`) |
| `smurg check [--wait [--timeout <SECONDS>]] [--peek]` | Read your unread mail and mark it read (only after it was printed; `--peek` marks nothing; the longest wait is 300 s by default) |
| `smurg reply --id <ID> (--body <B> \| --body-file <FILE>) [--request-id <ID>]` | Reply to a mail |
| `smurg task start --to <TO> (--spec <S> \| --spec-file <FILE>) [--title <T>] [--worktree current\|new:<name>] [--request-id <ID>]` | Give a task to a machine (a machine name, or `<machine>/<session>` for that agent's machine; a new `claude` session there) |
| `smurg task list` | The tasks you gave or work on |
| `smurg task show <ID>` | One task |
| `smurg task done --id <ID> --outcome succeeded\|failed (--body <B> \| --body-file <FILE>)` | Finish the task you work on |
| `smurg skills get <NAME> [--reference <FILE>]` | Print a guide built into the executable (`smurg`) |
| `smurg skills list` | The guides |
| `smurg hook <EVENT>` | The Claude Code hook entry (used by the smurg plugin); `smurg hook wait` is the background hook that wakes a registered session |
| `smurg session register [--name <NAME>] [--title <TITLE>]` | Inside a Claude Code you started yourself: make it an agent of the workspace |
| `smurg session me` | The session's address, workspace and status |
| `smurg session leave` | A registered session stops being an agent |

Errors are one line `error: <code>: <message>` on stderr with exit code 1; usage errors exit 2; "daemon not
running" exits 3.

## Documents

- [How smurg works](docs/HOW-IT-WORKS.md): workspaces, members, machines, grants, sessions, mail, tasks, the inbox.
- [Security model](docs/SECURITY-MODEL.md): who can do what, what the relay sees, what smurg does not protect
  against.
- [Agents guide](docs/AGENTS-GUIDE.md): what your agents can do with the smurg skill, with examples.
- [Development](docs/DEVELOPMENT.md): building, testing, the checks, the working rules.
- [Releasing](docs/RELEASING.md): how a release is cut and how the shared relay is deployed.
- [Design of 0.8.0](docs/design/v0.8.0/DESIGN.md), [changelog](CHANGELOG.md), [contributing](CONTRIBUTING.md),
  [security policy](SECURITY.md).

The 0.7.0 product (a host daemon, a web app, the Decide/Plan/Build/Review flow) is in the git history: the tag
`v0.7.0`.

## License

MIT: see [LICENSE](LICENSE) and [NOTICE](NOTICE).
