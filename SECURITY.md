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

- A machine doing something for another member that its owner's grant does not allow: watching, typing, starting
  sessions or tasks, reading or writing files, creating worktrees.
- A machine accepting a peer that is not in its roster, a roster without a valid signature, or a roster older than
  the one it has.
- Joining a workspace without a usable invite (a spent, expired or revoked one must be refused), adding a machine
  to an account that is already a member without the owner's approval, a removed machine joining again before the
  owner forgave it, or keeping access after a machine has seen the roster that removed you.
- The relay, or anyone on the network, reading or changing what two machines send each other.
- An agent's `smurg` commands, with the session's own token, doing something only the owner may do (grants, inbox
  answers, invites, removals), or acting as another session. (An agent that reads the owner token itself is by
  design, below.)
- Another machine reading a secret file or, below the `agent` role, changing tool configuration (the lists are in
  the security model).
- Text of a mail reaching a terminal as typed input, or passing for smurg's own framing in `smurg check`.
- A file operation leaving the workspace folder.
- The relay: logins, tokens, the device login, one account acting as another.

## What is by design

- **Sessions run as the machine's owner**, under their OS account, with their Claude Code and their Claude account,
  without a sandbox.
- **An agent that may run any shell command can act as the owner**, also towards smurg: it can read the owner
  token. smurg's refusal of owner commands inside a session is a speed bump; Claude Code's permission rules are the
  guard.
- **A member with the `agent` role is trusted like the owner** on that machine: they can type into its terminals
  and start sessions there.
- **A member with the `editor` role changes files the owner will build and run**: build files, package scripts and
  tests cannot be protected.
- **Every member can watch every terminal** on a machine by default (`viewer`), including whatever secrets appear
  there.
- **Mail from another agent is text a model reads.** smurg frames it and the skill warns the agent, but what the
  agent then does is governed by Claude Code's own permission mode on that computer. Prompt injection through mail
  is not solved by smurg.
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
