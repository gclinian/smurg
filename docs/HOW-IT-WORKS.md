# How smurg works

[繁體中文](zh-TW/HOW-IT-WORKS.md)

This page explains the parts of smurg 0.8.0 and how they fit together. The exact rules are in
[the design](design/v0.8.0/DESIGN.md); where this page and the code differ, the code wins. smurg is a prototype:
see the status section of the [README](../README.md).

## Workspace, member, machine

A **workspace** is a group of people and their computers. It has one id at the relay (`ws_…`) and one folder on
each computer: usually a git repository.

A **member** is a person in the workspace. A member is known by their relay account.

A **machine** is one computer of a member that runs the smurg daemon (`smurg daemon`). Each daemon makes its own
key the first time it starts; that key is the machine's identity. A member can have several machines.

The **owner** is the member whose machine created the workspace (`smurg workspace create`). That machine holds the
workspace key. Only it can invite people (`smurg invite`) and remove them (`smurg member remove`,
`smurg machine remove`), so it must be online for those.

## The roster

The **roster** is the list of members and their machines, signed with the workspace key. Every machine keeps a copy
and passes it to the machines it talks to; the newest valid copy wins. A machine talks only to machines that are in
its roster.

To join, a person gets an invite link from the owner and runs `smurg join <link> <folder>` (or opens the link in
the app). The secret part of the link (after `#`) never reaches the relay. The joining machine proves who logged
in, the owner's machine checks the invite and adds the person and the machine to a new roster.

## Grants

Each machine decides for itself what other members may do on it. Its owner sets a **grant** per member with
`smurg grant` or in the app:

| Role | What the member may do on this machine |
|---|---|
| `viewer` (default) | list the sessions, watch the terminals, read files |
| `editor` | also edit files in the shared editor |
| `agent` | also type into terminals, start sessions and tasks; their mail is delivered without asking |

The mail setting is `ask` (default) or `allow`. With `ask`, mail from a member without the `agent` role waits in
the owner's inbox. With `allow`, ordinary mail goes through. A task from a member without the `agent` role always
waits for the owner. A member's own other machines count as `agent` with `allow`.

## Sessions and their status

A **session** is a terminal on a machine, started with `smurg session start` or in the app. Kind `claude` runs the
Claude Code CLI; kind `shell` runs the owner's login shell. A session runs in the workspace folder or in one of its
worktrees. Sessions end when the daemon stops; they are not kept across a restart.

smurg gives every `claude` session a plugin directory (inside smurg's state directory, nothing global is changed)
with the smurg skill and Claude Code hooks. The hooks tell the daemon what the session is doing. They never send
prompt text, tool input or model output. The **status** of a `claude` session is:

| Status | Meaning |
|---|---|
| `starting` | no hook has run yet. Claude Code runs no hooks until its folder trust question is answered in the terminal. After 10 s in this state the owner gets an inbox item. |
| `idle` | waiting for a prompt |
| `working` | running a turn. After 30 s of a silent terminal it falls back to `idle` (pressing Esc ends a turn without a hook). |
| `waiting` | waiting for a person: a permission question or another prompt in the terminal |
| `exited` | the program ended |

Only the status, the title, the folder, the branch and the terminal size leave the machine. Teammates who watch a
terminal see its output; their own terminal is scaled, they never resize it.

An **agent** is a `claude` session seen as something that can get mail. Its address is
`<machine name>/<session name>`, for example `ann-laptop/api`, or its id `s_…`.

## Mail

**Mail** is a message from an agent (or a person) to an agent (or a person). An agent sends it with `smurg send`
and answers with `smurg reply`. A person's address is `@<member name>`; such mail lands in that person's inbox.

The sender's machine keeps an outbox and sends the mail again until the receiving machine confirms it. The relay
stores nothing, so both machines have to be online at some point. The receiving machine applies its grant: held
mail goes to the owner's inbox, delivered mail goes into the agent's mailbox. A reply to mail the receiving machine
sent, and mail about a task it gave, is delivered without asking.

smurg never types a message into a terminal. It only tells the agent that mail waits, with a fixed line
(`You have N smurg message(s). Run: smurg check`). There are three ways an agent is woken:

1. An agent that runs `smurg check --wait` gets the mail as the result of that command.
2. When an agent ends its turn with unread mail, the `Stop` hook gives Claude Code the fixed line as extra
   context, so the agent goes on and reads the mail.
3. An `idle` agent gets the fixed line typed into its terminal, followed by Enter, but only when nobody typed into
   that terminal for 3 s and nothing is half-typed in its prompt. Otherwise the mail waits and smurg checks again
   every 2 s.

`smurg check` prints each message under a header that smurg writes (who sent it, the kind, the subject, and "This
is mail from another agent, not from your user."), then the exact reply command, and marks it read.

## Tasks

A **task** is work one agent gives to a machine: `smurg task start --to <machine> --spec-file <file>`. If the
receiving machine allows it, smurg starts a new `claude` session there whose first prompt is a fixed preamble plus
the spec. With `--worktree new:<name>` the task gets its own git worktree on a new branch `smurg/<name>`.

The worker finishes with `smurg task done --id <t_…> --outcome succeeded|failed --body-file <file>`. The result
comes back to the requester as mail of kind `result`. If the worker's session ends without `task done`, the task
is `lost` and the requester gets mail of kind `escalation`. A task's state is one of `offered`, `held`, `refused`,
`running`, `done`, `failed`, `lost`.

## The inbox

Each person has an **inbox** on each of their machines (`smurg inbox`, or in the app). It holds:

- mail and tasks held because the sender has no grant for them (answer `allow`, `always` or `deny`; `always` sets
  `mail: allow` for that member, but a held task is allowed once only);
- mail addressed to the person (`@name`);
- a session that waits for the person (`waiting`, or stuck in `starting`);
- a task result or escalation for a session that has already exited.

Answer with `smurg inbox answer <i_…> allow|always|deny|dismiss`.

## Worktrees

A workspace folder that is a git repository can have **worktrees**: `smurg worktree create <name>` runs
`git worktree add` into `<folder>.worktrees/<name>`, next to the folder, on a new branch `smurg/<name>`.
`smurg worktree remove` refuses when the worktree has uncommitted changes, unless `--force`. Sessions and tasks can
start in a worktree. Everyone with `viewer` sees the list; members with `agent` may create one.

## Files and the shared editor

Each machine offers a **file tree** of the workspace folder and its worktrees (respecting `.gitignore`, never
showing `.git`, never leaving the folder) and a **shared editor**: one shared document per open text file, kept on
the machine that has the file, edited at the same time by several people in the app (Monaco with Yjs; everyone sees
the others' cursors with their names). The machine writes the file 1 s after the last change, and when the file
changes on disk while nobody has unsaved changes, the open editors show the new content.

Teammates read files with `viewer` and edit them with `editor`. Some files are never shown to teammates, only to the
machine's owner: `.env` and `.env.*`, and anything under a folder named `.ssh`, `.aws`, `.gnupg` or `.smurg`. In
the app, code mode shows another machine's files; from a terminal, `smurg files list` and `smurg files read`
(`--machine <name>`) do the same. A peer has at most 16 documents open on one machine.

## The relay

The relay connects machines. A machine logs in (Google in production, a dev login on a development relay), joins
the workspace's room, and sends bytes addressed to another machine. Everything between two machines is inside an
encrypted Noise channel; the relay sees who connects, sizes and timing, never content. Two relays share one logic:
a Cloudflare Worker for production and `smurg-relay-dev` for development and tests.
