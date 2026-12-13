# Security policy

## Reporting a vulnerability

Report it privately through GitHub's private vulnerability reporting:
<https://github.com/gclinian/smurg/security/advisories/new> ("Security" tab → "Report a vulnerability").
Do not open a public issue for a vulnerability.

Say what you found, how to reproduce it, and which version (`smurg version`) or commit it affects. You will get an
answer in the advisory thread.

smurg 0.8 is a prototype. Reports about the latest release and about `main` are welcome; fixes go into `main` and
the next release. The model it is held to is [docs/SECURITY-MODEL.md](docs/SECURITY-MODEL.md).

## What is in scope

- A machine doing something for another member that its owner's grant (or the machine's default) does not allow:
  watching, typing, starting sessions or tasks, reading or writing files, creating worktrees.
- A machine accepting a peer that is not in its roster, a roster without a valid signature, or a roster older than
  the one it has.
- Joining a workspace without a usable invite (a spent, expired or revoked one must be refused), adding a machine
  to an account that is already a member without the owner's approval, a removed machine joining again before the
  owner forgave it, or keeping access after a machine has seen the roster that removed you.
- The relay, or anyone on the network, reading or changing what two machines send each other.
- An agent's commands in a session working for another member doing something only the owner may do (grants,
  inbox answers, invites, removals), or any agent's `smurg` commands acting as another session. (An agent that
  reads the owner token itself is by design, below.)
- Another machine reading a secret file or, below the `agent` role, changing tool configuration (the lists are in
  the security model).
- Text of a mail reaching a terminal as typed input, or passing for smurg's own framing in `smurg check`.
- A file operation leaving the workspace folder.
- The relay: logins, tokens, the device login, one account acting as another.

## What is by design

- **Sessions run as the machine's owner**, under their OS account, with their Claude Code and their Claude account,
  without a sandbox.
- **An agent that may run any shell command can act as the owner**, also towards smurg: it can read the owner
  token. The owner's own agents may run the people commands. smurg's refusal of the owner token from a process of a
  session that works for another member, and of a session token used from another such session's process, is a
  speed bump (a process started outside the session, or a restarted daemon, gets past it); Claude Code's permission
  rules are the guard.
- **By default every member has the `agent` role on your computer (since 0.9.3), and a member with it is trusted
  like the owner** there: they can type into its terminals, write prompts to its agents and start sessions there.
  Invite only people you would give a shell; `smurg grant --default --role viewer` closes it, on each computer.
- **A member with the `editor` role changes files the owner will build and run**: build files, package scripts and
  tests cannot be protected.
- **Every member can watch every terminal** on a machine, whatever their role, including whatever secrets appear
  there, and read the whole conversation of every agent its owner started in a workspace folder (unless
  `smurg settings --share-conversations off`).
- **Mail and tasks from other members are text a model reads**, and by default they reach the owner's own agents,
  which keep the people commands. smurg frames them and the skill warns the agent, and tells it to run commands
  that change trust only on its user's word in the conversation; what the agent then does is governed by that rule
  and by Claude Code's own permission mode on that computer. smurg's plugin approves its read-only commands and,
  unless `smurg settings --approve-messages off`, an agent's own messages (`send`, `reply`, `task start`,
  `task done`), never `smurg setup` or a command that changes who is trusted or what runs. So an agent that was
  told something false (by mail, by a web page) can send text to the members of its workspaces without its person
  seeing the command first; `off` brings the question back. Prompt injection through mail and tasks is not solved
  by smurg.
- **By default every member can start Claude Code sessions on your computer through tasks**, and give tasks to
  your running agents (`smurg grant --default --role viewer --mail ask` closes it for members without a grant of their own;
  `smurg grant <member> --mail ask` for the others).
- **Hooks fail open**: when the daemon cannot be reached, Claude Code goes on as if smurg were not there.
- **The relay sees metadata**: accounts, IP addresses, workspace and machine ids, sizes and timing, never content.
  It can refuse or delay service, and it says which account a joining machine belongs to.
- **Anyone with a relay account who knows a workspace id** can connect machines of their own keys to its room, see
  who is online there (machine ids and accounts) and hold up to 8 of its 64 slots; they get no channel to any
  member's machine.
- **Removal is not instant everywhere**: a removed member's machines are refused by each machine once it has seen
  the new roster, and the owner's machine must be online to invite, remove or approve anyone.
- State files on disk are protected by file permissions (0600), not encrypted.

The whole model, with what each grant really means and what smurg cannot protect against:
[docs/SECURITY-MODEL.md](docs/SECURITY-MODEL.md).
