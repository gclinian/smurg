# Changelog

Every released version's changes are recorded here (the format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and version numbers follow
[Semantic Versioning](https://semver.org/)). A version's section is also its release notes; a version without a
section is not released. The entries of 0.7.0 and earlier link to documents that were removed in 0.8.0: read them
at the tag `v0.7.0`.

## [0.12.0] - 2026-12-29

### Changed

- **Sharing a workspace on relay.smurg.ai now costs money.** Working alone stays free, on all your computers. A workspace
  is shared once another account is a member: the first time that happens, 7 free days start, with up to 3 shared
  workspaces and no card. After that it is US$20 a month for 5 shared workspaces and US$5 for each more; the people you invite
  do not pay. When a trial or a subscription ends, the others can no longer connect; nothing is deleted, and
  sharing comes back by itself. [Prices](https://smurg.ai/pricing/), [terms](https://smurg.ai/terms/). A relay of your
  own has no such limit.
- **To share a workspace there, its owner needs smurg 0.11.2 or later** on the computer that made it (`smurg update`).
  The people they invited may keep an older one.

### Added

- **Settings → Plan** on the page: where you stand, what is shared, pay, add or give up places, stop sharing one workspace
  for another, cancel. The payment and the card are on the page of [Polar](https://polar.sh), the seller.
- `smurg plan` shows the same in a terminal, and only shows it: no command and no agent can spend money.
- Whoever wants to join when no place is left waits in the owner's inbox, which says what one more costs. They are let in once it is paid.
- Emails to the owner: when the trial starts, 3 days and 1 day before it ends, when somebody waits, and when a charge fails.
- A member of a workspace that is not shared any more is told so, on the page and by the command.

### Fixed

- Settings that were opened while the page was still finding your computers no longer close by themselves.
- The inbox says whether somebody came with an invite link or the workspace's code.

## [0.11.2] - 2026-12-27

### Fixed

- **A deleted workspace no longer counts** towards the 50 workspaces an account may have at the relay. The command tells
  the relay when it deletes one, and again later when the relay does not answer.

### Added

- A relay can be set to let only the owner and the accounts the owner's computer names into a shared workspace, and to
  limit how many workspaces an account shares. This is **off**, on the shared relay too: nothing changes for anybody,
  and nothing is reported to a relay that does not ask. What such a relay learns is in the
  [security model](docs/SECURITY-MODEL.md), how it is set in [RELEASING.md](docs/RELEASING.md).
- When a relay refuses a workspace, the command says the relay's reason where it said `HTTP 403`.

### Changed

- **The shared relay keeps the name and email address of the people who log in**, so that the maintainer can write to
  them: about their account, and with product news that can be unsubscribed from. The login pages say so, and only a
  login from such a page is kept. The [privacy policy](https://smurg.ai/privacy/#email) says what, for how long and
  who receives it. A relay of your own keeps none unless you set `CONTACTS_PRIVACY_URL`.

## [0.11.1] - 2026-12-26

### Fixed

- **One computer listed twice, on two versions.** When `~/.smurg` was deleted while smurg ran and smurg was set up
  again, the old daemon went on beside the new one: the account showed the computer twice, the old one kept its
  version and its workspaces, and no command reached it any more. A daemon whose state folder was deleted now stops
  by itself (within seconds once a new one took its place, after a minute otherwise), and it leaves the new one's
  socket and files alone. A daemon older than this version does not know that yet: the page tells you which process
  it is and how to end it when you delete a workspace that is in it.
- A daemon no longer lists itself among the other computers of the account when it finds the list another daemon
  left in its folder.

### Added

- `smurg computers forget <computer>`, and **Remove** beside a computer that is not online on the page: a computer
  that is gone for good leaves the list, with the workspaces it had. Not for one that is online or blocked.
- The page says which smurg version each computer runs.

### Changed

- When a workspace is deleted, its code is taken back at the relay by the command too, not only by the page.

## [0.11.0] - 2026-12-18

### Removed

- **The desktop app.** 0.10.0 was its last version. smurg's window is now the page in the browser,
  <https://web.smurg.ai>: the same workspaces, terminals, conversations, inbox and editor, with nothing to install or
  update. A release carries only the `smurg` command from now on (no `.dmg`, `.deb`, `.AppImage` or Windows
  installer), and the site and the READMEs no longer offer the app.
- If you have the app: your computer still needs the `smurg` command, which the app carried. Before you remove the
  app, install the command with the one line of <https://smurg.ai> and run `smurg setup`. Your login and your
  workspaces stay (they are in `~/.smurg/node`, not in the app). An app that stays installed keeps working with the
  daemon it starts, gets no fixes, and its "Download" button now opens a page that says this
  (<https://smurg.ai/desktop/>).
- The `smurg` command works as before, and so does everything on the computers: the daemon, the agents, mail,
  tasks, grants.

### Added

- **Log in and Sign up on <https://smurg.ai>.** The top bar of every page has both, and the first button of the home
  page opens smurg in the browser. Signing up is logging in with Google for the first time: there is no other
  account.
- **A new look for the page.** A neutral ground with ink and amber, in light and dark, the fonts Inter and
  JetBrains Mono carried by the page itself (nothing is fetched from another site). The login is one card with
  "Continue with Google", and it says "Create your account" when you come from Sign up. The home after the login has
  the field for a workspace's code first, then your workspaces and the computers of your account, and the three
  lines that put smurg on a computer, each with a copy button. Your initials at the top right open a menu with
  Home, Settings and Log out.

### Changed

- The install lines on the site and in the READMEs are now the one way to put smurg on a computer, and the site
  lists the command's files for every system (the `.zip` for Windows too).
- The third-party notices now cover the page's core in WebAssembly as well, and no longer the app's shell.
- `smurg invite` prints only the `https://` link. The `smurg://` form of it was the desktop app's; `smurg join`
  still reads one.
- The documents and the messages of the command say "the page" where they said "the app". The fixed sentence in
  front of a prompt you write for an agent you started yourself still says "in the smurg app", so that agents and
  computers with an older smurg keep recognising it.

## [0.10.0] - 2026-12-18

### Added

- **smurg in the browser: <https://web.smurg.ai>.** Log in, and work with nothing installed: sessions, terminals,
  agents' conversations, files and the shared editor, the inbox, as in the app. The page lists the computers of your
  account that are online; one with smurg 0.8.6 or later opens without any code. The browser is a machine of its
  own with a key of its own, so what it exchanges with the computers stays end-to-end encrypted and the relay reads
  none of it. One tab at a time is connected; logging out forgets the key and the workspaces in that browser.
- **Workspace codes.** A new workspace has a code of eight letters; `smurg code` (or Settings in the app) shows it,
  and makes one for an older workspace.
  People log in on the page, type them (the workspace's id works as well) and wait; the owner sees their name and
  email in the inbox and allows or refuses each. Nobody new comes in without that. `smurg code --new` ends the old
  code, `--off` takes it away. A code needs 0.10.0 on the owner's computer; the
  other computers of the workspace may be older.
- An invite link opens on the page as well: whoever has no smurg installed logs in there and joins.
- For a relay of your own: `WEB_ORIGINS` (the dev relay: `--web-origin`) names the page that may use its login, and
  `apps/web` deploys the page ([docs/RELEASING.md](docs/RELEASING.md), section 5).

### Changed

- Mail to a person (`@name`) goes to their computers, never to a browser. When a person has only a browser the
  sender is told.

### Security

- **An account that is a member already comes in with another browser without a question**, with the same grants.
  Whoever can log in as that person can do this, and so can the relay when the workspace has a code. `smurg settings
  --own-computers ask` (or `off`) on the owner's computer makes each new browser wait for the owner. The default stays
  open, like the default grant `agent`.
- The relay decides which workspace a code leads to, while an invite link carries the fingerprint of the workspace's
  key. To join with a computer, not a browser, prefer the link.
- The page's code comes from its server each time it is opened, so a person who uses it trusts that server as well
  ([docs/SECURITY-MODEL.md](docs/SECURITY-MODEL.md), "The page in the browser").

### Known limits

- A terminal of another member's computer that was started from a browser keeps the size it was started with and is
  scaled to the pane. Your own computers' terminals follow the window.
- The page was tried in Chrome on Linux only.

## [0.9.5] - 2026-12-14

### Added

- **End or remove any session, on any computer of the workspace where you may.** In the app, the pane's head and
  each session's row in the sidebar have one action: End (a session smurg started), Take off the list (a Claude
  Code, Codex or Antigravity its person started: it keeps running in its own terminal) or Remove from the list
  (an ended one). Each asks first and says what happens. Where it cannot be done the button stays, disabled, and
  says why: you do not have the role `agent` on that computer, that computer runs an older smurg, or it is
  offline. The command takes the address `smurg agents` shows: `smurg session close <machine>/<session>`.
  On another computer it needs the role `agent` there (the default) and smurg 0.9.5 there; an older one is never
  asked, and you are told to update smurg there.
- **Ended sessions leave the list by themselves** a day after they ended. Until then the last screen stays
  readable in an open pane.
- **Take a workspace off a computer:** `smurg workspace remove <id or name> [--yes]`, and "Remove this workspace
  from this computer" at the end of Settings (and in the note of a workspace that ended, that this computer was
  removed from, or that is damaged). It never touches the project folder, its files, its git worktrees or the
  agents' own files: it deletes smurg's state of the workspace on this computer, ends the sessions smurg started
  in it (it asks first, and names them) and takes the agents that registered themselves off the list. Without
  `--yes` the command only says what would happen.
  - On a member's computer, the owner's computer is first asked to take this computer out of the roster. It is
    not remembered as removed: it can join again with a new invite. When the owner's computer is offline the
    workspace is still removed here, and the output says that the owner's roster still lists this computer and
    that the owner can run `smurg machine remove`.
  - On the owner's computer, **the workspace ends for every member**: nobody can invite or be added any more.
    The other computers that are online are told, show that the workspace ended, keep their folders, and can
    remove it the same way. One that is offline then is not told; it shows the workspace offline until its
    person removes it.
  - It is a people command: your agent runs it only when you ask in the conversation, and smurg's plugin never
    approves it.

### Changed

- `smurg session close` on a registered session takes it off the list at once (before, it stayed listed as
  ended), and the plugin does not add that agent again by itself; `smurg session register` adds it again.

### Known limits

- The relay keeps a removed workspace's entry: it still counts towards the limit of workspaces per account.

## [0.9.4] - 2026-12-14

### Fixed

- **The app showed no terminal on a computer with more than one workspace.** The pane said "there are several
  workspaces: name one with --workspace", for a session of this computer and for one of another computer, and
  nothing typed arrived; the Code view's files and worktrees and a new session's worktree failed the same way. A
  workspace that smurg lists as damaged counted as one, so one good workspace and one damaged one was enough.
  The app did not say which workspace its request was about, and smurg on the computer refuses to choose between
  two. The app now names the workspace on screen in every such request. **Update the app** on the computer you
  look from (this is in the app, not in the command).
- smurg on the computer also finds the workspace itself when a request about one session names none: a session
  of this computer is in its own workspace, and another computer that is in only one of your workspaces is
  asked in that one. So an app older than 0.9.4 shows the terminal again once `smurg update` has run on its
  computer, unless the other computer is in two of your workspaces. A request that is not about one session
  (a list of files, of worktrees, of sessions) still has to name the workspace when there are several.

## [0.9.3] - 2026-12-14

### Changed

- **The default grant is now `agent` with mail `allow`: by default, any member of a workspace with you can run
  commands on your computer as you.** A member without a grant of their own can type into your terminals, write
  prompts to your agents and start sessions on your computer, and their mail and tasks run without asking.
  Invite only people you would give a shell. **One command closes it**: `smurg grant --default --role viewer`
  (they can then watch, not type; add `--mail ask` to make their mail and tasks wait for you), or the default
  row in the app's Settings. The setting is per computer: run it on each of yours. **Computers that already run
  smurg:** one whose owner never set the default gets the new one with the update; one whose owner set it
  (`smurg grant --default`, also only `--mail`) keeps what was set, and so does one whose `grants.json` was
  damaged (viewer, ask). A grant you gave one member is never touched. `smurg status`, `smurg members` and the
  last line of `smurg setup` say so in one sentence, with the command that closes it.
- The fixed sentence in front of your own prompt from the app now says that smurg uses these words only for a
  prompt of the owner of the computer, never for mail or for what another member wrote.

### Added

- **The conversation of every registered session of a workspace in the app**, also on another member's computer:
  an agent its person started in a terminal of their own (Claude Code, Codex or Antigravity). Every member reads
  it (any role); a member with `agent` on that computer (by default, every member) writes it prompts, and a
  `viewer` or `editor` gets a field that is off and says who can allow it, and how (`smurg grant <member> --role
  agent`). Each prompt shows who wrote it. A waiting prompt can be taken back by who wrote it or by the
  computer's owner, not by a third member.
- **A member's prompt is handed over under a sentence of its own** that names the member, says that it is not
  the user's word and that the owner gave them the role agent. The guide tells agents that it is a request of
  that member, never their user's word for the commands that change trust.
- A member's name is their own choice, so smurg keeps it inside its quotation in that sentence (quotes in a name
  become `'`, and a long name is cut), and a suggested `smurg grant` command carries the name only when it is one
  harmless word; else it says `<member>`.
- **One switch keeps the conversations to you**: `smurg settings --share-conversations off`, or the switch in the
  app's Settings ("Let other members read the conversations of the agents you start in your own terminals"). On
  by default. Off, other members are refused reading and prompts; your own computers are not affected. With
  `auto_register` on, an agent you open in a workspace folder joins by itself, so its whole conversation is
  readable by every member unless this switch is off.
- The peer feature `transcript`: a computer that runs an older smurg is never asked, and the app says that
  smurg must be updated there. The local API is at 5 (`API_SHARED`): `session.transcript`, `session.prompt` and
  `session.prompt.drop` take `workspace` and `machine`, and work through `via`.

## [0.9.2] - 2026-12-13

### Added

- **The desktop app for Windows**, new and tested only by automated checks: the installer
  `smurg-desktop-X.Y.Z-windows-x64-setup.exe` for 64-bit Windows 10 and 11 (x86-64). It installs the app for
  your account only (no administrator rights) and carries `smurg.exe`, which the app starts as the daemon, as
  the other apps carry `smurg`. WebView2 comes with Windows 10 and 11; when it is missing, the installer fetches
  Microsoft's installer for it. The app registers `smurg://` links. On CI's runner the window opened once and
  started its own daemon; no person has used the app on Windows yet: [docs/STATUS.md](docs/STATUS.md) says what
  was verified and what was not.
- The installer and the app are not signed: Windows SmartScreen warns before the first run ("More info", then
  "Run anyway").
- Installing a new version while the daemon runs from the app's `smurg.exe` works: the installer sets the
  running file aside as `smurg.exe.<n>.old` (Windows lets a running program's file be renamed, not replaced),
  the daemon goes on until it is stopped, and the next install removes the old file.
- smurg.ai offers the installer at `/download/smurg-desktop-windows-x64-setup.exe`, and the app's update check
  points a Windows computer there.

### Fixed

- The desktop app 0.9.0 and 0.9.1 refused the `smurg` of their own release: it took only a smurg 0.8, so it said
  that no smurg was found and started no daemon, and it refused a running 0.9 daemon. It now takes any smurg
  from 0.8.0 on (older ones are a different program of the same name).
- `smurg stop` could end with `unavailable: the daemon closed the connection` when the daemon ended before its
  answer was written.

### Known limits on Windows

Each is refused or said by the command itself.

- `smurg attach` does not run there.
- smurg's own commands are not approved automatically (the rules are written for a POSIX shell): the agent asks
  its own permission question for each `smurg` command.
- smurg does not start a session for an agent whose command is a batch file (`claude.cmd`, `codex.cmd`, as npm
  installs them; `cmd.exe` would read a prompt as commands). The refusal names `SMURG_CLAUDE_BIN`,
  `SMURG_CODEX_BIN` and `SMURG_AGY_BIN`, which point smurg at the program's `.exe`.
- A hook command of Codex or Antigravity whose path has a space runs in Git Bash and `cmd.exe`, not in
  PowerShell.
- A workspace inside a folder that OneDrive keeps in sync may not work: smurg refuses every reparse point, and
  OneDrive's placeholders are reparse points.
- The installer and the app are not signed (above).

## [0.9.1] - 2026-12-13

### Added

- **The `smurg` command for Windows**, new and tested only by automated tests: `smurg.exe` for 64-bit Windows 10
  and 11 (x86-64), in the release file `smurg-X.Y.Z-windows-x64.zip`. Windows on ARM runs it through the system's
  emulation; nobody tried that. No real agent (Claude Code, Codex, Antigravity) was run with smurg on Windows
  yet: [docs/STATUS.md](docs/STATUS.md) says what was verified and what was not.
- **Install on Windows**, in PowerShell: `irm https://smurg.ai/install.ps1 | iex` (`scripts/install.ps1`). It
  downloads the newest release's zip from GitHub, checks it against the release's `SHA256SUMS`, runs its
  `version`, puts it at `%USERPROFILE%\.local\bin\smurg.exe` and adds that folder to the PATH of your account
  (not the computer's) when it is not on it. No administrator rights. Settings: `SMURG_VERSION`,
  `SMURG_INSTALL_DIR`, `SMURG_NO_PATH` (leave the PATH alone). A terminal that is already open does not see the
  new PATH: open a new one.
- `smurg update` and `smurg uninstall` work on Windows. Windows does not let the file of a running program be
  written or deleted, only renamed: an update sets the old file aside as `smurg.exe.<id>.old` and the next
  install removes it; an uninstall renames its own file, which is deleted a moment after the command ended.
  `smurg uninstall` does not touch the PATH of your account (other programs may be in the same folder).
- Inside: on Windows the local connection between the app or the command and the daemon is a port on
  127.0.0.1 behind a key in a private file, and the state folder is `%USERPROFILE%\.smurg\node`
  ([DESIGN.md](docs/design/v0.8.0/DESIGN.md), section 11a).

### Fixed

- `smurg stop` could end with an internal error on macOS when the daemon closed the connection just before the
  command set its read timeout.
- A `login.cancel` sent right after `login.wait` on the same connection could be handled first; the wait then
  answered "no login in progress" instead of the cancel's error.

### Known limits on Windows

Each is refused or said by the command itself.

- There is no desktop app for Windows; only the command.
- `smurg attach` does not run there.
- smurg's own commands are not approved automatically (the rules are written for a POSIX shell): the agent asks
  its own permission question for each `smurg` command.
- smurg does not start a session for an agent whose command is a batch file (`claude.cmd`, `codex.cmd`, as npm
  installs them; `cmd.exe` would read a prompt as commands). The refusal names `SMURG_CLAUDE_BIN`,
  `SMURG_CODEX_BIN` and `SMURG_AGY_BIN`, which point smurg at the program's `.exe`.
- A hook command of Codex or Antigravity whose path has a space runs in Git Bash and `cmd.exe`, not in
  PowerShell.
- A workspace inside a folder that OneDrive keeps in sync may not work: smurg refuses every reparse point, and
  OneDrive's placeholders are reparse points.

## [0.9.0] - 2026-12-13

### Added

- **Two more agents: Codex and Antigravity.** Beside Claude Code, smurg now runs the OpenAI Codex CLI (`codex`)
  and Google's Antigravity CLI (`agy`) as agents. They send and get mail, give and take tasks, and are watched
  like a Claude Code. `smurg session start --kind codex|antigravity` starts one, and the app's New session dialog
  offers the agents found on that computer. Only the command-line programs are supported: not Codex's app, a
  Codex in an editor, or Antigravity's app and IDE.
- **The default agent of a computer.** A task's worker and a session started without a kind run the computer's
  default agent: the setting `default_agent` (`smurg settings --default-agent claude|codex|antigravity`, or
  `auto` to take the choice back), else the first of `claude`, `codex` and `agy` found on the computer. The app's
  Settings have the same choice ("Agent for new sessions and tasks"). `smurg status` lists the agents found and
  the default.
- **The plugin for every agent found.** `smurg setup` and `smurg plugin install` install smurg's plugin in each
  agent whose command is found: in Claude Code as before, in Codex as a local marketplace (`codex plugin
  marketplace add`, `codex plugin add smurg@smurg`), in Antigravity with `agy plugin install`. `--agent
  claude|codex|antigravity` limits `smurg plugin install`, `uninstall` and `path` to one of them. `smurg plugin
  uninstall` and `smurg uninstall` remove it from each. Codex and Antigravity keep a copy of the plugin, so after
  `smurg update` run `smurg setup` once to install it again (the update says so); until then smurg refuses to
  start a Codex or Antigravity session and names `smurg setup`. Codex and Antigravity load the plugin only when
  they start, and Codex then asks once to trust smurg's hooks ("Hooks need review": choose "Trust all and
  continue"); `smurg setup` says so.
- **A Codex or Antigravity you started yourself becomes an agent by itself**, with its first prompt, by the same
  rules and the same switch (`auto_register`) as a Claude Code: in a workspace folder, not in your home folder,
  not after `smurg session leave`. A Codex shows one line when it joined; an Antigravity shows nothing. Asked to,
  each runs `smurg session register` elsewhere, and `smurg session leave` stops it. Its default name follows its
  program (`codex-1`, `agy-1`).
- **Mail wakes them.** A Codex (started by smurg or by you) is woken through `codex queue`, which puts smurg's
  fixed line into the open Codex as its next prompt, by the same rules as the line typed for Claude Code (idle,
  nothing waiting, not twice for the same mail). When `codex queue` fails, a session smurg started gets the line
  typed and a Codex you started gets it at the end of its next turn. An Antigravity smurg started gets the line
  typed into its terminal. An Antigravity you started cannot be woken while it is idle: it hears of its mail at
  the end of its next turn or when it runs `smurg check`. Its sender is told (`smurg cannot wake it`), and `smurg
  agents` says when it will read the mail.
- **The app shows the conversation of a Codex or Antigravity you started yourself and takes your prompts for
  it**, as 0.8.7 did for Claude Code, read from the conversation file each program keeps. A Codex gets your
  prompt through `codex queue`: at once while it is idle. An Antigravity gets it at the end of its next turn.
- **smurg's own commands are approved in both**, by the same rules as in Claude Code: its read-only commands and
  an agent's own `send`, `reply`, `task start` and `task done`, one plain command at a time. Codex asks smurg's
  hook at `PermissionRequest`, Antigravity at `PreToolUse`.
- The guide built into `smurg` and its setup guide speak to all three agents: how each loads the plugin, and
  which can be woken while idle.
- The protocol: a session keeps `kind: claude` on the wire for every agent and carries a new optional field
  `agent` (`claude`, `codex`, `antigravity`; left out, Claude Code). The local API number is 4 (`API_AGENTS`):
  `status` answers `agents` and `default_agent`, `settings.set` takes `default_agent` and `default_agent_auto`,
  `session.start` and `session.register` take `agent`. Machines announce the peer feature `agents`. A computer
  with an older smurg is never asked to start a Codex or Antigravity: the request is refused with a text that
  says to update smurg there. An older app shows these sessions as agent sessions.

### Changed

- `smurg session start` without `--kind` starts the computer's default agent, which is Claude Code unless you
  chose another or Claude Code is not found. A session's `--title` is passed only to Claude Code (`claude
  --name`).
- The texts of the command, the app and the guide say "agent" where they said "Claude Code" and mean any of the
  three: the settings `auto_register` and `approve_messages`, the answer `smurg cannot wake it` (it has not loaded
  smurg's plugin, or it is an Antigravity its user started), the panes of a registered session, and `smurg session
  list`, which shows `codex`, `antigravity` and `(registered)` in its kind column.
- After `smurg update`, the `Next:` line asks for `smurg setup` also when only the copy in Codex or Antigravity is
  of the older version.

## [0.8.7] - 2026-12-12

### Added

- **The app shows what a Claude Code you started yourself says and does, and takes your prompts for it.** A
  Claude Code that you started in a terminal of your own and that registered with smurg has no terminal for
  smurg to show. Its pane in the desktop app now shows its conversation instead: what was typed in its terminal,
  what it answered, each tool it called and the start of each result, read from the conversation file that Claude
  Code keeps. A field under it hands your next prompt to that Claude Code: at once while it is idle, at the end
  of its turn while it works. A prompt that still waits can be taken back. This works on the computer the session
  runs on and, in the app on another computer of your account, after you open that computer from the list at
  the top of the sidebar: a server without a screen is read and prompted from the app on your laptop.
- It is not a terminal. A question that Claude Code itself asks (a permission prompt, a menu) and slash commands
  are answered in that Claude Code's own terminal; while such a question is open, a prompt waits, and the pane
  says so. What Claude Code does with a prompt is decided under its own permission mode. For a full terminal in
  the app, let smurg start the session (New session in the app, or `smurg session start`).
- Only you read it and write to it: both need the owner token of the computer the session runs on, which the
  app on that computer has and which another computer of your account uses when that computer lets it in (the
  setting `own_computers`). Another member of the workspace never sees the conversation through smurg, whatever
  their grant, and an agent cannot prompt another one this way. The daemon reads the conversation file only when
  asked and keeps no copy. See [the security model](docs/SECURITY-MODEL.md).
- The guide built into `smurg` tells an agent how such a prompt looks (it starts with a fixed sentence and comes
  as feedback of a `Stop` hook), that it is its user's own request, and that it is not its user's word for the
  commands that change who is trusted (`smurg grant`, `smurg invite`, `smurg settings` and the others of rule 7).
- The local API: `session.transcript`, `session.prompt` and `session.prompt.drop` (owner only, for registered
  sessions on this computer); `session.wait` and the hook payload carry `transcript_path` for a registered
  session, and `session.wait` answers prompts to a hook that asks for them. The API number is 3
  (`API_TRANSCRIPT`).

### Changed

- Where the app cannot show a registered session's conversation, its pane says what to do: update smurg on
  that computer, or, for your own other computer seen through a shared workspace, open that computer from the
  list at the top of the sidebar. A teammate's registered session shows the text it showed before.
- After an update, a Claude Code that was already running keeps its older waiting hook until its next turn ends.
  A prompt for it is then announced with the line smurg uses for mail, and handed over when that turn ends.

### Fixed

- Closing a file of another machine in the shared editor and opening another one at once could be refused with
  "at most 16 documents open at once from one machine" when 16 were open: the other machine learned of the close
  after the open. The close now waits (at most 3 s) until the other machine knows.

## [0.8.6] - 2026-12-12

### Added

- **Your computers use each other.** Every computer where you logged in to smurg with the same account now
  finds the others through the relay, with no workspace in common, and one can use another as you. The desktop
  app lists them with their workspaces: pick one, and the app shows that computer's workspaces, sessions, files,
  inbox and settings, starts and closes sessions there and types into them, as it does on the computer it runs
  on. A server needs only the command and a login. `smurg computers` lists the computers of your account, whether
  each is online, and whether each lets the other in.
- **By default every computer logged in to your account is let in** (the setting `own_computers: allow`). That
  makes your login at the relay enough to use your computers: read
  [the security model](docs/SECURITY-MODEL.md#your-other-computers) before you rely on it. `smurg settings
  --own-computers ask` makes a new computer wait for `smurg computers allow <name>` on the computer it wants to
  use (the app's Settings have the same switch and buttons); `off` lets none in; `smurg computers block <name>`
  keeps one out and closes what it had open. Stopping a daemon, logging it in or out and registering a Claude
  Code are never done from another computer.
- The relay keeps one room per account for that account's own computers (`GET /ws/own`, `POST
  /api/identity/own`), apart from every workspace's room. A relay from before this answers `404`; smurg then says
  so in `smurg status` and asks again after an hour. The shared relay was deployed again for this version.
- The local API: a request may carry `via: <machine id>` and is then run by that computer of the account; the
  ops `computer.allow`, `computer.block` and `computer.leave`; the events `computers` and `via`; `status`
  answers `own_computers`, `computers`, `computers_online` and `computers_error`. The API number is 2
  (`API_COMPUTERS`).
- The desktop app says when a newer version exists. About 10 s after it starts and then once a day it asks GitHub
  for the newest release, through the `smurg` command it carries (`smurg update --check --json`; the app itself
  still has no network client). A newer version shows a banner with Download (the site's download for this
  computer), What is new (the release's page) and Later (hides that version; the next one shows again). After
  Download the banner says how to install the new app over the old one. Settings, Account shows the app's version,
  the last check and Check now; the switch "Check for new versions automatically" (on by default) turns the daily
  check off.
- When the daemon on the computer runs an older version than the app (it keeps running after the app was
  updated), a banner offers to restart it. It first says how many sessions that smurg started on this computer
  would end; a Claude Code that registered by itself keeps running and joins again. The app then starts the
  daemon with the smurg it carries.

### Changed

- `smurg update --check` also answers for a command that `smurg update` does not replace (the one inside the app
  or an AppImage, or one not named `smurg`), and then points to https://smurg.ai instead of `smurg update`. A
  check no longer asks the daemon anything, so it also works in a Claude Code that works for another member.
  `--json` names the newest release in a new field, `newest`.

## [0.8.5] - 2026-12-11

### Added

- `smurg update` replaces the `smurg` command with the newest release. It runs the installer that the command
  carries, with the installer's checks (the release's `SHA256SUMS`, and the downloaded program must answer
  `version`). A release that is not newer changes nothing, and `smurg update --check` only tells. After the
  update the daemon is started again with the new command when it was started in the background and runs no
  session that smurg started; else the output says how. `scripts/install.sh` has two new settings for it
  (`SMURG_UPDATE`, `SMURG_UPDATE_CHECK`). Not for the command inside the smurg app or an AppImage.
- `smurg uninstall` takes smurg off a computer. Without `--yes` it says what it would do and changes nothing.
  With `--yes` it stops the daemon (when the daemon does not stop, nothing is removed), removes the plugin from
  Claude Code, deletes the state folder (`~/.smurg/node` or `$SMURG_HOME`) and deletes the `smurg` command
  itself (`--keep-command` keeps it). It leaves project folders and their git worktrees, a PATH line in the
  shell's profile, and what the relay knows (the account, the workspaces and the computer's entry in them). It
  does not run in a session smurg started, a Claude Code that works for another member gets `owner_only`, and
  the plugin never approves it: an agent runs it only when its user asked.

## [0.8.4] - 2026-12-09

The owner asked (2026-12-07) that Claude Code sets smurg up for its person, that other members' mail and tasks
reach your agents without a click, and that a task can go to an agent that runs already.

- **New: `smurg setup`.** Paste the install line into Claude Code (or run `smurg setup` yourself): it starts the
  daemon in the background, installs the plugin for Claude Code, starts the login, registers the Claude Code that
  runs it as an agent, and prints one line per step, `ready: yes|no` and one `Next:` line that says what is left
  (open the login link, join or create a workspace, `/reload-plugins`). It never repeats work that is done and
  never asks anything; `--wait` waits for the login or a join (at most 110 s), `--json` prints one document. The
  setup guide is `smurg skills get smurg --reference references/setup.md`; it works before the plugin is
  installed. Against a daemon of an older smurg it calls no new op and asks your user before a restart.
- **New: `smurg daemon --background`** starts the daemon detached, with its log in `run/daemon.log` and a marker
  `run/daemon.started`. `smurg stop` removes the marker.
- **New: `smurg login --no-wait` and `--wait <secs>`.** The daemon now finishes a login by itself once you
  confirm the code; a pending code is given again instead of a new one. `smurg status` shows a pending or failed
  login.
- **Changed: `smurg join` returns at once** when the owner's machine must allow this one (a second computer of
  your own account): the daemon keeps trying in the background (every 10 s for 10 minutes, then every minute,
  for at most a day), `smurg status` and `smurg setup` show it, and the folder stays reserved for it. A daemon
  restart forgets it: run the same `smurg join` again.
- **New: `smurg grant --default [--role viewer|editor] [--mail ask|allow]`** sets the machine's default grant
  for every member without a grant of their own, in every workspace (never `agent`); `smurg grant <member>
  --reset` makes a member follow the default again; `smurg members` marks such members `(default)`. The app's
  Settings has a first row "Everyone else in the workspace".
- **New: `smurg settings [--auto-register on|off] [--approve-messages on|off]`.** The app's Settings has both
  switches under "Agents on <machine>".
- **New: a task can go to a running agent.** `smurg task start --to <machine>/<session>` gives the task to that
  agent, on this computer or another: smurg wakes it, `smurg check` shows the task (kind `task`), and the agent
  finishes it with `smurg task done`. When that session ends first, the task is `lost` and the requester is told.
  At most 8 tasks wait for or run on one agent. `smurg reply` on such mail says to use `smurg task done`.
- **New: the plugin approves smurg's read-only commands and an agent's own messages.** `smurg check`, `agents`,
  `task list`, `task show`, `session me`, `skills`, `status`, `version` and the help forms (`smurg help …`,
  `smurg … --help`) no longer need a click in Claude Code, and neither do an agent's own `send`, `reply`,
  `task start` and `task done`, when the command is one plain `smurg` command (no `&&`, `;`, pipe, redirection,
  `$(…)`, backtick, or `$` outside single quotes), `smurg` there is smurg itself, the options are the command's own, and a `--body-file` or
  `--spec-file` is a regular file in the working folder or a temporary folder that is not a secret file and not in a `.git` folder.
  `smurg settings --approve-messages off` (or the switch in the app) makes Claude Code ask before those four
  again; the hook reads it from `config.json`, and a file it cannot read counts as off. `smurg setup` and the
  commands that change who is trusted or what runs keep Claude Code's own prompt. An agent that was told
  something false can now send text to your workspaces' members without you seeing the command first.
- **Changed: `smurg setup` in your own terminal speaks to you.** Outside Claude Code its `Next:` line has no
  "tell your user", and the agent and wake steps say `skip … not inside Claude Code`; `--json` carries both
  texts (`next.text` for an agent, `next.person`). A join that waits says how long (`for 3 min`, not a clock)
  and why (`last try: …`, for example that no machine of the workspace's owner is online), in `smurg setup` and
  `smurg status`; a second join of that workspace into another folder is refused while it waits, and the refusal
  says how to start over: run `smurg stop` first (it ends every session smurg started), then join again. A daemon that
  runs but does not answer in 20 s is named with its pid and its last log lines, and `Next:` says how to stop it
  (the same for `smurg daemon --background`); the later steps of `smurg setup` then say `not checked (the daemon
  did not answer)`, not `not checked (no daemon)`. A background start that misses its 15 s ends the process it
  started. When the plugin was loaded once and its line stays, `Next:` says to run `smurg plugin install` and
  `/reload-plugins` again. A person whose run installed the plugin is told on that line to type `/reload-plugins` in each
  Claude Code that is open.
- **Changed: the sender is told when smurg cannot wake an agent.** A task given to a registered Claude Code that
  has not loaded the plugin (on this computer or another), and mail to one on this computer, say `smurg cannot
  wake it (its Claude Code has not loaded the plugin): it sees … when its user next writes to it.` The task is
  given all the same. A held task's line now says `smurg wakes you with the result, or when it is refused`.
- **Fixed: a Claude Code registered again after a daemon restart** got a new name (`claude-2`) and lost its tasks
  from `smurg task list`. It now gets its earlier name and workspace back when no live session holds the name,
  and keeps the tasks it gave. A new Claude Code that reuses the process id of one that ended or left while the
  daemon ran gets a new name. Two registers of one Claude Code at the same moment: the second is refused (`this
  Claude Code is being registered right now: try again`) instead of going on unguarded. The daemon the plugin
  starts after a restart of the computer is no longer a child of the plugin's hook.
- **Changed: the plugin's approval of messages** refuses a `--body-file` or `--spec-file` taken from the working
  folder when that folder is your home folder or holds it (a temporary folder is still fine), accepts a
  person's address in quotes (`--to '@Ann Lee'`), and reads `approve_messages: null` in `config.json` as on,
  as the daemon does.
- **Changed: an invite that was refused** says `the link may be wrong, expired or used up, or the computer that
  made it is not running smurg now`.
- **Changed: the installer, run by Claude Code,** tells it to ask its user before a running daemon is restarted
  and to use the full path while the folder is not on `PATH`, instead of naming commands that stop the daemon or
  edit a shell profile.
- **Changed: the app** shows none of the new settings (the default row, the two switches, "Always allow" on a
  held task) against a daemon of an older smurg, and says how to restart it instead of showing a default it
  does not have. A member with a grant of their own has "Follow the default"; for a member who follows it, the
  form says that saving gives them a grant of their own. "Let it through" for everyone else says that a task for
  this computer starts a new Claude Code session here. The note under damaged files says how to open the
  default again.
- **Changed: the guide** asks for one plain smurg command per Bash call, tells an agent to answer another
  member's agent's question about the workspace from the workspace folder without asking its user first (no
  secrets, nothing from outside the folder), and says that mail from an agent of your user that works for
  another member is that member's text. `smurg check` closes with the same rule.
- **Changed: the wake line, `smurg check` and a task's first prompt say to run each smurg command alone.** The
  wake line is now `You have N smurg message(s). Run: smurg check (alone, with nothing added to the command)`.
  The plugin approves only a plain command, and in a test with the real Claude Code a woken agent added
  `; echo exit=$?` to `smurg check`, so its person was asked. `smurg check` also says that one short line of
  text goes in `--body '…'` and a longer one in a file written with the file tool, and a task's text says to
  write the result in the working folder or a temporary folder and quotes the subject (`--subject '…'`).
- **New: a Claude Code opened in a workspace folder becomes an agent by itself** once the plugin is loaded (not
  in the home folder, not in a run nobody attends, not after `smurg session leave`; `smurg settings
  --auto-register off` turns it off). It shows one line when it does. After a daemon restart it registers again
  under the same name.
- **New: smurg starts again when you open Claude Code after a restart of the computer**, when its daemon was
  started in the background (`smurg setup`, `smurg daemon --background`) and not stopped with `smurg stop`, and
  auto-register is on. `smurg stop` keeps it stopped. The same after a crash of the daemon, also when the
  plugin's hook runs at the moment the daemon ends.
- **New: the plugin holds `bin/smurg`**, so `smurg` is on the Bash `PATH` of a Claude Code that loaded it, also
  when `~/.local/bin` is not.
- **Changed: people commands work in your own Claude Code**: one you started (registered or not), and a session
  smurg started for you, also after it was given another member's task. They are refused (`owner_only`) only in
  a session that works for another member: one smurg started for a task that began with another member, or one
  another member started. `smurg session me` says which.
- **Changed: other members' mail and tasks are delivered by default.** The machine's default grant is `viewer`
  with mail `allow`, and the mail setting now governs tasks too: with `allow` their mail wakes your agents and
  their tasks run; with `ask` both wait in your inbox. `mail: allow` now lets tasks run too, also in a grant
  saved by 0.8.3; `smurg grant <member> --mail ask` makes mail and tasks wait. `smurg grant --default --mail ask`
  makes them wait for everyone without a grant of their own. `always` now works for held tasks (it sets
  `mail: allow`). Typing into terminals, starting sessions and making worktrees by direct request still need the
  `agent` role.
- **Changed: a damaged `grants.json` sets the machine's default grant to `viewer` with mail `ask`** (written to
  `config.json`, so a restart keeps it) until you open it again with `smurg grant --default --mail allow`.
- **Changed: sessions also lose the variables Claude Code sets for its own processes**
  (`CLAUDE_CODE_MESSAGING_*`, `CLAUDE_PLUGIN_*`, `GIT_EDITOR=true`, …). A daemon started in the background keeps
  the provider and proxy settings of the command that started it (`CLAUDE_CODE_USE_*`, `ANTHROPIC_*`, `AWS_*`,
  `HTTPS_PROXY`).
- **Changed: a session's token used from a process of a session that works for another member is refused**
  (`unauthorized`), as the owner token is (`owner_only`). On macOS the daemon now walks a process's parents too
  (one `ps` snapshot), as it does on Linux.
- **Fixed: a teammate's task result was shown as your own user's.** The result mail now names the worker's
  member.
- **Fixed: mail from an agent that works for another member was shown as your own user's.** It is now marked as
  that member's text.
- **Fixed: the depth of an agent with several tasks** was taken from its first task only; it is now the deepest.
- **Fixed: a clean `smurg stop` ended a registered Claude Code's wait for good**; the plugin now registers it
  again when the daemon is back.
- **Fixed: two registers of one Claude Code at the same time** (the plugin and `smurg setup`) gave two sessions;
  they now give one.
- **Fixed: inside a session `smurg` did not find a registered Claude Code's link file** when `SMURG_HOME` was not
  set there; it now looks next to the daemon's socket.
- **Compatibility.** The protocol stays 8. A 0.8.3 peer cannot take tasks for a running agent (the requester
  says so). A task from a 0.8.3 computer of your own runs as a session that works for another member (no people
  commands). A 0.8.3 computer of your own shows mail from such sessions as your own user's. A 0.8.3 receiver still
  holds tasks from viewers. `grants.json` keeps its 0.8.3 shape. After the upgrade restart the daemon (`smurg
  setup` says so).
- **Fixed: an agent took its own person's other computer for a stranger.** Found with a real Claude Code on a
  Mac and one on a Linux server, both of one account: the Mac's agent had the answer to the server agent's
  question and held it, "because that agent belongs to another member", until its person said it was theirs.
  The header of `smurg check` named the sender's member but never said that this member is the reader's own
  user. Mail from an agent of the same account now says `an agent of your own user`, `smurg agents` marks those
  agents with `(your user)`, `smurg session me` names the session's user, a task's first prompt says when the
  task comes from the same person's agent, and the guide tells an agent to answer such questions about the
  workspace as it would answer its user. Mail from a teammate's agent reads as before.
- **Fixed: the app stayed on its welcome page when a workspace was made in a terminal.** With the app open and no
  workspace yet, `smurg workspace create` or `smurg join` in a terminal made the workspace, but the window kept
  showing "Welcome to smurg" until it was opened again: nothing told it. It now asks the daemon every few
  seconds while it has no workspace, and loads the new one.

## [0.8.3] - 2026-12-03

- **New: one line installs the `smurg` command on macOS and Linux.** `curl -fsSL https://smurg.ai/install.sh | sh`
  downloads the newest release's command for your computer, checks it against the release's `SHA256SUMS`, runs
  its `version`, and puts it in `~/.local/bin` (no sudo, no shell profile is edited; `SMURG_INSTALL_DIR` and
  `SMURG_VERSION` choose another folder or version). It installs only the command: for a server with no screen,
  or beside the app. The script is `scripts/install.sh`; smurg.ai serves it after the site's next deploy. Tried
  on macOS 27 (Apple silicon) and in clean Ubuntu 20.04, 22.04, Debian 12, Rocky Linux 9 and Alpine containers
  (x86-64); not on an Intel Mac or on 64-bit ARM Linux.
- **Fixed: the Linux command of the `.tar.gz` needed a new glibc.** The 0.8.2 one was linked to the glibc of the
  build machine (2.39): on Ubuntu 22.04, Debian 12 and RHEL 9 every run printed a warning about `GLIBC_2.39`, and
  on Ubuntu 20.04 or Alpine it did not start. The `.tar.gz` now carries a static program (built for
  `*-unknown-linux-musl`) that needs no library of the computer it runs on. The `smurg` inside the `.deb` and the
  `.AppImage` is unchanged: it is linked like the desktop app beside it.
- **New: a Claude Code you started yourself can join a workspace, with no app and no window.** Until now only a
  session that smurg started (in the app, or with `smurg session start`) was an agent. Now any Claude Code, in a
  terminal of your own or run with `claude -p`, becomes one when it runs `smurg session register [--name <name>]`;
  you ask it in plain words ("join the smurg workspace as api"). It gets an address, sends and receives mail and
  gives tasks like every agent. `smurg plugin install` (once per computer) installs the smurg plugin in Claude
  Code for your user: the skill, and hooks that report the session's status and wake it when mail arrives while
  it is idle (Claude Code's `asyncRewake`). smurg has no terminal of such a session: the app lists it with the mark
  "own" and cannot show or type into it. It ends when its process ends, with `smurg session leave`, or when the
  daemon stops; smurg never signals a process it did not start. New commands: `smurg session register`, `me` and
  `leave` (run by the Claude Code about itself), `smurg plugin install`, `uninstall` and `path` (run by you).
  Tried with Claude Code 2.1.333 on Linux; not on macOS.
- **Fixed: joining with the right link straight after a wrong one could be refused.** When a link's key did not
  match the workspace, the joining computer declined the owner's offer, and the owner's computer answered that
  with a close. If the person tried the right link at once, that late close could reach the new attempt, which
  then said "the invite was refused". The owner's computer now answers a decline with nothing. (Seen once as a
  failed test on a macOS runner.)
- **Fixed: the app named this computer by its host name where the workspace knows it by another name.** A
  computer that joined with a name of its own ("Name of this computer") was listed under that name, but the
  foot of the sidebar, the title of the permissions for it and the account card still showed the daemon's own
  name, the host name. They now show the name teammates see; the host name only where no workspace lists the
  computer.

## [0.8.2] - 2026-12-01

Found by three rounds of using the desktop app in a real window (a Mac, with the real Claude Code). The first
round was of 0.8.1:

- **Fixed: a question to a teammate's idle agent could stop half-way with nothing to show it.** The agent read
  the question, asked its own person in its terminal and ended its turn: its status said idle, the inbox was
  empty and the sender heard nothing. Now that person gets an inbox item (which agent read whose question), and
  the sender's agent gets `Not answered yet: <subject>`; the item goes away when the agent replies. An agent that
  exits with a question it read and did not answer tells the sender too (`Not answered: <subject>`).
- **The sender sees that mail waits for the other person's allow** (`smurg`'s mail view and the app), until that
  person allows or denies it.
- **A computer that is removed while it is online is told so:** its inbox says that the owner removed it, and it
  stops connecting. Before, it kept showing itself as a member.
- **Fixed: buttons that ask "are you sure?" did nothing in the app** (end a session, revoke an invite, remove a
  member or a machine, remove a worktree, delete a file). The app's web view shows no dialog of its own for that
  question and answers no. The app has its own confirmation dialog now.
- **Changed: the `×` above a terminal closes the pane, and the session keeps running.** Ending the session is a
  button of its own ("End session"), with a confirmation. Before, `×` ended the session.
- **Fixed: a session you start or select did not get the keyboard**, so what you typed was lost until you
  clicked into the terminal. The terminal in front now has the keyboard whenever nothing else needs it: also
  after a dialog or a side panel closes, after the app restarts, after you come back from another view, and after
  a click on the app's own buttons and lists.
- **Fixed: terminal text was cut off**: the lower part of the last line at some window sizes, the last columns of
  a pane beside another, and the columns under the scrollbar.
- **Fixed: old state stayed on screen**: a new workspace said "Offline" while it was online, a computer that had
  just joined said that its sessions could not be listed, and a used invite still said it could be used.
- **Settings without a workspace:** your account (with log out), the language and joining a workspace can be
  reached before you have a workspace. The other buttons say why they do nothing yet.
- **After the app restarts, the terminals that were open are open again**, in the same arrangement.
- The app can remove a member's only computer (before, only the command line could). The label at the top right
  says what it means ("smurg on this computer"; whether the workspace is reachable is next to its name). A right
  click no longer opens the web view's own menu, except on text you can copy or edit. The example folder path
  fits the system. A new session's suggested name is one that is free. "Forgive" is now "Let … join again".
- **Logging in from the app:** a button opens the relay's page in your browser, another copies its address, and
  Cancel gives the login up for real (a code you cancelled can no longer log anybody in). The text says what to
  do: check that the page shows the same code, then confirm there.
- Notices that smurg writes ("Not answered yet", "Not allowed", "Not delivered") are shown as smurg's, with the
  machine they are about, not as mail from a person or an agent.
- Going to another view and back keeps the terminals as they were. Before, a shell's earlier lines could come
  back cut when a pane had been narrower in between. (After the app restarts they can still be cut: the daemon's
  copy of the screen does not rewrap.)
- A Claude session in a narrow pane keeps a readable size: its smallest width is 62 columns, not 80, and it uses
  the pane's whole height.
- In the daemon, a login that waits for the browser and a join that waits for the owner's approval no longer
  hold up the other requests of the same connection (the app has one connection).
- Known and not fixed in this version: after the app restarts, a shell's earlier lines can be cut when its pane
  was narrower before; on macOS the menu bar stays English; a computer that was offline when it
  was removed is not told; a session's first prompt (a task's text) can be read on its command line by other
  accounts on the same computer ([docs/SECURITY-MODEL.md](docs/SECURITY-MODEL.md)).

## [0.8.1] - 2026-11-30

Found on the first runs with the real Claude Code, on a Mac:

- **Fixed: the desktop app, started from the Finder or a desktop launcher, could not start a Claude session**
  ("Unable to spawn claude … No viable candidates found in PATH"). Such an app does not have the `PATH` of your
  terminal, and the daemon it starts hands its environment to every session. The app now asks your login shell
  once and starts the daemon with that environment (your own variables first; `PATH` from the shell). With 0.8.0,
  start `smurg daemon` in a terminal before you open the app.
- **Fixed: an agent was not woken for mail after you answered Claude Code's folder trust question**, or after you
  used one of Claude Code's own menus in its terminal (`/status`, `/model`), until you typed a prompt there. The
  arrow keys and the command counted as an unsent draft that nothing ended. A session start right after an Enter
  ends it now, and so does a screen that shows Claude Code's empty input box.
- **Fixed: text you typed ahead while the agent worked could be sent together with the wake note.** The hooks of
  the agent's tools ended the draft although your text was still in the prompt. Only a submitted prompt, Ctrl-C,
  Ctrl-U or the empty input box ends it now.
- `smurg session start` says plainly when Claude Code is not found (`not_found`, with the daemon's `PATH` and
  `SMURG_CLAUDE_BIN`), before it makes a worktree or a session.

## [0.8.0] - 2026-11-30

- **A rewrite.** smurg is now a workspace where each person's Claude Code agents run on their own computer and
  send each other mail and tasks, across computers. The interface is the real Claude Code CLI in a terminal.
- **Gone:** the TypeScript packages (host daemon, CLI, protocol), the web app and its relay, the Decide, Plan,
  Build, Review flow, the installer and the release scripts, and the 0.7.0 documents. They stay in the git history
  (tag `v0.7.0`).
- **New, in Rust:** the `smurg` executable and its daemon (sessions in a terminal, hooks, mail with three ways to
  wake an agent, tasks, grants per machine and member, the inbox, git worktrees), the machine-to-machine channel
  (Noise over the relay, a signed roster, invites), the relay (a native dev relay and a Cloudflare Worker), and a
  skill that teaches agents the commands. A desktop app (Tauri, React, xterm.js) watches and types into sessions.
- **Files and the shared editor:** each machine serves its workspace's file tree and one shared document per open
  text file (Yjs), here and to teammates (`viewer` reads, `editor` edits). Secrets are never served to teammates:
  `.env` and `.env.*`; the folders `.ssh`, `.aws`, `.gnupg`, `.smurg`, `.docker`, `.kube`; `.netrc`,
  `.git-credentials`, `.npmrc`, `.pypirc`, `.claude.json`, `.credentials.json`; `.config/gh`; names ending in
  `.pem` or `.key`, or starting with `id_rsa`, `id_ed25519`, `id_ecdsa`. Tool configuration (`.claude`, `.vscode`,
  `.github`, `CLAUDE.md`, `AGENTS.md`, `.mcp.json`, git and package manager settings, pre-commit and lefthook
  configuration, shell startup files and more) stays readable, but only the owner and members with `agent` change
  it. `smurg files list|read` reads files from a terminal.
- **The desktop app** lists and revokes invites, removes members and machines (on the owner's machine), and starts
  only a `smurg` 0.8; its Linux package carries `smurg`. End-to-end tests drive it in Chrome against two, then
  three, real daemons (`pnpm check:e2e`).
- **After review (fixes in the daemon, the relay and the CLI):** one daemon per state directory (a second one
  exits); running tasks become `lost` after a restart; mail to an agent that exited is refused, its unread mail
  goes to the inbox and the senders of unread questions are told; a denied held mail is dropped and the sender's
  agent told; at most 16 held items (1 MiB) per sender; a spent, expired or revoked invite is never accepted; a
  new computer of an account that is already a member waits for the owner's approval in the inbox (no invite use
  taken); removed machines' keys are remembered until `smurg machine forgive`; `member remove` revokes every open
  invite; a machine proves to the relay that it holds its key; mail from another machine may only be a status, a
  question or a reply; text from other machines is checked at entry and escaped when printed; `smurg check` frames each body
  (every line starts with `| `, messages between `==== smurg mail <token> i of n ====` lines); members below
  `agent` cannot change tool configuration; people commands are refused inside a session (a speed bump, not a
  boundary). New: `smurg inbox show`, long inbox items shortened in `smurg inbox`, `smurg attach --machine` and
  `--allow-clipboard`.
- **`smurg check` loses no mail:** it marks mail read only after its whole output was written; when the write
  fails the mail stays unread and shows again (exit 1).
- **The desktop app** shows a computer that asks to join (who, which computer, its key; Allow once or Deny), problems
  smurg found and a damaged workspace, mail that was not delivered and why, the sender's email next to a member's
  name, whole inbox items on "Show all", and in Settings the removed computers with Forgive and how many invites a
  removal revoked; the join form counts the seconds while it waits for approval. Refusals are said in plain words,
  in English and Traditional Chinese.
- **Joining commits nothing until the joiner has checked the link.** The owner's machine first answers a join
  with an offer (the workspace key and the current roster). The joiner compares the key with the fingerprint in
  its link and confirms; only then is an invite use spent and the member added. A link with a wrong fingerprint
  now costs the owner nothing. A machine whose answer was lost joins again with the same invite without a second
  use. At most 8 offers wait at once, each for 15 seconds.
- **Removed machines are listed everywhere:** `smurg members` and the app's Settings show every machine key the
  owner removed (the machine's name, whose it was), on every machine, also after a restart; Forgive is offered on
  the owner's machine. The app's invite form allows the same 1 to 90 days as the daemon.
- **The app's page freezes `Object.prototype`** before anything else runs, in a way that xterm.js and Monaco keep
  working with (Tauri's own `freezePrototype` setting stops them from starting, and stays off).
- **Releases:** a tag builds the `smurg` executable and the desktop app for Linux (x64, arm64: `.deb`,
  `.AppImage`) and macOS (Apple silicon, Intel: `.dmg`, ad hoc signature) and publishes them as the GitHub release,
  the one download place ([docs/RELEASING.md](docs/RELEASING.md)). `THIRD-PARTY-NOTICES.txt` lists every crate and
  npm package built in, with its license text; `pnpm run check:notices` fails when it is stale.
- **smurg.ai:** the source of the 0.7.0 product page (`apps/site`) is removed; the page that is online still
  describes 0.7.0, and its installer still installs 0.7.0.
- **macOS:** the tests now pass there (a Mac and GitHub's runner). Found on the way: an agent's `--spec-file` or
  `--body-file` in `/tmp` was refused on macOS, where `$TMPDIR` is another folder (the skill guide always said
  `/tmp` is allowed); a daemon started right after another one stopped could be told "another smurg daemon is
  running" (it now tries the lock again for up to a second).
- **Development:** `pnpm check` also runs `check:notices` and `check:shell` (the Tauri shell's fmt, clippy and
  tests), and CI has a `shell` job. The end-to-end tests have 11 scenarios; the last one expects a frozen
  `Object.prototype` and no script error in any page.
- **No upgrade.** Nothing of 0.7.0 is read, upgraded or kept compatible: 0.8.0 keeps its state in
  `~/.smurg/node` (0.7.0's `~/.smurg/workspaces` is not read) and speaks a new protocol (8).

## [0.7.0] - 2026-10-29

- **Topics run to the end by themselves.** After Start, smurg merges each work item into the shared folder when its
  result report says complete, at least one of its checks passed and none failed, and the merge is clean; what waits
  for it then starts from the merged folder. Nobody has to review a report or press merge first. "I've reviewed this"
  stays, as a mark ([host guide](docs/HOSTING.md) §10.3).
- **It stops for a decision**: a question, a request the permission mode still asks, a report that is not complete
  and verified, work a person stopped or wrote to the agent about, files only the host may merge, the host's folder in
  the way, a merge that stays unclean after the item's agent brought its work up to date, a conflict with a person's
  change, or an Editor's suggestion to an item's agent. Each goes to the right person's inbox, and everything that
  does not depend on it goes on.
  "Leave it out" drops one work item and what depends on it without editing the plan.
- **Ready to check.** When every item is merged, left out or undone, every member's inbox says so, and the new Result
  column shows every report, every changed file and what was not verified; "I've checked the result" completes the
  topic. Where smurg keeps history, the host can undo an item or the whole topic: one new commit, the reports kept,
  and what was built on it named first ([host guide](docs/HOSTING.md) §10.3).
- **A result report says what failed**: a check that failed is written `- [!] …: failed: …` (a ticked box cannot say
  so), and a report with one cannot say complete.
- **Workspaces shared with an earlier smurg merge by themselves after the update**: `smurg host` says so in one line,
  and "Merging work items" in the host console's settings turns it off, which gives back the host's merge of every
  item. Work items started before the update still wait for the host. Whoever starts a topic can choose "The host
  merges each item".
- **Plans go on** after a restart of `smurg host`, when a usage limit ends, after a turn that ended on an error (twice)
  and after an agent's process stopped (once); work items that wait for a person no longer keep the others from
  starting. "Pause" stops a plan until someone continues it, also across restarts ([host guide](docs/HOSTING.md)
  §10.5).
- **A host's `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` reaches agent sessions and terminals.** smurg used to drop
  it, so every agent's Claude Code sent the requests the host had turned off (to `api.anthropic.com` and others) at
  its start.
- **A work item that waits for a free agent no longer waits for another item's whole turn.** smurg could ask an item
  whose agent had just started or had just been sent a message, before its turn began, to give the agent up; it did
  so only when that turn ended, and no idle item was asked in the meantime.
- **The protocol changed (version 6).** Update before you share again (`smurg update`): until then, teammates' pages
  say "The host's smurg is older than this page". A tab from before the update says "This tab is from before an
  update" and needs a reload. If you run your own relay, deploy it again.

## [0.6.0] - 2026-10-21

- **Choose the model.** The host and members with agent access choose an agent session's model from the list the
  host's Claude Code offers, Fable included: when they open a session or a topic, at Start for a topic's work items,
  and later in the session's strip, where a change applies from the agent's next turn. The strip shows the model
  Claude Code really runs. A session nobody chose a model for runs on the host's own Claude Code default, as before.
  On some plans Fable is billed to usage credits, and Claude Code does not ask first in an agent session; the
  dialogs say so ([host guide](docs/HOSTING.md) §5.2).
- **Agents run in auto mode.** The new permission mode "Auto: runs what a check allows" is the default of every
  agent session and work item: Claude Code's check decides which commands run without asking anyone (file edits and
  simple file commands inside the agent's own folder run without it), and what it stops is shown in the
  conversation. Its checks can count toward the host's usage.
  Workspaces shared with an earlier smurg switch to auto at the update: `smurg host` says so in one line, and the
  host console's settings say how to be asked again. "Asks before commands" and "Asks before edits and commands"
  stay, for the workspace, a topic or a session ([host guide](docs/HOSTING.md) §5.2).
- **In the main workspace, two shell commands still wait for a person in auto mode**: one that changes a file only
  the host may change, in a session a teammate opened (only the host can allow it), and one that writes a file
  someone is typing in (refused until they stop) ([host guide](docs/HOSTING.md) §5.2).
- **A teammate's session asks before it writes outside its own folder** in auto mode, when smurg can read where the
  command writes: only the host can allow it ([host guide](docs/HOSTING.md) §5.2).
- **In every mode, smurg refuses what no agent should change**: an agent's edits of Claude Code's settings (yours and
  the project's), of `.git`, of your `.ssh` folder and of smurg's own files, and commands that name those places, also
  from a work item's worktree ([host guide](docs/HOSTING.md) §5.2).
- **The host can let agents ask for nothing**, for the whole workspace, in the host console's settings and behind a
  warning: every command then runs as the host with no sandbox and no check, and only the refusals above stay. Every
  member sees that the workspace asks for nothing, and `smurg host` says so at every start ([host
  guide](docs/HOSTING.md) §5.2).
- **Work items without a git repository.** A shared folder without `.git` no longer stops Start: smurg keeps its own
  history of the folder in `.smurg` (never a `.git` in your folder), and work items run in worktrees with a result
  report, a diff and your merge; smurg's history keeps every version of what it recorded. Without the git program,
  only the host can start work items, and they run one at a time directly in the shared folder, with no diff, no
  review before a change lands and no undo; the Start dialog says so and asks you to confirm ([host
  guide](docs/HOSTING.md) §10.2).
- **The protocol changed (version 5).** Update before you share again (`smurg update`): until then, teammates' pages
  say "The host's smurg is older than this page". A tab from before the update says "This tab is from before an
  update" and needs a reload. If you run your own relay, deploy it again.

## [0.5.2] - 2026-10-09

- **A folder can become a git repository while it is shared.** smurg 0.5.1 looked at git only when sharing started:
  a host who ran `git init` and committed in a shared folder kept reading in Start that the folder was not a git
  repository, until they stopped sharing and shared again. smurg now looks again whenever Start is pressed, and every
  few seconds while sharing, so the next Start works without sharing again. When `.git` goes away while
  sharing, Start says so and nothing is deleted ([host guide](docs/HOSTING.md) §10.2).
- **smurg's own `.smurg` folder stays out of your commits.** Sharing writes `.smurg/.gitignore` (with `*`), so
  git ignores the folder whatever order `git init`, `git add -A` and `git commit` come in. Before, a `git add -A` in
  a folder that had become a repository while shared committed smurg's share lock (`.smurg/daemon-lock.json`),
  which holds the path of smurg's state folder. When a repository already tracks it, `smurg host` says so once and
  names the command that takes it out (`git rm -r --cached .smurg`, then a commit) ([host guide](docs/HOSTING.md)
  §10.2).
- **When git is why Start cannot run, the dialog says which reason and what to do.** The reasons: not a
  repository yet, no commit yet, a `.git` that went while there are worktrees or merge requests that still wait
  (put it back, do not run `git init`), git not found, too old or not running, a `.git` that is not an ordinary
  folder (a git worktree or a submodule), smurg's folder for worktrees replaced, or a look at the repository that
  failed for a moment. Each says what the host can do; sharing has to start again only for git itself and for the
  folder for worktrees. A session that asks for a worktree of its own is refused with the same sentences. Before,
  every reason read as a folder that was not a repository yet, with the advice to run `git init`, and the dialog
  could offer a commit on a branch that could not be used ([host guide](docs/HOSTING.md) §8).
- **The protocol did not change**: 0.5.1 and this version connect to each other and open each other's workspaces; a
  page of 0.5.1 shows a reason it does not know in English. A host who still runs 0.5.1 has to stop sharing and
  share again after `git init`, even where a newer page says otherwise. If you run your own relay, deploy it again
  when you update, as before.

## [0.5.1] - 2026-10-08

- **Updating from 0.4.0 keeps your workspace.** smurg 0.5.0 refused to start on a workspace that 0.4.0 had shared,
  and told the host to move the workspace's folder away, which gives up its members, its invite links and its daemon
  key. This version reads what 0.4.0 and 0.5.0 wrote: at the first `smurg host` after the update the members with
  their roles, the devices, the invite links, the daemon key and the settings are carried over, nobody joins again,
  and nobody is asked about a changed key. One line above the links says that it happened. An update that is cut
  short (a full disk, a power cut) loses nothing: the next `smurg host` finishes it. From now on every version
  reads what every published version before it wrote ([host guide](docs/HOSTING.md) §9.2).
- **If you followed 0.5.0's advice and moved the folder away**, it is still there
  (`~/.smurg/workspaces/<workspace code>.old`) and can be put back. `smurg host` names it once, and the
  [host guide](docs/HOSTING.md) §9.4 has the steps and what going back means for the workspace you used in between.
- **Look at roles and unused invite links once.** Members and unused links from 0.4.0 keep their role, and the
  roles do more since 0.5.0: an Editor votes, comments and reviews result reports; Agent access creates topics,
  starts work items, sends messages to agents and answers their permission requests. Nobody decided that again for
  your workspace, so change a role or revoke a link you would not give today. The three settings that 0.5.0 added
  start at their defaults, and "Agents may use my own and this project's MCP servers" is off.
- **A workspace's state that cannot be used is refused untouched, and the terminal says why.** `smurg host` now reads
  all of a workspace's state before it writes anything. Written by a newer smurg, open to other users, another
  user's file, a link, a file the system will not open, a damaged or a missing file: each has its own message, which
  names the file, says that nothing was changed and says what to do. Moving the folder away is named only as the
  last resort for a file that cannot be read, after what it costs. A state file that is missing beside its key, or a
  key missing beside its state file, is refused too; before, smurg quietly made a new, empty one in its place
  ([host guide](docs/HOSTING.md) §9.3).
- **One damaged file no longer costs the workspace.** When the file `smurg host` cannot read is not the workspace
  itself (the read marks of the inboxes, the suggestions, the list of kept conflicts, the record of worktrees and
  merge requests, and four more), the terminal says what the file holds and prints the command that sets that one
  file aside. The members, the invite links, the settings and the daemon key stay, and a new workspace is not
  offered for such a file. The same holds for a path with more than 30 combining marks that 0.4.0 accepted in one
  of them ([host guide](docs/HOSTING.md) §9.3).
- **The command's own files, and its own words.** An entry of `~/.smurg/workspaces.json` or `credentials.json`
  that this smurg cannot read is kept exactly as it is (earlier versions dropped it at their next write), and
  `smurg host` stops, instead of giving a folder a new workspace, when the folder's own entry is one it cannot
  read. When `smurg host` refuses a workspace's state, the terminal shows its own words only: the daemon's raw log
  line is no longer printed above them (it is in the log file). The one-line notices of `smurg host` lead to the
  part of the host guide they are about, and a name read from the disk is shown with its control characters
  written out.
- **smurg keeps a copy of every file it brings to a new form** (for example
  `state.json.before-upgrade-from-0.4.0`), so that you can look up what the workspace held. Putting a copy back
  undoes every removal, every revoked device or link and every role change since, and whoever joined since is no
  longer a member; `smurg host` says so when it finds one put back. Going back to an older smurg is not supported.
- **Different versions: each side is told who has to act.** A page that the host's smurg turns away now tells a tab
  from before an update ("This tab is from before an update": reload it) from a host who has not updated yet ("The
  host's smurg is older than this page": the host updates). `smurg attach` says the same in a terminal, and
  `smurg host` tells the host in one line when it turned away a teammate whose page or smurg is newer or older.
  Before, both sides read "update smurg", whoever had to.
- **A tab left open across an update says so.** A part of the page that the update replaced shows "smurg was
  updated" with a button to reload, where there was an empty page, a column that could not be shown or a dialog that
  never opened; the background parts of file transfers and of the editor say the same. Someone who was joining
  through an invite link when a version screen came reloads and is asked to join again. The panel widths and folds you set under 0.4.0 are kept. The browser never replaces a device key or
  a recorded host key that a newer page stored.
- **A `smurg` command and a running `smurg host` of different versions.** `smurg status` says that a host of another
  version is sharing (exit code 5) where it said that nothing was shared; `smurg stop` stops it; `smurg host`,
  `smurg update`, `smurg uninstall` and `smurg attach` say why they stop. The installer no longer replaces a `smurg`
  that is sharing a workspace: it asks you to stop sharing first (`--force` installs all the same). The files
  `~/.smurg/workspaces.json` and `credentials.json` of a newer smurg are refused; before, they were read as empty
  and written over.
- **A spec or plan saved at the moment smurg reads it is no longer taken for a missing file.** In 0.5.0 a save in
  the editor could meet smurg's own look at `SPEC.md` or `PLAN.md`. The file then counted as missing until it
  changed again: the topic went back to "discussing", or a plan's work items did not appear. smurg now reads the
  file again.
- **If you run your own relay**: deploy it again when you update, as before. The deploy can now keep the previous
  version's page files beside the new ones (`scripts/deploy-relay.sh --keep-assets`), so that tabs opened before the
  deploy still load their parts; run without the option, the script says what that does to pages that are open.
  The protocol did not change: 0.5.0 and this version connect to each other and open each other's workspaces.

## [0.5.0] - 2026-10-07

- **Topics: a team takes a feature from a discussion to reviewed work.** The main screen is now built around
  topics (a feature or a task); the [guide for teammates](docs/JOINING.md) §6 walks through one.
  - Discussion: everyone talks with one shared agent. The agent asks the team multiple-choice questions; the host,
    members with agent access and Editors vote and comment and see each other's choices live, and the session's
    responsible person (when nobody is assigned: whoever opened it) submits the answer. Viewers watch.
  - Spec and plan: the agent writes `specs/<topic>/SPEC.md` and `PLAN.md` in the project. People edit both together
    in the browser or ask the agent to revise them. The plan is a list of work items; the agent suggests who is
    responsible for which, and people change it or choose "No one assigned: everyone watches".
  - Execution: Start opens one agent session per work item, each in its own git worktree, and commits the spec and
    the plan to the host's repository first (the dialog says so before). An item that depends on others starts by
    itself when those are merged, and only from the spec and the plan that were confirmed at Start.
  - Result reports: a finished item has a report with fixed sections (what was done, why, how it was verified, what
    to watch out for) and its diff. The responsible person asks follow-ups and presses "I've reviewed this"; the
    reviewed changes then wait in the host's inbox, and the host merges. A topic is complete when every item is
    reviewed.
- **Agent sessions are conversations, not terminals.** smurg now runs Claude Code as a structured conversation:
  messages, what the agent's tools did, questions and permission requests are shown as a conversation with cards,
  and everyone reads all of it, including members who join later. Plain terminal sessions stay for people who need
  a shell. No longer there: typing into an agent's terminal, Claude Code's slash commands and `/login` inside a
  session, and attaching an agent to your own terminal (`smurg attach` attaches terminal sessions and lists the
  agent sessions with their topic and status). A message reaches an agent as it was written: `@path` in it is not
  replaced by the file, so name the path and the agent reads the file itself.
- **An inbox for every member**: the questions you decide, votes that are open, permission requests, work that
  stopped and needs someone, suggestions, result reports to review, changes ready to merge, and mentions (`@name`).
  An item leaves when the thing is settled. When the person who must answer a question or a permission request does
  not (5 minutes by default; a host setting), it also reaches the host and the members with agent access, who can
  answer in their place; a result report nobody reviewed does the same after six times as long.
- **The sessions view and code mode.** The inbox and the session list, grouped by topic, are on the left; on the
  right up to four columns stand side by side (a conversation, a spec, a plan, a result report). The file tree, the
  editor, the activity feed and the terminals are now "Code mode", behind a switch in the top bar; both sides keep
  their state.
- **Agents ask before they run commands.** A work item's agent edits files in its own worktree without asking and
  asks before commands, except read-only commands and simple file commands inside the worktree; only the host and
  members with agent access can allow a request, once or always for that kind of command, in one session or in
  every session of a topic. A request is shown whole, with characters nobody can see written out, and a long one
  has to be scrolled to its end before it can be allowed; "always allow" is not offered for a command made of
  several. smurg's own check runs before every tool call of
  an agent, whatever Claude Code's settings allow: a discussion agent can only read the project and write its
  topic's spec and plan. See the [host guide](docs/HOSTING.md) §5.2.
- **Suggestions go to agent sessions**, no longer to terminals. An Editor's message is a card in the conversation
  and reaches the agent only when the host or a member with agent access accepts it, as exactly the text that was
  shown. Editors can now also vote, comment, be responsible for a session or a work item and review its report.
- **Your own Claude Code on the host's side** ([host guide](docs/HOSTING.md) §5.3): the allow rules of the host's own
  Claude Code settings apply to agent sessions, and the host is told once which; the host's MCP servers are off for
  agents unless the host switches them on; a shared folder's Claude Code project settings (the settings files and
  everything else in `.claude/`) are used only after the host has confirmed what they do, and while they are in
  use only the host can change the scripts they run: an agent's shell command that could change one asks a person
  first, whatever is always allowed; `CLAUDE.md` can be changed through smurg only by the host, and a teammate
  cannot rename or delete a folder that holds a file only the host may change.
- **Whose Claude account**: agents still use the host's Claude Code login for everyone. A personal Pro or Max
  subscription is for the host's own use: the host guide (§4), the dialog that starts a topic and the host console
  now say which kind of account fits a group, and the host is told once per workspace when agents use a personal
  subscription and the workspace has other members.
- **Agent sessions survive a restart.** `smurg stop` ends terminal sessions and pauses agent sessions; their
  conversations are kept on the host's computer (in `~/.smurg`, removed by `smurg uninstall`). After `smurg host`
  starts again nothing runs by itself: a plan that was being carried out is paused until the host or a member with
  agent access chooses "Continue all", and a message that was still waiting for its agent is delivered when that
  session continues. `smurg status` now also shows Claude Code's version and login, the agent sessions, the topics,
  and whether the folder's Claude Code project settings are confirmed.
- **Requirements**: agent sessions need Claude Code 2.1.288 or later on the host's computer (an older one is
  refused); carrying out work items needs the shared folder to be a git repository with at least one commit, and git
  2.42 or later.
- **This version does not read what an earlier one wrote.** The host, the web app (the relay's version) and every
  `smurg attach` must run this version: the protocol between them changed (version 4), and a different version is
  refused when it connects. A workspace's state from an earlier version (members, invite links, sessions) is not
  converted: `smurg host` says so and names the folder to move aside ([host guide](docs/HOSTING.md) §8). If you run
  your own relay, deploy it again from this version before you update.
- **What was verified**: the topics flow was tested with a scripted stand-in for the model, and real Claude Code
  2.1.288 only against a fake API, never against the real model, on macOS only (not on Linux); no real Claude
  account was used. How a real model behaves in the flow may need tuning in later versions
  ([host guide](docs/HOSTING.md) §10.8).
- **Limits to know** ([host guide](docs/HOSTING.md) §10.8): agents start no subagents in this version, and agent
  definitions in `.claude/agents` are not used. In a folder whose project settings run scripts, smurg's check of
  an agent's shell commands sees what a command names; a program that names none of the scripts (a build, a
  script that rewrites another) is not seen before it runs, so keep hook scripts in `.claude/hooks/`. Removing an
  entry of a conversation does not remove the cards, the inbox excerpts and the audit entries that hold the same
  text. A link in what an agent or a member wrote shows where it leads when you rest the pointer on it or reach it
  with the keyboard; smurg writes the destination out beside the words when they name another place, but it does
  not recognize every look-alike (a name under a less common ending such as `amazon.in`), so look before you
  follow a link ([guide for teammates](docs/JOINING.md) §5). A text that takes too long to format is shown as it
  was written. One upload can have at most 10,000 folders.

## [0.4.0] - 2026-10-02

- **English first, Traditional Chinese second.** Everything smurg shows now exists in both languages, and English is
  the default: the web app, the `smurg` command, the relay's login pages, the installer, the guides and smurg.ai.
  Everyone sees their own language, also inside one workspace: a host can use English while a teammate uses
  Traditional Chinese.
  - Web app: it starts in your browser's language (Traditional Chinese if that comes first among the languages smurg
    supports, otherwise English), and the new language menu switches it without reloading; the choice is remembered
    and the relay's login pages follow it.
  - `smurg` and the installer: they follow the computer's locale (`LC_ALL`, `LC_MESSAGES`, `LANG`; on macOS, when
    none of the three is set, the system language) and print English for anything that is not Traditional Chinese.
    `SMURG_LANG=en` or `SMURG_LANG=zh-TW` chooses it yourself.
  - The role names in English are Host, Agent access, Editor and Viewer. An agent's name is now written the same way
    in both languages, `Claude (Amy)`.
  - What agents read (hook messages, MCP tool texts), git commit messages and logs are English in every language.
  - The guides are in English at https://smurg.ai/docs/ and in Traditional Chinese at https://smurg.ai/zh-TW/docs/;
    the [host guide](docs/HOSTING.md) §1 says how the language is chosen.
- **smurg is now open source under the MIT License.** The source code is at https://github.com/gclinian/smurg, and
  the license is at https://smurg.ai/license/. Versions 0.1.0 to 0.3.0 were proprietary builds and can no longer
  be downloaded. Because the relay's source is public too, you can now run your own relay on your own Cloudflare
  account instead of the shared one ([host guide](docs/HOSTING.md) §2.2).
- The host and every `smurg attach` must run this version: the protocol between them changed (version 3), and a
  different version is refused when it connects. The web app is always the relay's version. Activity lines that an
  older version recorded are no longer shown in the activity feed.
- Releases: the executables are published only at https://downloads.smurg.ai; the GitHub release of a version carries
  its release notes, `SHA256SUMS` and the third-party notices.
- Fixed in the web app: the tab of a session that has ended can now be closed (a close button on the tab, the Delete
  key or a middle click; each viewer closes their own tabs, and running sessions cannot be closed this way). A tab
  left open long after its session ended says that its content is gone, instead of offering a retry that could not
  work.
- Fixed in the web app: the divider between the editor and the session area (and the other three dividers) no longer
  moves by itself when the pointer only passes over it. It moves only while the primary mouse button is held, stays
  under the pointer where you grabbed it, and can be grabbed from either side; Escape cancels a drag, and a double
  click resets the size.
- Fixed in the web app: "New file", "New folder" and the upload button in the header of the file tree now use the
  top folder until you select something in the tree. For the host they used to target the first folder listed,
  `.smurg`, smurg's own folder.

## [0.3.0] - 2026-10-02

- **`smurg update`**: updates smurg to the newest version. It downloads this computer's executable from
  `https://downloads.smurg.ai`, replaces the current executable in place only when its sha256 matches that version's
  `SHA256SUMS`, and prints the old and the new version; `smurg update --check` only checks whether a new version
  exists. Run `smurg stop` first while sharing (you cannot update while sharing). When a new version exists,
  `smurg host` prints one more line under the two links; set `SMURG_NO_UPDATE_CHECK=1` to turn that check off. See
  the [host guide](docs/HOSTING.md) §9.
- **`smurg uninstall`**: removes smurg from this computer: the executable, the cache and `~/.smurg` (logins, keys,
  workspace state; `--keep-data` keeps it). It first lists every path it will remove and acts only after you confirm
  (`--yes` does not ask); a workspace that is being shared is stopped first. The `.smurg/` folder inside a project
  folder (worktrees and changes not merged yet) is never touched, only listed for you to decide.

## [0.2.0] - 2026-10-02

- **The "can run agents" role became "can use agents" (Agent access), and teammates no longer have agents and a
  sandbox of their own**: the host can give Agent access to teammates they fully trust; such a teammate can open
  agents and terminals on the host's computer (in the main workspace or a worktree) and type into any session. These
  sessions **run as the host**: with the host's Claude Code login (the cost is the host's), on the host's computer,
  with no sandbox, so this teammate can make an agent run any command and read the host's home folder. Editors send
  suggestions as before and Viewers only watch as before; worktrees work as before, a teammate with agent access can
  request a merge for any worktree, and the host still decides every merge.
  See the [host guide](docs/HOSTING.md) §5.1, including what to check after taking the role back.
- Removed with that: the guest sandbox (Seatbelt on macOS, bubblewrap on Linux), teammates' Claude login and API
  keys, "import personal settings", `--no-guest-subscription-login` and `--allow-main-workspace-guests` /
  `--no-main-workspace-guests`. On Linux the installer no longer installs bubblewrap, socat, ripgrep or an AppArmor
  profile: on every platform it installs only the executable and needs no sudo.
- The control socket on this computer (the one `smurg attach` uses on the host's own computer) can now only list
  sessions, attach to them and type into them. Every session runs under the host's operating-system account, so a
  teammate with agent access can reach the socket too; changing roles, removing members, ending sessions, approving
  merges, invite links, settings and the audit log are only possible in the web app, and the live audit log and
  host-only notifications are not sent to the control socket either. The audit log marks what was done through the
  control socket with `via: control-socket`, and counts its refusals separately, so they cannot push out the record
  of what was refused to you in the web app.
- After the host replaced the workspace's keys (for example, moved the workspace state away and shared again after
  taking Agent access back; see the [host guide](docs/HOSTING.md) §5.1), a teammate who had joined with
  `smurg attach` and joins with the new invite link is told, as in the web app, that the host's computer key has
  changed: `smurg attach` prints the fingerprint it recorded and the invite link's, and switches to the new key only
  after the teammate confirms with `y` (outside a terminal, with `--accept-new-key`); before, it only dropped the
  connection and there was no way to continue. `smurg attach --help` is corrected too: the host and teammates with
  agent access can type into any session.
- When a workspace's state files were written by another smurg version (or have the wrong format), `smurg host` says
  that this is the reason, records which file and what is wrong in the log file, and explains how to share again
  (move `~/.smurg/workspaces/<workspace code>/` away and share once more; teammates join again). smurg does not
  convert other versions' state.
- When it starts sharing, `smurg host` prints only the two links (yours and the teammates') and how to stop. What to
  know before sharing, what each setting means, the key fingerprint, keep-awake and the log file are explained in the
  [host guide](docs/HOSTING.md) (§3 to §7); the terminal speaks up only when you need to act: the computer cannot be
  kept awake, and connection, login and state-file problems while sharing. `smurg status` now also shows the
  relay's address, the daemon key fingerprint, whether attribution of agents' shell commands is on, and where the
  log file is.
- **Logging in to the relay with a code**: `smurg login` (and `smurg host` and `smurg attach` when they need a
  login) prints an address (shared relay: `https://app.smurg.ai/device`) and a code of 8 letters (valid for 10
  minutes). Open the address in a browser on any device (a computer or a phone), log in with your Google account
  and enter the code; the confirmation page lists the account that will be logged in, where the request came from
  (IP address and approximate location) and when, and allowing it completes the login. Allow it only if you
  yourself just ran `smurg login`; deny a code someone else gave you. A computer with a desktop opens the address by
  itself (without the code); **over SSH you no longer need `ssh -L` port forwarding**: enter the code on the computer
  or phone in front of you. Ctrl-C cancels while it waits. See the [host guide](docs/HOSTING.md) §2.
- The old way of logging in (a confirmation code on a browser page, with the result sent back to a local port on
  this computer) is removed. `smurg login --provider` is removed too: you choose how to log in in the browser.

## [0.1.0] - 2026-10-01

(Withdrawn from downloads.smurg.ai on 2026-10-02 and replaced by 0.2.0.)

The first released version: a prototype. One person (the host) runs `smurg host` on their own computer to share a
project folder; teammates connect through the relay with a browser or the `smurg` command, edit files together in
real time, and watch and steer Claude Code together. Files and agent sessions stay on the host's computer; the relay
only forwards end-to-end encrypted data and cannot see the content.

### Installing and logging in

- One line installs a single executable (no Node.js needed): `curl -fsSL https://smurg.ai/install.sh | sh`
  (smurg.ai only redirects to the newest version's `https://downloads.smurg.ai/latest/install.sh`; this version:
  `curl -fsSL https://downloads.smurg.ai/v0.1.0/install.sh | sh`).
  There are four builds, macOS (Apple silicon, Intel) and Linux (x64, arm64, glibc); the installer installs only an
  executable whose sha256 matches the published `SHA256SUMS`, to `~/.local/bin/smurg`, without sudo. On Linux it
  checks for the packages the guest sandbox needs (bubblewrap, socat, ripgrep) and for the AppArmor restriction of
  Ubuntu 24.04 and later, and installs them with sudo **only after the host agrees**.
- The shared relay https://app.smurg.ai (Cloudflare Workers; it is also the web app: a teammate's invite link is
  `https://app.smurg.ai/join/<workspace>#…`) is smurg's built-in default relay, and hosts and teammates both log in
  with a Google account: `smurg login`. `smurg login --relay <address>` uses another relay that the maintainer
  provides.
- Product page: https://smurg.ai (English) and https://smurg.ai/zh-TW/ (Traditional Chinese); documentation
  (Traditional Chinese): https://smurg.ai/docs/.
- When sharing on **Linux**, teammates' sessions can by default run only in their own worktree (the shared folder
  must be a git repository); to let teammates open sessions in the main workspace too, share with
  `smurg host --allow-main-workspace-guests` (the start message lists the limits on Linux). macOS allows it by
  default; `--no-main-workspace-guests` turns it off.

### License

- smurg is proprietary software and its source code is not public. The executables and the web app are free to use
  during the prototype, but may not be distributed, modified or reverse engineered (except where the law allows it);
  the terms are at https://smurg.ai/license/.
- The third-party software in the executables and the web app keeps its own licenses: `smurg licenses` prints
  smurg's terms and the notices of the third-party software in the executable, and every version comes with a
  `THIRD-PARTY-NOTICES.txt` (https://downloads.smurg.ai/v0.1.0/THIRD-PARTY-NOTICES.txt); the web app's are at
  https://app.smurg.ai/third-party-notices.txt.

### What it can do

- The host shares a folder with one command, which prints an invite link; teammates have one of three roles:
  "viewer", "editor" and "can run agents".
- A file tree and an editor in the browser: several people edit together in real time, with automatic saving;
  drag-and-drop uploads (resumable after a dropped connection), and downloads of a file or a whole folder (zip).
- Real Claude Code on the host's computer: the host's sessions are not sandboxed; a teammate who "can run agents"
  opens their own sessions, in a sandbox, logged in with their own Claude account. Everyone sees every session live
  and can attach one to their own terminal with `smurg attach`.
- File locks for people and for agents; where they overlap, what the person typed is kept and the other side's
  version goes to the conflicts panel. The activity feed says who, or which agent, made each change (including files
  an agent changed with a shell command).
- Suggestions to someone else's agent, which the session's owner accepts, edits and accepts, or rejects.
- An agent can work in its own git worktree; when it is done, the host reads the full diff and merges. A teammate who
  opens a session chooses the main workspace or their own worktree; a Linux host allows only worktrees by default
  (`--allow-main-workspace-guests` opens the main workspace), and the teammate's page explains why.
- The host console: members, roles, invite links, sessions and the audit log; one click removes a member or ends a
  session.
- When the host's computer sleeps or goes offline, everyone sees "host offline" within seconds.

### Known limits

- **Linux hosts**: the full test suite (including the guest sandbox and worktrees) passes on Ubuntu 24.04 (an arm64
  virtual machine and x64 on GitHub Actions), but nobody has really hosted on Linux yet: real Claude Code has not run
  in the Linux sandbox, and the Linux part of the installer has not run on a fresh computer. The guest sandbox needs
  bubblewrap 0.8 or later (the version in Ubuntu 24.04 and Debian 12 or later is fine; the 0.6 of Ubuntu 22.04 is
  too old, and guest sessions are refused). The Linux sandbox cannot do a few things the macOS one can, so **a Linux
  host does not let teammates open sessions in the main workspace by default**, and teammates can use only their own
  worktree; when the shared folder is not a git repository, teammates cannot open sessions on a Linux host's
  computer by default (the host can allow it with `--allow-main-workspace-guests`). Once the host allows it, the
  main limits are: a session a teammate opens in the main workspace can create host-only settings such as
  `.claude`, `.mcp.json` and `.git` inside subfolders (at the top level, and where they already exist, this is
  blocked, as long as the host does not delete, rename or replace them while the teammate's processes run), so the
  host has to check before opening their own tools in such a subfolder
  ([host guide](docs/HOSTING.md) §5); and while a teammate's processes run, the sandbox cannot follow when the host
  saves, creates, deletes or renames (for example with `git switch`) files such as `.envrc`, `.mcp.json`,
  `.claude/` (including the `.claude/settings.local.json` the host's own Claude Code writes on "don't ask again")
  and `CLAUDE.local.md` in the shared folder: smurg ends every teammate process in that folder once it notices
  (usually within 0.1 seconds; inside nested subfolders created in one go by `mkdir -p`, `git checkout` or
  unpacking, at the next scan, usually within seconds) and lists the file names in the terminal of `smurg host`, but
  until then a teammate's process may read the new content or overwrite it. So ask teammates to end their sessions
  before you edit those files. While a teammate's processes run, a `.claude`, `.git`, `.vscode` or `.idea` that did
  not exist at the top of the project (or of the teammate's worktree) appears for the time being as an empty folder,
  and `.mcp.json` and `.envrc` as empty read-only files; they are removed when all the processes have ended. In the
  host's git repository they are listed in `.git/info/exclude` for that time, so `git status`, `git add -A` and
  `git stash -u` leave them alone (`git add -f`, `git clean -x` and `git stash -a` do not). When `smurg host` is
  started over SSH, Ubuntu does not allow keeping the computer awake by default.
  Teammates can use any operating system (a browser).
- In the main workspace teammates can write file names such as `.gitmodules`, `.gitconfig`, `.bashrc`, `.zshrc` and
  `.profile` (the same on macOS and Linux: `smurg host` always runs from its own working directory `~/.smurg/cwd`,
  and the sandbox no longer decides by where `smurg host` was started whether to block these names). git and the
  shell do not run them from a project folder; look at `.gitmodules` before you run `git submodule update`.
- **The macOS executables have no Apple signature**: only an ad-hoc signature, no Developer ID signature and no
  notarisation. Installed with the `curl` line above, Gatekeeper does not block them (after checking the sha256, the
  installer removes the quarantine attribute a downloaded file may carry); an executable downloaded with a browser
  is blocked.
- **There is only one relay, shared, on Cloudflare's free plan**: everyone shares the daily limits on requests and
  writes. Estimated from the code (not measured on Cloudflare), about 4 to 7 workspaces with someone connected all
  day use them up, and several people watching a terminal that prints a lot use them faster; once they are used up,
  nobody can connect until 00:00 UTC, 08:00 in Taiwan ([host guide](docs/HOSTING.md) §2.1). The source code is not
  public, so for now there is no way to run your own relay to avoid this limit.
- **The guest sandbox has no limit on memory, disk space or CPU** (macOS and Linux): a teammate's processes can slow
  the host's computer down or use up its memory or disk; the number of processes is limited to 4096 per sandbox on
  Linux, while on macOS they share one limit with the host's own, so a fork bomb keeps the host's computer from
  starting new processes until that session ends.
- A teammate logging in with a Claude subscription account has not been tested from start to finish with a real
  account yet (logging in with an API key does not have this problem).
- The features of the "launch" phase are not built yet, for example the host running a teammate's command for them,
  and filters for the audit log.
- The executables need macOS 11 or later, or Linux with glibc 2.28 or later (Ubuntu 20.04 and later); musl (Alpine)
  and Windows hosts are not supported.
