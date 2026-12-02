# The commands of `smurg`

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
