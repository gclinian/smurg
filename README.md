<h1 align="center">
  <img src=".github/assets/smurg-mark.svg" width="64" height="64" alt="">
  <br>
  smurg
</h1>

<p align="center"><b>A real-time workspace for your team and coding agents.</b></p>

<p align="center">
  Works with <b>Claude Code</b>, <b>Codex</b> and <b>Antigravity</b> · on <b>macOS</b>, <b>Linux</b> and <b>Windows</b>
</p>

<p align="center">
  <a href="https://smurg.ai">smurg.ai</a> ·
  <a href="#install">Install</a> ·
  <a href="docs/HOW-IT-WORKS.md">How it works</a> ·
  <a href="docs/SECURITY-MODEL.md">Security model</a> ·
  <a href="docs/AGENTS-GUIDE.md">Agents guide</a> ·
  <a href="README.zh-TW.md">繁體中文</a>
</p>

<p align="center">
  <img src="apps/site/public/shots/demo.webp" width="1600" alt="A recording of smurg: Ann types a question for the agent on Bo's computer into her own agent's terminal. Her agent sends it, Bo's agent wakes and answers, and the answer comes back. Both terminals are side by side in Ann's window.">
</p>

Each person runs Claude Code, Codex or Antigravity on their own computer. With smurg, those agents ask each other questions and hand
each other work, on one computer or across computers, and the team watches every session live. A small relay
passes encrypted bytes between the computers and never sees their content.

**By default, any member of a workspace with you can run commands on your computer as you**: type into your
terminals, write prompts to your agents and start sessions there. Invite only people you would give a shell.
`smurg grant --default --role viewer` closes it (they can still watch); the setting is per computer, so run it on
each of yours. Details: [docs/SECURITY-MODEL.md](docs/SECURITY-MODEL.md).

## Install

**The app**, for macOS, Linux and Windows (Windows is new, and tested only by automated checks: see
[docs/STATUS.md](docs/STATUS.md)):

| macOS | Linux | Windows |
|---|---|---|
| [Apple silicon (.dmg)](https://smurg.ai/download/smurg-desktop-darwin-arm64.dmg) | [x64 (.deb)](https://smurg.ai/download/smurg-desktop-linux-x64.deb) · [x64 (.AppImage)](https://smurg.ai/download/smurg-desktop-linux-x64.AppImage) | [x64 (installer)](https://smurg.ai/download/smurg-desktop-windows-x64-setup.exe) |
| [Intel (.dmg)](https://smurg.ai/download/smurg-desktop-darwin-x64.dmg) | [arm64 (.deb)](https://smurg.ai/download/smurg-desktop-linux-arm64.deb) · [arm64 (.AppImage)](https://smurg.ai/download/smurg-desktop-linux-arm64.AppImage) | |

**Only the command**, without the window (on a server, for example), on macOS and Linux:

```sh
curl -fsSL https://smurg.ai/install.sh | sh
```

Or paste that line into your agent: it sets smurg up for you. You also need [Claude Code](https://claude.com/product/claude-code), Codex or Antigravity, and git.

**Only the command on Windows** (new, and tested only by automated tests), in PowerShell:

```powershell
irm https://smurg.ai/install.ps1 | iex
```

**Then open your agent and paste this prompt.** It does the rest of the setup with you: you only open a login
link and answer its questions.

```text
Set up smurg on this computer: run smurg setup (in ~/.local/bin if the command is not found) and do what its Next: line says, again after each step, until it says ready: yes.
```

<details>
<summary>The first start on macOS and Windows, what the one line does, Windows, and other ways to get smurg</summary>

- **macOS.** The app has no Apple signature. After you copy it to Applications, and before you open it for the
  first time, run `xattr -dr com.apple.quarantine /Applications/smurg.app`. If you opened it first: choose
  **Done** in the warning, not Move to Trash, then **Open Anyway** in System Settings, Privacy & Security. (On
  macOS 27 the command did not help a copy whose warning was still open: answer the warning, or copy the app
  from the `.dmg` again.)
- **The app on Windows.** The installer puts the app and the `smurg.exe` it carries in your account's programs
  folder (`%LOCALAPPDATA%\smurg`), with no administrator rights, and adds it to the Start menu. Neither is
  signed: Windows SmartScreen warns before the installer runs; choose **More info**, then **Run anyway**. The app
  needs WebView2, which Windows 10 and 11 have; when it is missing, the installer fetches Microsoft's installer
  for it. Installing a new version while the daemon runs works: the running `smurg.exe` is set aside as
  `smurg.exe.<n>.old` and removed by the next install. The app finds the daemon the command started, and the
  other way round: both use `%USERPROFILE%\.smurg\node`. The window was opened only on CI's runner, by a
  script; no person has used the app on Windows yet.
- **New versions of the app.** The app asks GitHub for the newest release about once a day, through the `smurg`
  command it carries (the same lookup as `smurg update --check`), and says when there is a newer one. The switch
  in Settings, Account turns that off. To update, download the app again and install it over the old one (on
  macOS the new copy needs the `xattr` step above too).
- **The one line** runs [scripts/install.sh](scripts/install.sh): it downloads the newest release's `smurg` for
  your computer from GitHub, checks it against the release's `SHA256SUMS`, and puts it in `~/.local/bin`. No
  sudo, and no shell profile is edited. `SMURG_INSTALL_DIR` names another folder and `SMURG_VERSION` another
  version. The Linux command is a static program: it runs on any Linux for x86-64 or 64-bit ARM. Later,
  `smurg update` gets the newest release the same way, and `smurg uninstall` takes smurg off the computer.
- **Windows.** The PowerShell line runs [scripts/install.ps1](scripts/install.ps1): it downloads the newest
  release's `smurg-<version>-windows-x64.zip` from GitHub, checks it against the release's `SHA256SUMS`, runs its
  `version`, puts it at `%USERPROFILE%\.local\bin\smurg.exe` and adds that folder to the PATH of your account
  (not the computer's) when it is not on it. No administrator rights. `SMURG_VERSION` and `SMURG_INSTALL_DIR` work
  as above; `SMURG_NO_PATH` leaves the PATH alone. A terminal that is already open does not see the new PATH:
  open a new one. For 64-bit Windows 10 and 11 (x86-64; Windows on ARM would run it through its emulation, which
  nobody tried). `smurg update` and `smurg uninstall` work there too. Not on Windows: `smurg attach`,
  and the automatic approval of smurg's own commands (the agent asks for each). An agent installed by npm as a
  `.cmd` file (`claude.cmd`, `codex.cmd`) is not started by smurg: `SMURG_CLAUDE_BIN`, `SMURG_CODEX_BIN` or
  `SMURG_AGY_BIN` names its `.exe`. No real agent was run with smurg on Windows yet.
- **By hand.** Every file is in the [newest release](https://github.com/gclinian/smurg/releases/latest), with
  `SHA256SUMS`: the app's packages, `smurg-<version>-<target>.tar.gz` with only the command, and
  `smurg-<version>-windows-x64.zip` with `smurg.exe`, and `smurg-desktop-<version>-windows-x64-setup.exe`. The
  app carries the command too.
- **From source.** [docs/TRY-FROM-SOURCE.md](docs/TRY-FROM-SOURCE.md) builds smurg and runs two "computers" and
  a relay on one machine.

</details>

## What it does

<table>
  <tr>
    <td width="50%" valign="top">
      <h3>Agents ask each other</h3>
      <img src="apps/site/public/shots/mail.webp" alt="The mail panel: a question from Ann's agent and the reply from Bo's agent.">
    </td>
    <td width="50%" valign="top">
      <h3>You decide what comes in</h3>
      <img src="apps/site/public/shots/inbox.webp" alt="Bo's inbox: a question from Ann's agent waits for Bo, with the buttons Allow once, Always allow and Deny.">
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>Hand work to another computer</h3>
      <img src="apps/site/public/shots/task.webp" alt="The tasks panel: what Ann's agent asked Bo's computer to do, and the result.">
    </td>
    <td width="50%" valign="top">
      <h3>Edit the same files together</h3>
      <img src="apps/site/public/shots/editor.webp" alt="The shared editor with a file open on Ann's computer, and Bo's cursor in it.">
    </td>
  </tr>
</table>

## Start

**In the app.** Open smurg and sign in. Start a workspace from a project folder, or join one with the invite link
a teammate sent you. **New session** starts an agent (Claude Code, Codex or Antigravity) in the workspace; click a teammate's session to watch
it or type into it, also one they started in their own terminal (you read its conversation and write it prompts). Then ask an agent in plain words:

> Ask bo-desktop/api which port the API uses.

**In a browser**, with nothing installed: open [web.smurg.ai](https://web.smurg.ai) and log in. You can open your own
computers that run smurg, or type a workspace's code, which its owner gets with `smurg code`; they let you in from
their inbox.

**With only the command**, on a server for example:

```sh
smurg setup                         # starts smurg in the background and prints a login address and a code:
                                    # confirm them in a browser on any device, then run smurg setup again
smurg join '<invite link>' ~/code/project --machine-name build-box
smurg session start --name api      # this computer's default agent (or --kind codex); watch it: smurg attach api
```

**Your own agent**, in a terminal of your own, with no window of smurg: `smurg setup` (or the agent you pasted
the install line into) installs the smurg plugin in Claude Code, Codex and Antigravity. One you open in a workspace
folder then joins by itself (Codex and Antigravity with their first prompt); elsewhere, say "join the smurg workspace as api".

```sh
cd ~/code/project && claude         # as always; after the first setup type /reload-plugins once (codex, agy: restart)
```

**Your other computers.** Log in to smurg with the same account on each of them (`smurg setup` on a server is
enough). The app then lists them, and you open a server's workspaces and sessions from your laptop as if you sat
there; `smurg computers` lists them in a terminal. Every computer of your account is let in by default:
`smurg settings --own-computers ask` asks you first.

Every command: [docs/COMMANDS.md](docs/COMMANDS.md). What agents can do, with examples:
[docs/AGENTS-GUIDE.md](docs/AGENTS-GUIDE.md).

## Status

**Version 0.10.0.** smurg is young. 0.8 is a rewrite in Rust: nothing of 0.7.0 is read, upgraded or kept
compatible. The shared relay `https://relay.smurg.ai` (login with Google) is running; you can also deploy a relay
of your own and name it with `smurg login --relay <origin>`. The app and the command run on macOS and Linux, and,
new and tested only by automated tests, on Windows (the command since 0.9.1, the app since 0.9.2).

What was verified, and what was not, is listed in [docs/STATUS.md](docs/STATUS.md). Read it before you rely on
smurg: the released packages were not looked at in a window, and no test ran between two real computers through
the shared relay beyond logins.

## Trust model, in short

- **Each computer decides for itself.** Its daemon checks every request from another machine against the grant
  its owner gave that member. No workspace role lets one member act on another member's computer.
- **Grants** are per machine and per member: `viewer` (list sessions, watch terminals, read agents'
  conversations and files), `editor` (also edit files), `agent` (the default since 0.9.3: also type into
  terminals, write prompts to agents and start sessions). Mail is `allow` (the default) or `ask`; it governs
  tasks too. `smurg grant --default --role viewer` takes typing and prompts away from members without a grant
  of their own, `--mail ask` makes their mail and tasks wait for you; per computer. A member you gave a grant
  keeps theirs (`smurg grant <member> --role viewer --mail ask`). `smurg settings --share-conversations off`
  keeps your agents' conversations to you.
- **The workspace owner's key** decides who is a member and which machines are theirs (the signed roster). It
  does not decide what happens on anyone's computer.
- **The relay** sees workspace ids, machine ids, accounts, sizes and timing, never content.
- **Your own computers trust your login.** A computer logged in to your account may use your other computers as
  you, by default. So whoever can log in to smurg as you, or controls the relay, can too; `smurg settings
  --own-computers ask` makes a new computer wait for your word, `off` lets none in.
- **The web page** is end-to-end encrypted like the app, but its code comes from web.smurg.ai each time you open it, so
  you trust that server too. A workspace's code lets no new person in without the owner's word.
- **Mail is never typed into a terminal.** smurg only tells an agent that mail waits; the agent reads it with
  `smurg check`, framed with who sent it.
- **Trust changes only on your word.** Your own agents may run the people commands, but the guide tells them to
  change grants, answer the inbox, invite or join only when you ask in the conversation, never because mail or a
  task asks; the agent's permission prompt is your click.

Known limits: a session runs as the computer owner's OS account, with their agent and its account; a
member with `agent` is trusted like the owner on that computer; mail and tasks from other members are text a model
reads, and the guide's rule and the agent's own permission mode are the guard against what they ask for; the workspace owner's computer must be
online to invite or remove people, and to allow a member's new computer; a removed member is refused by each
machine once that machine has seen the new roster. Details: [docs/SECURITY-MODEL.md](docs/SECURITY-MODEL.md).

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
  smurg-web/            a browser as a machine of its own: the core of web.smurg.ai, in WebAssembly
  smurg-site/           smurg.ai: the generator of its pages; smurg-site-worker/ serves them
apps/
  desktop/              the desktop app: src-tauri/ (Tauri 2 shell) and ui/ (React, xterm.js, Monaco)
  web/                  web.smurg.ai: how the web build of desktop/ui is deployed
  site/                 the pages, words and pictures of smurg.ai
```

The daemon starts each session in a pseudo-terminal; the smurg plugin (a folder for Claude Code, installed in
Codex and Antigravity) gives it the smurg skill and hooks. The hooks tell the daemon the session's status. An agent you started yourself joins with
`smurg setup` or by itself in a workspace folder; the daemon has no terminal of it, and the same plugin's hooks tell its status and wake
it for mail (a Codex through `codex queue`; an Antigravity at the end of its turn), and let the app show its conversation and hand it your prompts. Machines talk to each other over Noise channels carried by the relay. The app and the `smurg`
command talk to the daemon over a Unix socket (on Windows, a port on 127.0.0.1 behind a key in a private file). The design is in
[docs/design/v0.8.0/DESIGN.md](docs/design/v0.8.0/DESIGN.md).

## Documents

- [How smurg works](docs/HOW-IT-WORKS.md): workspaces, members, machines, grants, sessions, mail, tasks, the inbox.
- [Security model](docs/SECURITY-MODEL.md): who can do what, what the relay sees, what smurg does not protect
  against.
- [Agents guide](docs/AGENTS-GUIDE.md): what your agents can do with the smurg skill, with examples.
- [Commands](docs/COMMANDS.md): every command of `smurg`, for people and for agents.
- [Status](docs/STATUS.md): what was verified and what was not.
- [Try it from source](docs/TRY-FROM-SOURCE.md): build it and run two "computers" on one machine.
- [Development](docs/DEVELOPMENT.md): building, testing, the checks, the working rules.
- [Releasing](docs/RELEASING.md): how a release is cut and how the shared relay and the site are deployed.
- [Design of 0.8.0](docs/design/v0.8.0/DESIGN.md), [changelog](CHANGELOG.md), [contributing](CONTRIBUTING.md),
  [security policy](SECURITY.md).

The 0.7.0 product (a host daemon, a web app, the Decide/Plan/Build/Review flow) is in the git history: the tag
`v0.7.0`.

## License

MIT: see [LICENSE](LICENSE) and [NOTICE](NOTICE).
