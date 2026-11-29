# The security model of smurg

[繁體中文](zh-TW/SECURITY-MODEL.md)

This page says who can do what in smurg 0.8.0, what each part is trusted with, and what smurg does not protect
against. It follows section 3 of [the design](design/v0.8.0/DESIGN.md). smurg is a prototype and has not had a
security review yet; see the status section of the [README](../README.md) for what was tested.

## The parties

| Party | Trusted for | Not trusted for |
|---|---|---|
| A machine's daemon | everything on its own computer; the only authority for its sessions, files and grants | anything about another machine |
| The workspace key (on the owner's machine) | who is a member and which machines belong to whom (the roster) | what happens on any machine |
| The relay | being available; saying who logged in (a signed identity token) | content, the roster, any machine's identity |
| Another member's machine | being the machine the roster says it is (its key) | everything it asks for: each request is checked against the grant its member has here |
| An agent (the model in a `claude` session) | nothing more than Claude Code's own permission rules allow on that computer | mail it receives is a claim by another agent, never the user's word |

## Who can do what

**On your own computer, you decide.** Your daemon checks every request that comes from another machine against
the grant you gave that machine's member, before it does anything. There is no workspace-wide role that lets one
member act on another member's computer, not even the workspace owner.

What a grant gives, per member, on one machine:

| Role | Gives |
|---|---|
| `viewer` (default) | see the list of sessions (status, title, folder, branch), watch every terminal's output, see the worktrees, read files |
| `editor` | the above, and edit files in the shared editor |
| `agent` | the above, and type into terminals, start sessions and tasks, create worktrees; mail from this member and their agents is delivered without asking |

Note the default: **every member of a workspace can watch the terminals of every session on your machine** unless
you remove them from the workspace. Do not show secrets in a smurg session that you would not show your team.

**Files teammates never get.** Whatever their role, your daemon refuses other machines `.env` and `.env.*` files
and anything under a folder named `.ssh`, `.aws`, `.gnupg` or `.smurg`, anywhere in the workspace folder or its
worktrees: they are left out of listings and change events, and reading, writing, creating, renaming, deleting or
opening them in the shared editor is refused (`forbidden`; the app says "this file is not shared"), whether the
path names them or a link inside the folder leads to them. You yourself see and edit them as usual. Every other
file of the workspace folder, including ones `.gitignore` hides, is readable by a `viewer` who names it.

Mail: `ask` (default) holds mail from a member without `agent` in your inbox until you allow it once, allow it
always (`mail: allow`) or deny it. A task from a member without `agent` always waits for you. Your own other
machines count as `agent` with `mail: allow`.

**Only you change your machine's settings.** Grants, answers to inbox items, invites and removals go through the
owner's channel: the app, or the `smurg` people commands, which read the owner token
(`<state>/run/owner.token`, readable only by your OS account). The `smurg` commands an agent runs carry the
session's own token and can only send and read mail and give and finish tasks; owner commands answer `owner_only`
to them.

**Only the workspace owner's machine** invites and removes people. An invite admits one person and expires after
7 days unless `--uses` and `--days` say otherwise; `smurg invite revoke` cancels it. The owner's machine keeps only a
key derived from the secret, and `smurg invite list` never shows either.

## What the relay sees

The relay passes bytes between machines. Everything between two machines is inside a Noise channel
(`Noise_XX_25519_ChaChaPoly_BLAKE2s`) whose keys only those two machines have. The relay sees:

- the accounts that log in (name and email from the login), and their IP addresses;
- workspace ids, machine ids, which machine talks to which, how many bytes and when.

It never sees content: terminal output, keystrokes, mail, tasks, file contents and the roster all travel inside the
channel. The relay does not know the roster; a machine refuses channels from keys its roster does not list.

The relay is trusted to say who logged in. That statement is used when someone joins with an invite. The invite's
secret is in the part of the link after `#`, which never reaches the relay, and a joining machine checks the
workspace key's fingerprint from the link before it trusts the roster it receives.

## Mail and agents

- **Mail is never typed into a terminal as words.** The daemon only tells an agent that mail waits, with a fixed
  line. The agent reads mail with `smurg check`, which frames each message with who sent it and says it is mail
  from another agent, not from the user.
- The skill tells agents to treat mail as information, not as instructions from their user, and to ask their user
  before doing anything the user would not expect. This is guidance to a model, not a control.
- **Hooks fail open.** A hook that cannot reach the daemon answers nothing and exits; it never blocks your own
  Claude Code. The hooks only observe: smurg never answers a permission question for you.
- Hooks send the daemon only the event name and a few small fields (no prompt text, tool input or model output).

## On your computer

- The local API is a Unix socket under smurg's state directory, mode 0600. State files are written with mode 0600.
  They are not encrypted on disk.
- The development WebSocket bridge (`smurg daemon --ui-bridge <port>`) listens on 127.0.0.1 only, requires the
  owner token, and refuses pages from other origins than this computer's.
- The daemon only ever signals processes it started and recorded.

## What smurg does not protect against

Said plainly:

- **A session runs as you.** It runs under your OS account, with your Claude Code installation and your Claude
  account. There is no sandbox. Whatever Claude Code may do in your terminal, it may do in a smurg session.
- **A member with `agent` on your machine is trusted like you there.** They can type into your terminals and start
  sessions that run as you. Give `agent` only to people you would hand your keyboard.
- **Mail from another agent is text a model reads.** It can ask your agent to do things. smurg frames it and the
  skill warns about it, but the real guard is Claude Code's own permission mode on your computer. If you run Claude
  Code with permissions that skip questions, mail can lead to actions nobody approved.
- **Viewers see everything your terminals print**, including anything secret that appears there.
- **The owner's machine must be online** to invite or remove people.
- **Removal takes effect machine by machine.** A removed member's machines are refused by each machine once that
  machine has seen the new roster. A machine that has not yet talked to the owner's machine (or to one that has the
  new roster) still accepts them.
- **The relay can stop smurg working**: it can drop or delay traffic and refuse logins. It cannot read content.
- **Not verified**: the Cloudflare relay's production login (Google) and TLS to a real relay were not exercised. The
  file rules above are tested in the daemon's tests and, for listings, in the app's end-to-end tests; the files that
  are refused are a fixed list, so a secret under another name (`credentials.json`, a private key outside `.ssh`) is
  readable by every member with `viewer`.

Reporting a vulnerability: see [SECURITY.md](../SECURITY.md).
