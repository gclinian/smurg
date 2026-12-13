# The commands of `smurg`

From `smurg --help` and each command's `--help` (`--json` and `--workspace <ID>` work with every command).

For people

| Command | What it does |
|---|---|
| `smurg setup [--wait [<SECS>]] [--workspace <ID>] [--name <NAME>]` | Set smurg up on this computer: start the daemon in the background, install the plugin in each agent whose command is found (Claude Code, Codex, Antigravity), start the login, make the agent that runs it an agent of the workspace (`--name`: its session name; `claude-1`, `codex-1` … when left out), and say what is left (one line per step, `ready: yes\|no`, one `Next:` line). Run it again after each step, and once after `smurg update` (Codex and Antigravity keep a copy of the plugin, which it renews); `--wait` waits for the login or a join (90 s without a value, at most 110). The `Next:` line speaks to whoever runs it: inside an agent to the agent ("tell your user: …"), in a person's own terminal to that person (there the agent and wake steps say `skip … not inside an agent`). For Codex and Antigravity it says to start them again so that they load the plugin, and that Codex then asks to trust smurg's hooks ("Hooks need review": "Trust all and continue"). A daemon that runs but does not answer in 20 s is named with its pid and its last log lines; `Next:` says how to stop it |
| `smurg daemon [--background] [--ui-bridge <PORT>]` | Run the daemon in the foreground; `--background` starts it detached, with a log in `run/daemon.log` (a daemon that runs but does not answer in 20 s is an error that names it); `--ui-bridge` also serves the local API as a WebSocket on 127.0.0.1 (development and tests) |
| `smurg status` | The daemon's state: this machine, the account, a login or join in progress, the default grant, the agents found on this machine and the default one (`agents found: claude, codex (default: codex)`), the workspaces, and the other computers of your account |
| `smurg stop` | Stop the daemon (its sessions end) |
| `smurg login [--relay <RELAY>] [--no-wait \| --wait <SECS>] [--dev-name <N> --dev-email <E>]` | Log in at a relay (a browser page confirms the code), or at a dev relay with `--dev-name` and `--dev-email`. `--no-wait` prints the address and the code and returns; the daemon finishes the login when it is confirmed. `--wait <SECS>` waits at most that long (1 to 110) for the login in progress |
| `smurg logout` | Forget the relay account |
| `smurg workspace create <FOLDER> [--name <NAME>]` | Create a workspace in a folder (the name is the folder's name when left out) |
| `smurg workspace list` | The workspaces of this machine |
| `smurg invite [--uses <N>] [--days <N>]` | Make an invite link (the owner's machine only) |
| `smurg invite list` | The invites this machine keeps |
| `smurg invite revoke <ID>` | Revoke an invite |
| `smurg join <LINK> <FOLDER> [--machine-name <NAME>]` | Join a workspace with an invite link. Returns at once when the owner's machine must allow this one (a computer of an account that is a member already); smurg keeps trying in the background, and `smurg setup` and `smurg status` say how long it waits and why (`last try: …`, for example that no machine of the workspace's owner is online). A second join of that workspace into another folder is refused while it waits |
| `smurg members` | The members, their machines and the grants this machine gives them; `(default)` marks a member without a grant of their own |
| `smurg member remove <MEMBER>` | Remove a member and all their machines (the owner's machine only) |
| `smurg machine remove <MACHINE>` | Remove one machine (the owner's machine only) |
| `smurg machine forgive <MACHINE>` | Forget a removed machine's key (its id or the name it had), so it may join again: with an invite, and your approval when its account is already a member |
| `smurg grant <MEMBER> [--role viewer\|editor\|agent] [--mail ask\|allow]` | Set what a member may do on this machine (a field left out keeps its current value). Setting one field gives the member a grant of their own, with the other field at its current value; they no longer follow the default (`--reset` returns them to it). The mail setting governs mail and tasks alike |
| `smurg grant <MEMBER> --reset` | Remove the member's own grant: they follow this machine's default again |
| `smurg grant --default [--role viewer\|editor] [--mail ask\|allow]` | Set this machine's default for members without a grant of their own, in every workspace (`viewer` with mail `allow` unless you change it; never `agent`). `smurg grant --default --mail ask` makes their mail and tasks wait in your inbox. Without `--role` and `--mail` it prints the default |
| `smurg settings [--auto-register on\|off] [--approve-messages on\|off] [--own-computers allow\|ask\|off] [--default-agent claude\|codex\|antigravity\|auto]` | This machine's settings: the default grant, whether a Claude Code, Codex or Antigravity with smurg's plugin that is opened in a workspace folder becomes an agent by itself, whether the plugin lets an agent's own `send`, `reply`, `task start` and `task done` run without the agent's permission question (on by default; `off` brings the question back), which other computers logged in to your account may use this one: `allow` (the default: every one you did not block), `ask` (a new one waits for `smurg computers allow`), `off` (none), and the default agent: the one a session started without `--kind` and a task's worker run (`auto`, the default: the first of `claude`, `codex`, `agy` found on this machine) |
| `smurg computers` | The other computers logged in to smurg with your account: whether each is online, whether it may use this computer, whether it lets this one in, its workspaces and its machine id. A computer that may use this one can do here what you can with the app: start and close sessions, type into them, read and write files, change settings. They find each other through the relay login, without any workspace |
| `smurg computers allow <COMPUTER>` | Let a computer of your account (its name or machine id) use this one. Needed when `--own-computers` is `ask`, and to undo a block. Compare its id with what `smurg status` prints on that computer first |
| `smurg computers block <COMPUTER>` | Keep a computer of your account out of this one, whatever the setting; what it had open here is closed at once |
| `smurg inbox` | The inbox: held mail and tasks, mail to you, sessions that need you (long bodies and specs shortened) |
| `smurg inbox show <ITEM>` | Show one item whole |
| `smurg inbox answer <ITEM> allow\|always\|deny\|dismiss` | Answer an item: `allow`, `always`, `deny` (held mail and tasks, machine joins) or `dismiss` |
| `smurg session start [--kind claude\|codex\|antigravity\|shell] [--name <N>] [--worktree <W>] [--title <T>] [--prompt-file <FILE>]` | Start a session (this machine's default agent when `--kind` is left out; names are `claude-1`, `codex-1`, `agy-1` … when left out; the title is `claude --name`, for Claude Code only). A Codex or Antigravity session needs the plugin installed in that agent: without it the answer names `smurg setup` |
| `smurg session list` | The sessions of this machine; the kind column says `claude`, `codex`, `antigravity` or `shell`, and `(registered)` for an agent its person started |
| `smurg session close <SESSION>` | End a session (an agent that registered itself is only taken off the list) |
| `smurg plugin install [--agent claude\|codex\|antigravity]` | Install the smurg plugin for your user in each agent whose command is found, for the agents you start yourself and the Codex and Antigravity sessions smurg starts (`smurg setup` installs it): Claude Code (`claude plugin install smurg@smurg`), Codex (`codex plugin marketplace add` and `codex plugin add smurg@smurg`), Antigravity (`agy plugin install`). `--agent`: only that one |
| `smurg plugin uninstall [--agent claude\|codex\|antigravity]` | Remove it again from each agent whose command is found (`--agent`: only that one). Codex keeps its own record of the trusted hooks in `~/.codex/config.toml` |
| `smurg update [--check]` | Replace the `smurg` command with the newest release. It runs the installer that the command carries ([scripts/install.sh](../scripts/install.sh)): the download comes from the GitHub release, must have the SHA-256 that the release's `SHA256SUMS` lists and must answer `version`, then it replaces the file in one step. A release that is not newer changes nothing; `--check` only says whether a newer one exists. Then the daemon is started again with the new command when it was started in the background and runs no session that smurg started (an agent you started yourself joins again by itself at its next prompt); else the output says how to do that. When the plugin in an agent is of the older version, its `Next:` line asks for `smurg setup`. Not for the command inside the smurg app or an AppImage, which only `--check` answers (the app asks it about once a day); `owner_only` in an agent that works for another member, except with `--check`. `--json` names the newest release in `newest`. On Windows the installer is [scripts/install.ps1](../scripts/install.ps1); Windows does not let the file of a running program be written, so the old `smurg.exe` is set aside as `smurg.exe.<id>.old` and the next install removes it |
| `smurg uninstall [--yes] [--keep-command]` | Take smurg off this computer. Without `--yes` it only says what it would do and changes nothing. With `--yes` it stops the daemon (its sessions end; when it does not stop, nothing is removed), removes the plugin from each agent (Claude Code, Codex, Antigravity), deletes the state folder (`~/.smurg/node` or `$SMURG_HOME`: this computer's key and login, its settings, smurg's records of your workspaces) and deletes the `smurg` command itself (`--keep-command` keeps it; a command inside the smurg app or an AppImage is left and named). It leaves your project folders and their git worktrees, a PATH line in your shell's profile, and what the relay knows: your account, your workspaces and this computer's entry in them (another member's `smurg machine remove` takes it out). Not in a session smurg started; `owner_only` in an agent that works for another member. On Windows the state folder is `%USERPROFILE%\.smurg\node`; the command renames its own `smurg.exe`, which is deleted a moment after the command ended (Windows does not let the file of a running program be deleted), and the PATH of your account is left as it is (other programs may be in the same folder) |
| `smurg plugin path [--agent claude\|codex\|antigravity]` | Print the plugin's folder. Claude Code (the default), for one session: `claude --plugin-dir "$(smurg plugin path)"`; Codex: the marketplace folder (`codex plugin marketplace add`); Antigravity: the plugin folder (`agy plugin install`) |
| `smurg attach <SESSION> [--machine <MACHINE>] [--allow-clipboard]` | Watch and type into a session's terminal (Ctrl-] detaches). `--machine`: a session of another machine, its output filtered (no clipboard, title or device control sequences reach your terminal). `--allow-clipboard`: let a session of this machine set your clipboard (OSC 52). Not on Windows (the command says so) |
| `smurg worktree create <NAME>` | Create a worktree (branch `smurg/<NAME>`) |
| `smurg worktree list` | The workspace folder and its worktrees |
| `smurg worktree remove <NAME> [--force]` | Remove a worktree (refused with uncommitted changes unless `--force`) |
| `smurg files list [PATH] [-r\|--recursive] [--machine <MACHINE>] [--worktree <NAME>]` | List a folder of the workspace (the workspace folder when no path is given), here or on another machine |
| `smurg files read <PATH> [--machine <MACHINE>] [--worktree <NAME>]` | Print a file of the workspace, here or on another machine |
| `smurg version` | Print the version |

People commands work wherever you run them, also in your own agent: one you started, and a session smurg
started for you. They answer `owner_only` only in a session that works for another member (one smurg started for
a task that began with another member, or one another member started).

For agents (inside a session smurg started, or a Claude Code, Codex or Antigravity that registered itself); people commands also work for your own agents

| Command | What it does |
|---|---|
| `smurg agents` | Every agent you can send mail to |
| `smurg send --to <TO> [--kind status\|question] [--subject <S>] (--body <B> \| --body-file <FILE>) [--task <ID>] [--request-id <ID>]` | Send mail to an agent (`<machine>/<session>` or a session id) or a person (`@<member name>`). When the agent is on this computer and has not loaded smurg's plugin, or is an Antigravity its user started, the answer says that smurg cannot wake it: it sees the mail when its user next writes to it or its turn ends |
| `smurg check [--wait [--timeout <SECONDS>]] [--peek]` | Read your unread mail and mark it read (only after it was printed; `--peek` marks nothing; the longest wait is 300 s by default) |
| `smurg reply --id <ID> (--body <B> \| --body-file <FILE>) [--request-id <ID>]` | Reply to a mail. When the agent is on this computer and has not loaded smurg's plugin, or is an Antigravity its user started, the answer says that smurg cannot wake it |
| `smurg task start --to <TO> (--spec <S> \| --spec-file <FILE>) [--title <T>] [--worktree current\|new:<name>] [--request-id <ID>]` | Give a task to a machine (a new session of that machine's default agent there) or `<machine>/<session>` (that running agent gets the task; it works where it is, so no `--worktree`). When that agent has not loaded smurg's plugin, or is an Antigravity its user started, the task is given all the same and the answer says that smurg cannot wake it |
| `smurg task list` | The tasks you gave or work on |
| `smurg task show <ID>` | One task |
| `smurg task done --id <ID> --outcome succeeded\|failed (--body <B> \| --body-file <FILE>)` | Finish the task you work on |
| `smurg skills get <NAME> [--reference <FILE>]` | Print a guide built into the executable (`smurg`) |
| `smurg skills list` | The guides |
| `smurg hook <EVENT> [--agent codex\|antigravity]` | The hook entry of the agents (used by the smurg plugin; `--agent` for Codex and Antigravity); `smurg hook wait` is Claude Code's background hook that wakes a registered session |
| `smurg session register [--name <NAME>] [--title <TITLE>]` | Inside a Claude Code, Codex or Antigravity you started yourself: make it an agent of the workspace (`smurg setup` does it too; in a workspace folder the plugin does it by itself, for Codex and Antigravity with their first prompt) |
| `smurg session me` | The session's address, workspace and status, and whether the people commands work for it |
| `smurg session leave` | A registered session stops being an agent |

Errors are one line `error: <code>: <message>` on stderr with exit code 1; usage errors exit 2; "daemon not
running" exits 3.
