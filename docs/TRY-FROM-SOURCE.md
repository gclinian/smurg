# Try smurg from source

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
   [docs/AGENTS-GUIDE.md](AGENTS-GUIDE.md#your-own-claude-code-as-an-agent-without-the-app).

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
[docs/DEVELOPMENT.md](DEVELOPMENT.md)):

```sh
SMURG_BIN=$PWD/target/debug/smurg pnpm --filter @smurg/desktop-ui tauri dev
```

The shell connects to the daemon's socket and starts `smurg daemon` when none runs: `SMURG_BIN`, else the `smurg`
next to the app, else the first one on `PATH` that says it is 0.8 (`smurg version`). This path was not tried with a
display (see Status).
