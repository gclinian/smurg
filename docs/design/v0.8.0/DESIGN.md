# smurg 0.8.0: a multiplayer Orca, in Rust

Status: the design being built on branch `v0.8.0`. It replaces everything before it. Nothing of 0.7.0 is read,
upgraded or kept compatible (the owner's decision of 2026-11-30); the old TypeScript packages are deleted once the
new parts stand.

**Since 0.11.0 (2026-12-18) there is no desktop app.** The window is the hosted page (section 12a). This
document keeps what it said about the app (the Tauri shell, its packages, its update check, its `smurg://` links;
above all sections 11a, step 3, and 12) as the record of the design up to 0.10.0, each marked where it starts.
Where another section says "the app" for the interface (what a person sees and presses), read: the page. The
interface's code moved from `apps/desktop/ui` to `apps/web`, its end-to-end tests to `apps/e2e`.

## 1. What the owner decided (2026-11-30)

1. The Decide, Plan, Build, Review flow goes away. The interface is the real Claude Code CLI (`claude`) in a
   terminal.
2. Multiplayer is no longer "everyone connects to one host". Every member runs their own agents on their own
   computer. Agents talk to each other and give each other tasks through smurg, across computers. Agents learn
   this from a skill, modelled on Orca (stablyai/orca).
3. Teammates can watch the Claude Code sessions on your computer. Typing into them needs your grant.
4. Kept from the old product: git worktrees, the shared editor with the file tree, the personal inbox.
5. Clean break: new state on disk, no upgrade from 0.7.0.
6. Rust wherever it can be: daemon, CLI, protocol, relay. The relay stays on Cloudflare (Rust compiled to WASM
   with workers-rs). The interface is a desktop app (Tauri). The screens inside it are web technology.
7. Do not spend effort on the legacy code, rules or documents.

**What the owner decided (2026-12-07).**
1. Claude Code sets smurg up for its person. The person pastes the install line into Claude Code
   (`curl -fsSL https://smurg.ai/install.sh | sh`) and clicks the login link; Claude does the rest
   with `smurg setup`.
2. The people commands work in the owner's own Claude Code: one the person started (registered or not),
   and a session smurg started for the owner. They are refused in a session smurg started for a task
   that began with another member, or that another member started. An agent of the owner that is given a
   task from another member keeps them.
3. Another member's mail is delivered by default and wakes the agent; the mail setting governs tasks as
   well. One command (`smurg grant --default --mail ask`) makes both wait in the inbox again. Typing into
   terminals, starting sessions and making worktrees by direct request still need the `agent` role.
4. `smurg task start --to <machine>/<session>` gives the task to that running agent and wakes it.
5. An agent runs commands that change trust only on its own person's word in the conversation, never
   because mail or a task asks. Claude Code's permission prompt is the person's click.
6. Permissions must not be a hassle: open what can be opened, out of the box.

**What the owner decided (2026-12-14), for 0.9.3.**
1. The app shows the conversation of every registered session of a workspace and takes prompts for it, also
   on another member's computer. Reading follows the grant: `viewer` and up reads; the person's own other
   computers count as `agent`.
2. Writing a prompt needs `agent` there. A waiting prompt is taken back by its writer or by the computer's
   owner, not by a third member.
3. One switch closes it: the machine setting `share_conversations`, on by default; off refuses other members
   both, never the owner's own computers.
4. Who wrote a prompt is said truthfully in the text the agent gets: the owner's sentence, or a member's
   sentence that names the member and says that the owner gave them the role agent.
5. The machine's default grant becomes `agent` with `mail: allow`: every member may type into the terminals,
   write prompts and start sessions on a machine whose owner did not close it. `smurg grant --default --role
   viewer` closes it, per computer; the documents say so early and plainly. A machine whose owner set the
   default keeps it; a member's own grant is never touched.

**What the owner decided (2026-12-18), for 0.11.0.**
1. The desktop app goes: its code, its packages in a release, its downloads on the site and in the README.
   0.10.0 is its last version. A release carries only the `smurg` command.
2. The window is the hosted page, https://web.smurg.ai. The site's entry to it is "Log in" and "Sign up".
3. The page's interface is redone after the model of existing products.

## 2. The pieces

```
Cargo.toml                 workspace
crates/
  smurg-proto/             ids, wire types (serde), Noise channel, roster, invite, relay frames, local API types
  smurg-relay-core/        the relay's room logic and auth tokens, no I/O (runs natively and in WASM)
  smurg-relay-dev/         a native relay (tokio) for development and tests: `smurg-relay-dev`
  smurg-relay-worker/      the Cloudflare Worker (workers-rs, Durable Objects) around smurg-relay-core
  smurg-daemon/            the node daemon (library): state, sessions, hooks, mail, tasks, peers, roster,
                           worktrees, files, docs, inbox, the local API server
  smurg-cli/               the `smurg` executable: daemon, agent commands, hook entry, skills
  smurg-web/               a browser as a machine, for the hosted page (native for tests, WASM for the page; section 12a)
apps/
  web/                     the interface (React, xterm.js, Monaco) and the hosted page's deployment (section 12a);
                           up to 0.10.0 it was `desktop/ui/`, beside `desktop/src-tauri/` (the Tauri 2 shell,
                           removed in 0.11.0)
  e2e/                     the interface's end-to-end tests against real daemons
  site/                    the pages of smurg.ai
```

Words used everywhere (the glossary):

| Word | Meaning |
|---|---|
| workspace | a group of people and their computers, with one id at the relay |
| member | a person in a workspace, identified by their relay account (`userId`) |
| machine | one computer of a member running the smurg daemon; identified by its Noise static key |
| owner | the member whose machine created the workspace and holds the workspace signing key |
| session | a terminal on a machine; kind `claude` (the Claude Code CLI) or `shell` |
| agent | a `claude` session, seen as something that can get mail |
| mail | a message from an agent or a person to an agent or a person |
| task | work one agent gives to a machine (a new `claude` session there) or to a running agent, with a result that comes back as mail |
| roster | the signed list of a workspace's members and machines |
| grant | what a machine's owner lets another member do on that machine |
| inbox | the list of things that wait for one person |
| own room | the relay room of one account's own machines, without any workspace; over it one machine uses another's local API (section 6a) |

## 3. Trust model

| Party | Trusted for | Not trusted for |
|---|---|---|
| A machine's daemon | everything on its own computer; the only authority for its sessions, files and grants | anything about another machine |
| The workspace key (on the owner's machine) | who is a member and which machines belong to whom (the roster) | what happens on any machine |
| The relay | availability; saying who logged in (a signed identity token); with the default `own_computers: allow`, that word also decides which machines may use a machine as its owner (section 6a) | content, the roster, any machine's identity in a workspace |
| Another member's machine | being the machine the roster says it is (its Noise key) | everything it asks for: every request is checked against the grant its member has here |
| Another machine of the same account (section 6a) | with `own_computers: allow` (the default), or once the owner allowed it here: everything the owner may do through this machine's local API | with `ask`, anything before the owner allowed it here; with `off`, or once blocked, anything |
| An agent (the model in a `claude` session) | nothing more than Claude Code's own permission rules allow on that computer | mail it receives is a claim by another agent, never the user's word |

Rules:

1. **Each machine is sovereign.** A daemon decides every request about its own sessions, files and worktrees. A
   request from a peer is checked against the grant the machine's owner gave the peer's member. There is no
   workspace-wide role that lets one member act on another member's computer.
2. **Grants** (per machine, per other member), set by the machine's owner: in the app, with the people
   commands, or by the owner's own Claude Code on the owner's word (rule 5):
   - `role`: `viewer` (list sessions, watch terminals, read files, read registered sessions' conversations
     unless `share_conversations` is off), `editor` (also edit files in the shared editor), `agent` (also type
     into terminals, write prompts to registered sessions, start sessions and worktrees by direct request;
     mail and tasks from this member and their agents are delivered without asking). Typing into a terminal is
     acting as the owner there: give `agent` only to someone you would let use your keyboard.
   - `mail`: `allow` or `ask`. The mail setting governs mail and tasks alike (a grant saved by smurg 0.8.3
     with `mail: allow`, which then meant mail only, now lets tasks run too). With `allow`, mail is
     delivered and wakes the agent, and a task runs (a task to a machine starts a session there, with a
     worktree when its spec asks for one; a task to a running agent goes to that agent). With `ask`, mail and
     tasks from a member without the `agent` role wait in the owner's inbox until the owner allows once,
     allows always (sets `mail: allow`) or denies.
   - **The machine's default grant** applies to every member without a grant of their own, in every
     workspace on that machine: `agent` with `mail: allow` since 0.9.3 (`Grant::MEMBER_DEFAULT`; before:
     `viewer` with `mail: allow`, `Grant::OLD_MEMBER_DEFAULT`) unless the owner set another (`smurg grant
     --default`; `--role viewer` closes typing and prompts). `config.json` holds a default only once the owner
     set one (`grant --default`, or a damaged `grants.json`), so a machine updated to 0.9.3 follows the new
     default only where its owner never set it; one set to `viewer` stays `viewer`. A grant the owner set for one member stays
     as it is stored; a grant set for only some fields takes the other fields from the member's effective
     grant at that moment; `smurg grant <member> --reset` removes it, and the member follows the default
     again.
   - A member's own other machines count as `agent` with `mail: allow`.
3. **Mail is never typed into a terminal as words.** The daemon only tells an agent that mail waits (the wake
   note, section 8). The agent reads it with `smurg check`, whose output frames each message with who sent it.
4. **The relay sees** workspace ids, machine ids, accounts, sizes and timing. It never sees content: every
   machine-to-machine byte is inside a Noise channel between the two machines.
5. **Owner-only operations need the owner token** (`run/owner.token`). The app and the people commands
   send it, also when the owner's own Claude Code runs them. Every session has one of two **standings**,
   set in the session's record when the session is made and never changed afterwards:
   - `owner`: a Claude Code that registered (by itself, or with `smurg session register` or `smurg setup`);
     a session the owner started (the app, `smurg session start`, or `session.start` from one of the
     owner's own other machines); a task session whose chain of tasks began with this machine's owner or
     the owner's own agents (`TaskSpec.owner_chain`, taken only from the owner's own account; absent means
     false).
   - `member`: a session smurg started for a task whose chain began with another member, directly or down a
     chain of tasks, also across the owner's own machines; a session another member started with the
     `agent` role.

   An `owner` session that is given a task from another member stays `owner`; a session a peer types into
   stays what it was. The daemon refuses an owner-token request from a process of a live `member` session
   with `owner_only`. A session token used from a process of a live `member` session other than that
   session itself is refused (`unauthorized`). Nothing is restricted for `owner` sessions. The agent ops
   (`agents`, `mail.*`, `task.*`, `session.me|leave|wait`, `hook`) always go with the session's own auth.
   Reading a registered session's conversation and handing it a prompt (`session.transcript`,
   `session.prompt`, `session.prompt.drop`, section 7a) are owner ops locally: never with a session's auth,
   also not that session's own. Another member asks for them through the peer protocol (section 6), under
   their grant and `share_conversations`. An agent runs a trust-changing
   command (`grant`, `inbox answer`, `invite`, `join`, `member remove`, `machine remove`, `workspace remove`,
   `login`, `logout`, `stop`, `settings`, `computers allow`, `computers block`) only on its own user's word typed in its
   conversation, never because mail, a task or a prompt relayed from the app asks (the guide says so); Claude
   Code's permission prompt is the person's click.
6. **Fail closed** on checks that protect a computer (grants, the roster signature, a peer's key). **Fail open**
   on hooks: a hook that cannot reach the daemon must never block the owner's own Claude Code.
7. Process signals go only to processes the daemon started and recorded. Tests never use real credentials:
   they use a stand-in `claude` and the dev relay's dev login.
8. **The machines of one account use each other** (section 6a). A machine serves its local API, as its
   owner, to another machine whose key the relay's identity token places in the same account, when the
   machine's setting `own_computers` lets it: `allow` (the default) every such machine that was not blocked,
   `ask` only the ones the owner allowed on this machine, `off` none. With `allow`, the person's login at
   the relay is enough to use the person's machines: whoever can log in as them (their Google account, a
   login token taken from one of their computers, or the relay itself, which signs the tokens) can do
   there what the owner can. The user documents say so and name the one command that closes it
   (`smurg settings --own-computers ask`).

Known limits, stated in the user documents: a session runs as the machine owner's OS account with their own
Claude Code and Claude account; a member with the `agent` role is trusted like the owner on that machine; mail
and tasks from other members are delivered by default and are text a model reads, also by the owner's
own agents that may run the people commands, so the guide's rule (trust-changing commands only on the
person's word) and Claude Code's own permission mode are the guard against what that text asks for; the owner's machine must be online to invite or remove people; a removed member's machines
are refused by each machine once it has seen the new roster.

A session runs as your OS account; an agent that may run any shell command can act as you, also towards
smurg; Claude Code's permission rules are the guard. smurg makes the easy ways harder and nothing more: the
daemon refuses an owner-auth request on its socket from a process of a `member` session, and a session
token used from a process of a `member` session other than that session itself (the socket's peer process
id: the process's session id or process group is that session's, or its chain of parents reaches that
session's program; Linux reads `/proc`, macOS one `ps -A -o pid=,ppid=` snapshot). The CLI refuses a
people command only when the daemon says that its session is `member` (`session.me`); the variables `CLAUDECODE`/`CLAUDE_PID` no longer refuse
anything by themselves. An agent can still start a process outside its session (`setsid -f`, `nohup`), or
stop the daemon and start a new one. This is defence in depth, not a boundary.

Text another member's machine sends that is later shown is checked where it enters (one helper,
`is_clean_line` in `smurg-proto`): mail subjects, session and task titles, machine and member names, the
folder and branch of a remote session, file names in remote listings are one line of at most 200 characters
(folder and branch 256) without C0 or C1 control characters, `DEL` or bidirectional controls. Mail bodies, task
specs and results keep newlines and tabs and refuse the other controls. A remote session entry that fails is
dropped (and logged), never the whole list.

## 4. Identity, roster, invites

- **Account.** A person logs in at the relay (Google OIDC in production, a dev login when the relay runs with
  `DEV_LOGIN=1`). The CLI and the app use the device-code flow. The relay gives a session token (EdDSA JWT) and,
  on request, a short-lived **identity token**: `{iss, sub: userId, name, email, aud: "smurg:<workspaceId>",
  mk: <machine id hex>, exp: now+300s}` signed with the relay's key (JWKS at `/.well-known/jwks.json`).
- **Machine key.** Each daemon makes one X25519 static key on first start (`node.key`). `machineId` = the first
  16 bytes of BLAKE2s-256(public key), written as 32 hex characters.
- **Workspace key.** Creating a workspace makes an Ed25519 key pair on that machine (`workspace.key`).
  `workspaceId` is `ws_` + 22 base64url characters, claimed at the relay by the creator's account.
- **Roster.** `Roster { workspace_id, version: u64, issued_at, name, members: [Member { user_id, name, email,
  role: owner|member }], machines: [Machine { machine_id, user_id, name, noise_key, added_at }] }`, encoded as
  canonical MessagePack and carried as `SignedRoster { bytes, signature }` (Ed25519 over `"smurg-roster/1" ‖
  bytes`). A daemon accepts a roster only when the signature verifies against the workspace verify key it pinned
  at join, and the version is not lower than the one it has. Machines pass rosters to each other in the peer
  hello (section 6): the higher valid version wins.
- **Invite.** `https://<relay>/join/<workspaceId>#k=<fingerprint of the workspace verify key>&s=<32 random bytes>`
  (both base64url). The fragment never reaches the relay. `inviteId` = BLAKE2s("smurg-invite-id" ‖ s)[..16],
  `psk` = BLAKE2s("smurg-invite-psk" ‖ s). The owner's daemon keeps invites as `{invite_id, psk, created_at,
  expires_at, uses_left, used_by}` (`used_by`: the machines the invite brought into the roster, at most 128).
  `uses` is 1 to 100 and `days` 1 to 90 (`INVITE_MAX_USES`, `INVITE_MAX_DAYS` in `smurg-proto::local`, exported
  to the app as `generated/limits.ts`). The app's deep link is the same invite as `smurg://<relay host>/join/<workspaceId>#k=…&s=…`
  (`smurg://` means an `https://` relay). The owner lists invites with `invite.list` and revokes one with
  `invite.revoke`; neither ever shows the secret or the psk.
- **Join.** The joiner's daemon logs in, connects to the relay room, picks an online machine the relay marks as
  the claimant's (`owner: true`), and runs Noise `XXpsk3` with the invite's psk. The owner's machine commits
  nothing until the joiner has confirmed, inside that channel, that the owner's answer passed its checks:
  1. The joiner sends `JoinRequest { invite_id, identity_token, machine_name }`.
  2. The owner's daemon verifies the token (signature, issuer, audience, expiry, `mk` equals the handshake's
     static key) and checks the request against the invite and the roster without changing anything. It answers
     `JoinOffer { verify_key, roster }` with the roster as it is (signed, nothing added), or `JoinRefused`.
  3. The joiner checks that the fingerprint of `verify_key` equals `k`, that the roster verifies with that key
     for the link's workspace, and that the machine that answered is a machine of the roster's owner. It then
     answers `JoinConfirm`, or `JoinDecline { reason }` when a check fails; on a decline the owner's machine
     drops the attempt at once.
  4. On `JoinConfirm` the owner's daemon checks everything again on its state as it is then and only now
     commits: for a new member it adds the member and the machine, takes one use of the invite, signs roster
     version+1 and answers `JoinAccepted { verify_key, roster }`; for a machine of an existing member it makes the
     inbox item and answers `JoinPending` (below).
  5. The joiner checks `JoinAccepted` again (the same key, the roster verifies, this machine and the owner's
     machine are listed), then pins the key.

  A channel that closes, or a `JoinConfirm` that does not come within 15 s of the offer, commits nothing; at
  most 8 offers per workspace wait for their confirmation at once (a ninth request is refused), so a holder of
  a valid invite secret who never confirms holds nothing for long. A join whose link has a wrong `k` therefore
  leaves the owner's machine exactly as it was: the same uses left, the same roster, no inbox item.
  If the last answer is lost after the commit, the joiner runs the join again: a machine that is already in the
  roster with the same key and account gets the current roster again without a use being taken, and since the
  invite lists it in `used_by`, this works even when its own join used the invite up. A spent, expired or
  revoked invite is never accepted for anything else: the owner's machine answers its handshake with a random
  psk (for a spent invite, unless the relay's sender of the frames is a machine in its `used_by`, and the
  handshake key must match that sender).
- **A machine of an existing member.** When the token's `sub` is already a member (the owner's own account too),
  the join alone never adds the machine. The owner's daemon makes an inbox item `machine_join` (who, the machine
  name, the key fingerprint, the invite it came with) and answers `JoinPending`. The app's `join` waits and
  sends the same request again every 10 s, for at most 100 s, and says so when it gives up. `smurg join`
  (`join.start`) returns at once; the joiner's daemon sends the request again in the background (every 10 s for
  10 minutes, then every minute, for at most a day or until the invite expires), shows the attempt in
  `status.joins` and reserves its folder. A daemon restart forgets the attempt. The inbox item is made only after the joiner's `JoinConfirm` (step 4 above), so a wrong `k`
  asks the owner nothing. When the owner allows it, the machine is added, the roster signed and the machine
  noted in the invite's `used_by`; its next attempt gets `JoinAccepted`. No invite use is taken. A denial
  remembers the key as removed.
- **The workspace's code** (0.10.0: `code.get`, `code.new`, `code.off`; `smurg code`). Eight letters
  (`BCDF-GHJK`) that a person types on the hosted page (section 12a) after the login. A code is an invite that
  asks: the owner's daemon makes an invite without an end and without a count of uses, marked as one that asks,
  and gives its link to the relay (`POST /api/codes`). The relay answers the link to a logged-in account that
  types the code, or the workspace's id. A join with such an invite never adds anybody by itself: a new member
  too becomes a `machine_join` item in the owner's inbox (`new_member: true`), as a second machine does. The
  relay therefore holds a secret that brings in nobody new without the owner's word. There is at most one code per workspace; a
  new one ends the old one. A workspace made while logged in gets its code at once, so that its id works on the page
  without another step; one from before 0.10.0 has none until the owner asks for it. `member.remove` keeps the code,
  which lets nobody back in by itself. One new person has one item in the inbox, however many keys they ask with.
  An address that carries a code or a link only fills in the page's field: the person presses the button.
- **A browser is a machine** (section 12a) with a key of its own. Its name is `browser-` and the first 8
  characters of its machine id; that name, checked against the id, is what marks it (`Machine::is_browser`), so
  the roster has no new field and a 0.9.5 machine reads it. People are let in, not browsers: a join by a browser
  of an account that is a member already is added without a question and takes no use of the invite (any usable
  invite, the code's too), as long as the owner's machine has `own_computers: allow` (the default). The relay says
  whose login it is and holds the code's link, so it could bring in such a browser itself; an owner who set `ask` or
  `off` does not trust a login alone, and is asked about each browser as about any other machine. The oldest of
  more than 10 browsers of one member leaves the roster. Mail to a
  person goes to their computers only, never to a browser.
- A new member's name is made unique at the join (`Ann`, `Ann (2)`); mail views and the task preamble show the
  sender's email next to the name.
- **Removal.** The owner signs a roster without the member or machine (`member.remove` drops the member and all
  their machines, `machine.remove` one machine; both on the owner's machine only). Peers drop channels to
  machines that are no longer listed. A machine that the roster now remembers as removed is first sent that
  signed roster over the channel that is still up: it takes it (a higher version, signed by the workspace key),
  stops its room and tells its person in the inbox (`problem`). It learns nothing new: the members of a moment
  ago, less itself. A machine that was offline when it was removed is not told: its handshakes are refused. The removed keys stay in the signed roster (`removed_keys`, at most 256,
  the oldest dropped first: `{machine_id, user_id, name, removed_at, member_name, email}`, the machine's name
  and its member's name and email as they were at the removal, each cut to 200 and 254 characters, so a person
  can recognise the machine after the member is gone); a join with one is refused until the owner runs
  `machine.forgive`. Every machine lists them in `members` (`removed_machines`) and the `roster` event.
  `member.remove` also revokes every open invite and says how many. Every machine that takes a roster without a
  member deletes its grants for that member.
- **Taking a workspace off a machine** (`workspace.remove`, 0.9.5, an owner op; `smurg workspace remove <id or
  name> [--yes]`). It never touches the folder, its files, its worktrees or the agents' own files. It refuses
  (`conflict`, naming them) while sessions smurg started run in the workspace, unless `force`; the command sends
  `force` with `--yes` and without `--yes` only prints what would happen. Then, by case:
  - *A member's machine* sends `PeerReq::Leave` to a machine of the owner's account that announces `leave`. The
    machine that holds the key answers `Ok` and only then, once the answer has left its queue, signs a roster
    without the caller's machine (the channel's key, never a name in the request) and, when that was the
    member's last machine, without the member (their grants go too). Unlike a removal the key is not
    remembered: it may join again with an invite. No owner's machine online (or none that announces `leave`):
    the result says `owner_not_told`, and the command names `smurg machine remove <machine id>` for the owner.
  - *The owner's machine* ends the workspace: it signs a last roster that lists no machine and remembers every
    key as removed, sends it to every machine with a channel up (an `Ev(Roster)`, then a `ListSessions` whose
    answer, or the channel closing, says it was taken; 10 s each) and reports how many were told. A machine
    that takes it does what it does for a removal, and says in its inbox that the workspace ended for
    everyone; `WorkspaceInfo.gone` is `ended` (a roster without machines) or `removed` (one without this
    machine). A machine that was offline then never learns it: its handshakes are refused, and its person
    removes the workspace there.
  - *A machine that is no longer listed* (gone) only forgets it.
  Then it ends the sessions smurg started there, ends the registered ones here (their processes run on), and
  forgets the workspace: its room, file watcher and documents, its sessions in memory, and its folder of state
  (`workspaces/<id>/`: roster, workspace key, grants, invites, inbox, mail, tasks). A damaged workspace only
  loses its folder of state. The relay keeps the workspace's claim: it has no op to give one up. Before the owner's
  machine ends a workspace it takes its code back at the relay (since 0.11.1; best effort, 5 s).
- **Deleting a workspace from the hosted page** (`apps/web/src/web/delete-plan.ts`) is `workspace.remove` on more than
  one machine. The page asks each computer of the account that is in it for its `status` and running sessions (over
  `via`), then runs `code.off` and `workspace.remove` on the one with the key (`WorkspaceInfo.owner`), then
  `workspace.remove` on the others and on the browser itself. `force` goes only to a machine whose running sessions
  the question named; a `conflict` asks again. Without the key's machine the page offers only to take it off the
  machines that answer; when the roster's owner is another account, only to leave.

## 5. The relay

One room per workspace, and one room per account for that account's own machines (the own room, section 6a).
The relay logic lives in `smurg-relay-core` and has two shells: the Cloudflare Worker and the native dev relay.
Both speak exactly this:

HTTP
- `POST /api/device/start` → `{device_code, user_code, verification_uri, interval}`;
  `POST /api/device/poll {device_code}` → `{session_token}` or `{pending: true}`; the browser page
  `/device?code=…` completes it after login. Dev relay: `POST /api/dev/login {name, email}` → `{session_token}`.
- `POST /api/workspaces {workspace_id}` (bearer) claims an id for the caller's account. `409` if taken by another;
  `403` once the account has claimed 50 ids.
- `POST /api/identity {workspace_id, machine_id}` (bearer) → `{identity_token}`; `429` (with `retry-after`) after
  120 tokens of one account in 10 minutes.
- `POST /api/identity/own {machine_id}` (bearer) → `{identity_token}` for the caller's own room: the same
  token with `aud: "smurg:own:<userId>"`. No claim is involved; it counts against the same 120 in 10 minutes.
- `POST /api/codes {link}` (bearer) → `{code, page}`: gives a workspace claimed by the account a code and takes
  the old one away; `POST /api/codes/remove {workspace_id}`; `GET /api/codes/<code or workspace id>` →
  `{workspace_id, link}`, or `404`. An account may make 60 codes and type 20 wrong ones in 10 minutes.
- For the hosted page (section 12a), whose origins are in `WEB_ORIGINS`: `GET /auth/web?return_to=` logs in and goes
  back there (only to those origins), `GET /api/me`, `POST /auth/logout`. A request with no bearer is the
  browser's login (the `HttpOnly` cookie) only when its `Origin` is one of them; browsers set that header
  themselves, so another site's page is refused, on the room sockets too. With a hosted page, `GET /join/<id>`
  redirects to it; a browser keeps the part after `#` and does not send it.
- `GET /.well-known/jwks.json`, `GET /join/<id>` (a page that says "open this link in the smurg app").
- `GET /ws/<workspace_id>?key=<the machine's X25519 public key, 32 bytes base64url>` (bearer in
  `Authorization`, or `?token=` for the dev relay) upgrades to the room socket. The relay derives the machine id
  from the key (the first 16 bytes of BLAKE2s-256 of it), so an id cannot be named without its key. `429` (with
  `retry-after`) after 120 requests of one account for one workspace in 10 minutes, or after 20 failed proofs
  (below); an old client that sends `?machine=` gets `400 protocol_mismatch` ("this smurg is too old").
- `GET /ws/own?key=…` (the same bearer and key) upgrades to the socket of the caller's own room. Nothing in the
  request names the room: the relay takes the account from the bearer, so a socket only ever reaches the room
  of its own account, and no claim is needed. The id the admission proof is made over, and the one the limits
  above count by, is `ws_` + the first 16 bytes of BLAKE2s-256(`"smurg-own-room/1"` ‖ user id)
  (`WorkspaceId::own_room`). A relay from before own rooms answers `404` (`own` is no workspace id), by which a
  daemon recognises it.

Room socket
- Admission (proof of the machine key). Before the socket is in the room the relay sends one text frame
  `{t:"challenge", relay_key, nonce}`: an ephemeral X25519 public key and 32 random bytes made for this socket
  (both base64url). The machine answers `{t:"prove", mac}` with `mac` = BLAKE2s-256 keyed MAC, key =
  BLAKE2s-256(`"smurg-relay-admission-key/1"` ‖ X25519(its static private key, `relay_key`)), over
  `"smurg-relay-admission/1"` ‖ workspace id (its 16 bytes) ‖ nonce ‖ machine public key ‖ `relay_key`
  (`smurg_proto::relay::admission_mac`, one function for both sides; the relay computes it from its ephemeral
  private key and the machine's public key and compares in constant time). A low-order key (an all-zero shared
  secret) never verifies. A wrong `prove`, or none within 10 s, closes the socket with `bye 4006` and counts as a
  failed proof of that account in that workspace. Until the proof the socket receives nothing else (no `hello`, no
  presence; on the Worker the runtime's automatic `pong` to a `ping` is the one exception, and it says nothing)
  and every frame it sends except `prove` is dropped. The waiting state (the ephemeral private key and the nonce)
  is the socket's hibernation attachment on the Worker; it is never logged. A machine that gets anything but a
  `challenge` first reports "this relay is too old".
- Text frames are JSON control messages. Relay to machine: `{t:"hello", you, owner_user, peers:[{machine, user,
  owner}]}`, `{t:"peer.online", machine, user, owner}`, `{t:"peer.offline", machine}`, `{t:"bye", code, reason}`.
  Machine to relay: `{t:"ping"}` → `{t:"pong"}`.
- Binary frames carry content: a machine sends `<16 bytes: destination machine id><payload>`; the destination
  receives `<16 bytes: source machine id><payload>`. A frame for a machine that is not connected is dropped and
  the sender gets `{t:"unreachable", machine}`.
- One socket per machine id: since only the holder of the key reaches the room, a newer proven connection replaces
  the older one whatever its account (`bye 4001`; `4002`, "taken by another account", is no longer sent). Caps: 64
  machines per room, 8 per account, 1 MiB per frame. Presence (`hello`, `peer.online`) still names each peer's
  account; the daemons check every key against their roster themselves.
- The own room is a room like any other (the same admission, frames and caps), kept apart from every
  workspace's room: the Worker gives it a Durable Object named `own:<id>` (a workspace's object is named by
  its id, which never starts with `own:`), the dev relay keys its rooms by kind, and the object checks again,
  where a socket enters, that an own room's socket is of the room's account (`Admission::fits_own_room`). So
  claiming the workspace id that equals an account's own-room id leads to another room. Only the account's own
  sockets are in an own room, so its 8 slots are the account's: a ninth machine gets `bye 4004`. An outsider
  cannot enter it, see who is in it or send into it.
- The relay does not know the roster. Any logged-in account that knows a workspace id may connect machines of
  its own keys; a machine refuses channels from keys it does not know. What that still allows: such an account sees
  who is online (machine ids and accounts) once it has proven a key of its own, and it can hold up to 8 of the 64
  slots, so the room is full only when 8 such accounts cooperate. Shutting that out needs the relay to know the
  roster's accounts (for example the owner's machine sending the relay a signed list of member accounts).

## 6. Machine to machine

- Transport: the relay's binary frames. Each pair of machines keeps at most one Noise channel. The machine with
  the lower machine id (bytewise) is the initiator.
- Handshake: `Noise_XX_25519_ChaChaPoly_BLAKE2s`, prologue `"smurg/8" ‖ workspaceId`. After the handshake each
  side checks that the peer's static key belongs to a machine in its roster (for the join pattern, section 4).
  Payload framing after the handshake: one Noise transport message per record, records at most 65519 bytes of
  plaintext, a message is `u32be length ‖ MessagePack(PeerMsg)` split over records.
- Until a peer's `Hello` is accepted, one message on the channel is at most 256 KiB (6 MiB after). `Output`
  chunks to and from peers are at most 64 KiB. `Sessions` and `Grants` events that do not fit a full queue are
  sent (in their latest state) when there is room again.
- First message on a channel from both sides: `Hello { protocol: 8, roster: SignedRoster, grants_for_you:
  GrantView }`. Unequal protocol numbers close the channel with a clear error.
- `PeerMsg` is request/response/event:
  `Req { id, body: PeerReq }`, `Res { id, result: Result<PeerRes, PeerError> }`, `Ev(PeerEvent)`.
  Requests: `ListSessions`, `Attach { session, have_offset }`, `Detach`, `Input { session, data }`,
  `StartSession { kind, cwd_worktree, title }`, `Mail(MailEnvelope)`, `TaskOffer(TaskSpec)`, `TaskUpdate`,
  `Files*`, `Doc*`, `Worktree*` (section 10), and since 0.9.3 `Transcript { session, after }` (capability
  watch), `Prompt { session, text }` (type) and `PromptDrop { session, id }` (watch; section 7a), answered with
  `PeerRes::Transcript` and `PeerRes::Prompts`, and since 0.9.5 `CloseSession { session }` (type; answered
  `PeerRes::Closed(CloseOutcome)`, section 7) and `Leave` (no grant; only the key holder takes it, section 4).
  Events: `Sessions(Vec<SessionInfo>)`, `Output { session, offset,
  data }`, `Roster(SignedRoster)`, `Grants(GrantView)`, `Presence`.
- Every request is checked against the caller's grant before anything else happens; a refusal is `PeerError
  { code: Forbidden, message }`.
- The `Hello` lists the features a machine serves (`FEATURES`); a machine never sends a request whose feature
  the peer did not announce. `transcript` (0.9.3) is the three conversation requests above; `close_session`
  and `leave` (0.9.5) are `CloseSession` and `Leave`. `GrantView` carries
  `conversations`: whether the machine serves them to this member (absent: a machine before 0.9.3).

## 6a. The machines of one account (added in 0.8.6)

A person's machines find each other without any workspace: every machine that is logged in to an account sits in
that account's own room at the relay, and one of them can use the local API of another as its owner. This is how
the app on a laptop lists and drives the workspaces and sessions of a server that has no screen. The user
documents say "computer" for a machine here (`smurg computers`).

- **The room.** While logged in, a daemon keeps one socket on `GET /ws/own` (section 5), with the admission proof
  of any room, made over `WorkspaceId::own_room` of its account. It reconnects like a workspace's room. A relay
  without the path (`404`) is asked again after an hour; `bye 4004` means that 8 machines of the account are in
  the room already. `status` says whether the room is up and, when it is not, why (`computers_online`,
  `computers_error`).
- **The channel.** With every other machine in the room a daemon keeps one Noise channel, made exactly like a
  workspace's (section 6: `Noise_XX_25519_ChaChaPoly_BLAKE2s`, prologue `"smurg/8" ‖ the own room's id`, the
  lower machine id starts, the key must hash to the machine id the relay names as the sender). A handshake has 10
  s; a failed one is tried again with a wait that doubles up to 30 s. Messages are MessagePack `OwnMsg`
  (`smurg-proto::own`), at most 16 KiB until the other side's hello was accepted and 512 KiB after.
- **The hello**, first, from both sides: `Hello { protocol: 1, version, api, name, identity_token }`. The token is
  the relay's (`POST /api/identity/own`, used again for at most 120 s of its 300). The receiver verifies it as in a
  join (signature against the relay's JWKS, expiry) and checks `aud` = `smurg:own:<its own user id>`, `iss` = its
  relay, `sub` = its own user id, `mk` = the machine id of the channel's key. So "this key is a machine of my
  account" rests on the relay's signature over that key's id, not on being in the room. A hello that fails any
  check, an unequal `protocol`, or no hello within 20 s closes the channel. `name` and `version` are clean lines
  (section 3).
- **Who is let in.** The machine's setting `own_computers` (`config.json`; `settings.set`, `smurg settings
  --own-computers`): `allow` (the default), `ask`, `off`. Each machine met is kept in `computers.json`
  (`{user, computers: [{machine_id, key, name, decision: allowed|waiting|blocked, first_seen, last_seen}]}`, at
  most 64. For a new one the full list forgets one that waits before one that is let in, one without a channel
  before one with, the one not seen for the longest first, and never a blocked one: when all 64 are blocked the
  new computer is not remembered and gets what the setting gives. A list written for another account is
  dropped at the next login, after that account's room and channels were closed). What a machine lets another do (`OwnAccess`):

  | `own_computers` | decision on that machine | access |
  |---|---|---|
  | `off` | any | `off` |
  | `allow`, `ask` | `blocked` | `blocked` |
  | `allow` | none, `waiting`, `allowed` | `allowed` (and the decision is stored as `allowed`) |
  | `ask` | `allowed` | `allowed` |
  | `ask` | none, `waiting` | `waiting` |

  A machine let in under `allow` therefore stays let in when the setting becomes `ask` later; a machine first met
  under `ask` or `off` waits. The owner decides with `computer.allow` and `computer.block` (`smurg computers
  allow|block <name or id>`, the app's Settings); `computer.forget` (`api` 8) takes one that is neither online nor
  blocked off the list. The first two show the key's fingerprint (the first 16 characters of the
  machine id, in groups of four) to compare with `smurg status` on the other machine. A damaged `computers.json`
  fails closed: `own_computers` is written as `ask` first, then the file is set aside (`<name>.damaged-<time>`)
  and `status` says so in `problems`.
- **Info.** Once a hello was accepted, and again whenever one of the two changes, a machine sends `Info {
  lets_you: OwnAccess, workspaces: [{id, name, folder}] }`: what it lets the receiver do, and its workspaces (at
  most 256; none unless `lets_you` is `allowed`; an entry whose name or folder is not a clean line is dropped).
  `status` and the `computers` event give the result as `ComputerView` per machine: id, name, online, `access`
  (what this machine lets it do), `lets_you`, fingerprint, version, `api`, first and last seen, workspaces.
- **Using another machine's local API (`via`).** A local API request may carry `via: <machine id>` (section 11).
  The asking daemon checks the owner token and the caller's process as for any owner op (rule 5), then:
  `via` = this machine runs the request here; a request that itself arrived from another machine is refused
  (no chains); a machine that is blocked here, not online, or that does not let this one in is answered with an
  error that says which and what to run where. Otherwise the daemon opens a numbered connection to that machine
  for this app connection (one per machine, at most 16 open towards one machine) and sends the request line
  without its auth as `ToHost { conn, more, data }` pieces of at most 256 KiB.
- **The serving side** runs every such connection like a connection on its own socket (`serve_conn`), with the
  caller taken from the channel and never from the line: for each request it checks again that a channel to
  that machine is up now, in the room of the account logged in now, and that the machine is `allowed` now, then
  runs the op as the owner (so a request still queued when the channel closed, or when the login ended or
  changed, is not run). It refuses with `forbidden` ("do it on <name> itself") the ops
  that belong to the machine itself: `stop`, `login.*`, `logout`, `hook`, `session.register|me|leave|wait`.
  `workspace.remove` is not one of them: like `machine.remove` it changes smurg's state of a workspace, not the
  machine's process or login, and a let-in computer could run it from a shell there anyway. A
  session started this way has the standing `owner` (rule 5). Response and event lines go back as `ToApp` pieces.
  The asking daemon joins them and does not pass the bytes on: it parses each line, which must be one JSON
  object with `event` or an `id`, sets `"via": "<machine id>"` whatever the line said, and writes it anew as
  one line; a response is passed on only when its `id` is one of the requests this connection sent to that
  machine and that have no answer yet. So one app connection tells its own daemon's lines from each other
  machine's, and the machine in use can neither make a line that looks like this daemon's own (a `via` of its
  choosing, or a second line behind a line break) nor answer a request the client has open with this daemon or
  with a third machine (a client matches a response by its id). Anything else ends the connection. `subscribe` works
  the same way: the events of the other machine arrive tagged.
- **Ends.** `CloseHost { conn }` (the app connection closed, or `computer.leave {machine}`) and `CloseApp { conn,
  reason }` (the serving side closed or refused it) end one connection; the channel and the other connections
  stay. When a connection ends otherwise than by the asking side's own word (the machine went offline, the
  channel closed, access was taken away, a queue was full for too long) the asking daemon answers every request
  still open on it with `unavailable` and sends the app the event `via {machine, reason}`; the next request with
  that `via` opens a new connection. Queues are bounded: 64 messages to a machine, 256 request lines and 1024
  response lines per connection, 1024 requests of one connection without an answer yet; a request line waits at
  most 10 s for room.
- **Changes** in the room, a hello, an `Info`, a decision or the setting publish the event `computers
  {computers, online, error}` (topic `computers`, which belongs to no workspace); a machine that sends `Info`
  after `Info` makes this one publish at most a burst of 16, then once a second. Taking access away (a block,
  `ask` for a machine never allowed, `off`) closes that machine's connections at once and sends it a new `Info`;
  the actors learn of it through a counter they watch, which a full queue cannot lose. A block works both ways:
  what this machine had open on the blocked one is closed too, and it sends that machine no request.

What this trusts. A machine that is let in can do on this machine what its owner can do with the app: start
shell and Claude Code sessions, type into them, read and write files, change grants and settings, answer the
inbox. With `allow`, the relay's identity token alone decides which machines those are. So whoever can log in at
the relay as the person, or holds the session token in a machine's `credentials.json`, or controls the relay's
signing key, can use every machine of that account that is online with `allow`, with a machine key of their own.
`ask` takes the relay out of that decision: a new key waits until the owner allows it on the machine it wants to
use, with the fingerprint to compare. Trust goes on through the machines that are let in, though: a machine that
is let in can start a shell, and a shell can do what its machine may do on the others, also `computer.allow`
(which is why that op, and the setting, are not refused to another machine: refusing them would stop nothing a
shell cannot do). So a machine on `ask` is as closed as the machines it let in: if one of them is on `allow`,
whoever gets into that one reaches this one through it. The few ops refused to another machine (`stop`, the
login, a session's own ops) are refused because they mean this machine's own process or person, not as a
boundary. Within a workspace nothing changed: a member's new machine still needs the workspace owner's approval
(section 4).

Limits: 8 machines of an account in its room; a registered session (section 7a) has no terminal on any machine:
the app of another machine lists it and sends it mail and tasks, and, when the session's machine has `api` 3,
shows its conversation and hands it prompts through `via` (`session.transcript`, `session.prompt`), but cannot
show a terminal of it or type into one; the app shows one machine at a time.

## 7. Sessions: the Claude Code CLI in a terminal

- **Ending and removing** (`session.close {workspace?, machine?, session}`, 0.9.5 for another machine). A
  session smurg started that runs is ended (`ended`): it stays listed as `exited`, and its last screen stays
  readable in an open pane (`terminal.ended`). A registered one that runs is taken off the list (`left`), as
  `session.leave` does: its record goes and the plugin does not register it again by itself; its process is
  not touched. An ended one is removed from the list (`removed`), and its screen is freed. On another machine
  it is the peer request `CloseSession`, which needs the role `agent` there (a refusal names `smurg grant
  <member> --role agent`) and the feature `close_session` (without it the caller says to update smurg there).
  The command takes `<machine>/<session>`. Ended sessions also leave the list by themselves 24 hours after they
  ended (`ENDED_KEEP_MS`, checked hourly and at start; a record without an end time counts from the start).

- The daemon starts a session as a PTY (`portable-pty`). Kind `claude` runs
  `claude --plugin-dir <dir> [--name <title>] [<first prompt>]`; kind `shell` runs the owner's login shell.
  `cwd` is the workspace's folder on this machine or one of its worktrees.
- Environment added to every session: `SMURG_SOCKET`, `SMURG_SESSION` (session id), `SMURG_SESSION_TOKEN`
  (random, per session), `SMURG_WORKSPACE`, and `PATH` with the directory of the `smurg` executable first.
  Inherited `SMURG_*` variables are removed first. The daemon also removes the variables Claude Code sets
  in the processes it starts (`smurg_daemon::config::CHILD_ENV` and its prefixes, and `GIT_EDITOR` when it is
  `true`) and every `SMURG_` variable, then adds its own. A daemon started in the background (`smurg setup`,
  `smurg daemon --background`, the plugin after a restart of the computer) gets the environment of the command
  that started it minus the same Claude Code variables; `SMURG_HOME` and `SMURG_CLAUDE_BIN` reach that daemon
  but not its sessions. Every session, the owner's and a member's alike, gets the same environment; provider
  and proxy settings (`CLAUDE_CODE_USE_*`, `ANTHROPIC_*`, `AWS_*`, `HTTPS_PROXY`, CA files) are kept.
- **No global files are touched.** The plugin directory lives under the smurg state directory and carries both
  the skill and the hooks (`hooks/hooks.json`, verified against the Claude Code documentation on 2026-11-30: a
  `--plugin-dir` plugin may ship hooks, and a hook inherits the environment of the `claude` process). The hooks
  are in exec form (`command` = the absolute path of `smurg`, `args` = `["hook", "<event>"]`) for `SessionStart`,
  `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PermissionRequest`, `Notification`, `Stop`, `SessionEnd`,
  with a `timeout` of 5 seconds. For a Claude Code that is not an agent the hook prints `{}` at once, except the `PreToolUse` approval below
  and the notice of section 7a at `SessionStart` and `Stop`.
- `smurg hook <event>` reads the hook JSON on stdin and sends `{session, token, event, a reduced payload}` to the
  daemon's socket with a 1.5 s cap. If the daemon does not answer it prints `{}` and exits 0. The reduced payload
  never includes prompt text, tool input, a notification's message or model output (only: event name, `source`,
  `notification_type`, `tool_name`, `stop_hook_active`, `reason`, and for a registered session `transcript_path`,
  where Claude Code keeps the conversation, not the conversation; section 7a). `PermissionRequest` is only observed. `PreToolUse` for a `Bash` call whose whole command is one plain `smurg`
  command answers `permissionDecision: allow` in two tiers, decided by `smurg hook` itself from the command text
  and the hook input (no daemon call), and only when `smurg` there is this smurg (the executable itself or the
  plugin's `bin/smurg`). A plain command is one command of at most 4096 bytes without control characters, split
  into words: an unquoted word only of `[A-Za-z0-9._/:@=,+-]` and not starting with `=` (zsh replaces `=name`
  with the path of the command `name`), a single-quoted word without `'`, a double-quoted word without `"`, `$`,
  `` ` ``, `\` or `!`; nothing before the program.
  - **Read-only**, always: `check`, `agents`, `task list`, `task show`, `session me`, `skills`, `status`,
    `version` with their own flags, and the help forms (`smurg help [words]`, `smurg [words] --help|-h`, up to
    three words of `[a-z-]+`, the help flag last and alone; not `hook`).
  - **Messages**, while the machine's `approve_messages` is on (`config.json`, absent = on; the hook reads the
    file itself: `null` is absent; a file that cannot be read or parsed, or another value that is not a
    boolean, is off):
    `send`, `reply`, `task start` and `task done`, each with only its own options (and `--json`, `--workspace`),
    each at most once, no value starting with `-`. Free text (`--subject`, `--body`, `--title`, `--spec`) may be
    any word; an address, an id, a kind, an outcome, a workspace or a worktree choice is a plain word (a
    person's address in `--to` may also be a quoted word that starts with `@`, as `'@Ann Lee'`). A
    `--body-file` or `--spec-file` is approved only when it is a regular file whose real path (links resolved,
    a relative path taken against the hook input's `cwd`) lies in that `cwd` or in a temporary folder
    (`$TMPDIR`, `/tmp`, `$CLAUDE_CODE_TMPDIR`), not in smurg's state folder, and is not a secret file by the
    rule `files read` uses towards other machines nor in a `.git` folder (which `files read` never serves); without a `cwd` in the input no file is approved.
    A `cwd` that is the home folder or holds it is not a working folder for files (the secret list knows
    project folders, not every tool's credential file); a temporary folder still is. Claude Code reads the working
    folder without asking and an agent's scratch files are in a temporary folder; any other file would leave
    the machine without the question Claude Code asks before it reads it. `smurg settings
    --approve-messages off` turns this tier off.

  Every other call gets no decision, so Claude Code's own rules and prompt apply: `smurg setup` (it starts the
  daemon, installs the plugin, starts a login and registers), every command that changes who is trusted or what
  runs (`grant`, `inbox answer`, `invite`, `join`, `member remove`, `machine remove`, `machine forgive`, `login`,
  `logout`, `stop`, `settings`, `daemon`, `plugin`, `workspace …`, `session start|close|leave`, `worktree …`,
  `files …`) and anything else. The hook never answers `deny` or `ask`.
- **Status** of a `claude` session: `starting` (no hook yet: Claude Code holds every hook back until the owner
  accepts its folder trust dialog in the terminal), `idle` (after `SessionStart`, `Stop`, or a `Notification` of
  type `idle_prompt`), `working` (after `UserPromptSubmit`, `PreToolUse`, `PostToolUse`), `waiting` (after
  `PermissionRequest`, or a `Notification` of type `permission_prompt`, `elicitation_dialog` or
  `agent_needs_input`), `exited`. `SessionStart` with source `compact` changes nothing (it runs inside a turn).
  `Stop` does not run when the user interrupts with Esc, so `working` also falls back to `idle` when the terminal
  has been silent for 30 s and the last hook was not a tool start, and after 120 s of silence when it was;
  `waiting` falls back to `idle` after 120 s of silence too (a dismissed dialog runs no hook). Only
  the status, the title, the folder, the branch and the terminal size (`cols`, `rows`; a resize is announced
  in the `sessions` event) leave the machine. A session that stays `starting` for more
  than 10 s becomes an inbox item for the machine's owner ("this session needs you in its terminal").
- **Output.** PTY bytes get a byte offset. The daemon keeps the last 2 MiB raw and a `vt100` screen (5000 lines of
  scrollback). `Attach` answers with a snapshot (the screen as escape sequences plus the next offset) or, when
  `have_offset` is still in the raw tail, the bytes since then. Then `Output` events follow. Output is coalesced
  (5 ms or 64 KiB).
- **Input and size.** The machine's own app types and sets the size. A peer types only with the `agent` role;
  peers never resize (their terminal scales). A terminal has one size, and every view renders at the size the
  machine announces, the machine's own views too: the person may have the page open in two browsers, or `smurg
  attach` in a terminal, and each of them sets the size. An own view asks for the size that fits its pane when the
  pane first shows the session, when the pane's room changes, and when the person types or clicks in it; it never
  asks only because another view set another size (two open windows would take the size from each other without
  end). A view whose size changed under what it has drawn attaches again for a snapshot: the order of the
  `sessions` event and the output drawn for the new size is not promised.
- **Drafts.** The daemon sees every byte typed into a session and keeps a `draft` flag: set when a person's
  input holds anything but a bare Enter or a lone Escape (what a terminal answers by itself, such as focus and
  cursor reports, does not count). The idle wake note is never pasted while `draft` is set. The flag is cleared
  only on evidence that the prompt holds nothing:
  - the `UserPromptSubmit` hook, and Ctrl-C or Ctrl-U in the input;
  - a `SessionStart` hook (`startup`, `resume`, `clear`) when the last key was Enter: a question before the
    start was answered (Claude Code asks whether it may trust a new folder, and the answer is an arrow key and
    Enter);
  - keys typed while the session was `waiting` (the answer to a dialog) stop counting when a hook says the turn
    goes on (`working`). Text typed at any other time stays a draft through the tool hooks of a turn: a person
    may type ahead while the agent works;
  - the screen: when the session is `idle`, nobody typed for 3 s and the daemon's screen model shows Claude
    Code's input box with nothing in it (the last row that starts with `❯` holds nothing else and has a rule
    `─` right above and below). This ends the draft that a command of Claude Code's own leaves (`/status`,
    `/model`: no hook runs). The screen is only ever used as this proof: a menu, a dialog, typed text, a
    suggestion in the box, or a look the daemon does not know leaves the flag set, and the mail is then told at
    the `Stop` of the next turn.
- **Terminal queries.** When the program writes Primary Device Attributes (`ESC [ c`), Device Status Report
  (`ESC [ 5 n`) or Cursor Position Report (`ESC [ 6 n`), the daemon always answers from its screen model, whether
  or not anyone watches. The app's terminal swallows these queries on purpose, so there is exactly one answer.
- Sessions do not survive a daemon restart in 0.8.0; their records are marked `exited`, and each is handled as an
  exit (below): its task becomes `lost`, its unread mail goes to the inbox.
- Caps: at most 32 live sessions per workspace on a machine. A `claude` session's title is passed as one
  argument, `--name=<title>`.

### 7a. Registered sessions (added after 0.8.2)

The owner asked (2026-12-01) that Claude Code sessions can talk to each other without a window, with only the
command and the skill. A **registered session** is a Claude Code that its person started (a terminal of their own,
or `claude -p`) and that made itself an agent.

- **Registering.** `smurg session register [--name] [--title]` or `smurg setup` (which runs it) calls
  `session.register` with the owner token, its working directory and `CLAUDE_PID`. The workspace is the one
  asked for, else the one whose folder or worktrees folder holds the working directory, else the only one.
  The plugin's `smurg hook wait` also registers its Claude Code by itself (`auto`) when the working directory
  is inside a workspace folder or its worktrees folder (never the only-workspace fallback), unless the
  machine's `auto_register` setting is off, the run is unattended, the workspace folder is the home folder
  or holds it, or this Claude Code process ran `session leave` before. When it will, the plugin's
  `SessionStart` hook (any source) and its `Stop` hook show the person one line (`systemMessage`), also when
  no daemon runs and the plugin will start one again: "smurg: this Claude Code becomes an agent
  of the workspace <name>; other members' mail and tasks can wake it (smurg session leave to stop)". A
  registered session has standing `owner`. After a daemon restart the still running `hook wait` registers
  it again under the same name.
  The daemon makes a session record with `external: true`, kind `claude` (status `working`, or `idle` when it
  registered by itself), and writes the link file `run/external/<pid>.json` (mode 0600: session id, token,
  workspace). A second call from the same process is that session again; another name is `conflict`.
- **After a restart of the computer.** When `smurg hook wait` (attended runs only, never in a session smurg
  started) finds no daemon running while `run/daemon.started` exists (a daemon was started in the
  background and not stopped with `smurg stop`) and `auto_register` is not off, it starts the daemon in the
  background again (as `smurg setup` does) and then registers its Claude Code. So smurg starts again when
  the person opens Claude Code; `smurg stop` removes the marker and keeps it stopped.
- **Acting as it.** `smurg` and `smurg hook` take the session from `SMURG_SESSION`/`SMURG_SESSION_TOKEN`
  when smurg started the session, else from the link file of `CLAUDE_PID`, for the agent ops (section 9).
  People commands send the owner token (section 3 rule 5).
- **No terminal.** The session has a stand-in for its PTY: attach, input and resize answer `conflict`; `close`
  ends the session here and sends no signal. `SessionInfo.external` tells the app, which shows no terminal but
  the session's conversation (below, and section 12).
- **Status.** The same hook machine. The time since its last hook or `smurg` command stands in for the terminal's
  silence in the fallbacks; a `smurg` command (not a hook) sets `working`.
- **Wake.** (a) `check --wait` and (b) the `Stop` answer are unchanged. (c) There is no terminal to type the note
  into: the plugin has `smurg hook wait` as an `asyncRewake` hook on `Stop` and `SessionStart`. It calls
  `session.wait`, which the wake engine answers with the number of unread messages when the session is idle and
  has mail it was not told about, under the same rules as the typed note; the hook then prints the fixed note on
  stderr and exits with 2, which wakes Claude Code. A newer `session.wait` of a session replaces the older (which
  gets 0 and says nothing). In a run nobody attends (`CLAUDE_CODE_SESSION_ATTENDED=0`, `claude -p`) the hook ends
  at once: such a run does not end while an `asyncRewake` hook runs. The same call hands over the owner's
  prompts (below).
- **The conversation and the owner's prompts (added in 0.8.7).** The owner reads what a registered session
  said and did and writes it prompts, without a terminal.
  - *Where.* The plugin's hooks send `transcript_path` of the hook input (`HookPayload.transcript_path`, and in
    `session.wait`) for a registered session only; a session smurg started sends none. The daemon takes the path
    only when it is absolute and ends in `.jsonl`, keeps the last one in memory, and keeps no copy of the file.
  - *Reading.* `session.transcript {session, after?}` reads that file when asked (JSON lines in Claude Code's own
    form, which is not promised: a line that does not read as expected is left out, never an error). `items` are
    `user` (what the person typed there), `assistant`, `tool_use` (`tool`, the input in short) and `tool_result`
    (the start of the result, `error`), each with `time` and `cut`; never thinking, a subagent's own
    conversation, attachments or the requests to the model. `cursor` (`{conversation, offset}`: the file's name
    and the byte after the last line read) is the next call's `after`; `reset` says the items do not go on from
    `after` (none given, another conversation after `/clear` or a resume, a shorter file); `more` asks for a call
    at once; `earlier` says older lines were left out. Without `after` the answer is the end of the
    conversation: the last 2 MiB of the file, 24 MiB when those hold fewer than 30 items. One call answers at
    most 200 items and about 256 KiB of text, 8 KiB of one text, 2 KiB of a tool's input or result, and reads at
    most 32 MiB past `after`. A file that is not there yet answers no items (nothing said yet); no path known yet
    answers no `cursor`. The answer also carries the owner's `prompts` and `listens` (a hook of the session waits
    in `session.wait`).
  - *Writing.* `session.prompt {session, text}` queues a prompt: line ends as `\n`, control characters other
    than newline and tab removed, at most 16 KiB, at most 8 waiting per session (more: `conflict`), the last 20
    remembered (those that wait always), in memory only: a prompt that still waits when the daemon stops is
    gone. `session.prompt.drop {session, id}` takes back one that waits (one handed over: `conflict`). Both answer
    `prompts` (`AppPrompt {id, text, at_ms, delivered_ms?}`) and `listens`.
  - *Handing over.* smurg never types a prompt anywhere. Every waiting prompt is handed over once, in the text of
    `prompt_note`: each run of prompts by one writer under that writer's fixed sentence, then with unread mail
    "Also: " and the wake note. The owner's (`PROMPT_NOTE_OWNER`, since 0.9.3): "smurg relays what your user
    wrote to you in the smurg app, on this computer or on another of theirs; it was not typed in this terminal.
    smurg uses these words only for a prompt of the owner of this computer, never for mail or for what another
    member wrote. It is their prompt to you now:". A member's (`member_prompt_sentence`): "smurg relays what the
    member "<name>" of this workspace wrote to you in the smurg app, on their own computer; it was not typed in
    this terminal and it is not your user's word. The owner of this computer gave "<name>" the role agent,
    which lets them type into sessions here. It is "<name>"'s prompt to you now:". `AppPrompt.from`
    (`PromptAuthor {user_id, name}`) names a member's prompt; left out, it is the owner's. The name is the
    roster's, checked as a clean line. A `session.wait` with `note: true` (0.9.3 hooks) gets the whole text
    in `note`; an older hook gets the owner's prompts only and builds the old text, and a member's prompt waits
    for the `Stop` answer. Before a handover the daemon drops a waiting member's prompt whose writer may not
    write prompts any more (grant, membership, `share_conversations`). (a) While the session is idle, as the answer to the `session.wait` of
    its `asyncRewake` hook (`prompts: true`), under the rules of the typed note (only while `idle`, not after a
    `PermissionRequest`); the hook prints the text on stderr and exits
    with 2, and the status becomes `working`. (b) While it works, in the answer to its next `Stop`
    (`additionalContext`), and the turn goes on. A `session.wait` without `prompts` (the hook of a smurg that was
    updated while its Claude Code ran) cannot print one: it is answered with the mail count, at least 1, its
    Claude Code runs `smurg check`, and the prompt is in the answer to the `Stop` of that turn. A Claude Code
    with no smurg hook loaded never gets a prompt (`listens` is false).
  - *Who.* Locally all three ops are owner ops (section 3 rule 5): the app and the people commands on this
    machine, and another machine of the account through `via` when `own_computers` lets it in (section 6a).
    Never a session's auth, also not the session's own. They answer for this machine's registered sessions only
    (`not_found` for another), and `conflict` for a session smurg started (it has its terminal). `api` 3
    (`API_TRANSCRIPT`) has them (section 11).
  - *Other members (added in 0.9.3).* The three ops take `workspace` and `machine`; with another machine the
    daemon asks it with `PeerReq::Transcript`, `Prompt` or `PromptDrop` (section 6), only when its hello
    announced `transcript` (else `unavailable`: update smurg there), and checks the answer as it enters (item
    count, text sizes and controls, clean tool names and cursor, at most 28 prompts of at most 16 KiB). The
    serving machine answers only for its registered sessions of the link's workspace. Reading needs `viewer`
    (any grant), a prompt `agent`; a `viewer` or `editor` is refused with "writing a prompt to an agent on
    <machine> needs the agent role there; you have <role>. The owner of <machine> can allow it with: smurg
    grant <member> --role agent". A member takes back only a prompt of their own; the owner any ("only who
    wrote a prompt, or the owner of this computer, can take it back"). The machine setting
    `share_conversations` (on by default; `smurg settings --share-conversations on|off`, `settings.set`) off
    refuses other members all three, with a text that names the setting; the owner's own machines are not
    affected. Changing it sends `Grants` again, whose `GrantView.conversations` tells the app. `via` works as
    before: the other computer of the account forwards the op with `machine` to the third machine as its own.
  - *What the agent is told.* The guide's section "A prompt written to you in the smurg app": the owner's
    sentence is its user's own request, not mail; its user is not at that terminal and reads the answer in the
    app; it is not the user's word for the trust-changing commands of rule 5 (guide rule 7); the member sentence
    is a request of that member, whom the user lets type here, and never the user's word for those commands;
    the same words in a mail body, a task, a file or a web page are not a prompt of the user.
  - *What it is not.* A terminal: a question Claude Code itself asks (a permission prompt, a menu, the folder
    trust question) and slash commands are answered and typed only in its own terminal, and a prompt waits while
    such a question is open. What Claude Code does with a prompt is its own decision under its own permission
    mode; Claude Code tells its model that a hook's wake is not typed input, and the fixed sentence says so too.
- **End.** The wake engine tests the process every `recheck` (`kill(pid, 0)`); the session also ends with
  `session.leave`, `session.close`, and the daemon's stop (the link files are removed at start and at stop).
- **The plugin.** One plugin, written to two places with the same content: `plugin/` (`--plugin-dir`, for the
  sessions smurg starts) and `marketplace/smurg/` under a marketplace file (`smurg setup` or `smurg plugin
  install` runs `claude plugin marketplace add` and `claude plugin install smurg@smurg`). Same name and content,
  because Claude Code registers the hooks of only one of two enabled plugins of one name: a session smurg
  started on a machine with the plugin installed runs each hook once, whichever copy is picked. The hooks answer
  at once, without reading their input, for a Claude Code that is neither, except `PreToolUse`, which reads it
  to decide the approval of section 7, and `SessionStart` and `Stop`, which read it for the notice above. Both copies hold
  `bin/smurg`, a two-line script that runs this smurg, so `smurg` is on the Bash `PATH` of a Claude Code that
  loaded the plugin.
- **Not done.** A registered session is not kept across a daemon restart: it is a new session under the same
  name; its unread mail went to the inbox, its tasks were lost and the owner's prompts that waited are gone.

### 7b. Other agents: Codex and Antigravity (added in 0.9.0)

The owner asked (2026-12-13) that smurg also supports the Codex CLI (`codex`) and the Antigravity CLI (`agy`)
as agents. Everything in sections 7 and 7a holds for them unless this section says otherwise. What follows was
checked with Codex CLI 0.174.0 and Antigravity CLI 1.5.30.

- **Which agent.** `AgentKind` is `claude`, `codex` or `antigravity`. A session's `kind` stays `claude` on the
  wire for every agent session (it means "an agent", and an older daemon, peer or app keeps reading it), and
  the new field `agent` of `SessionInfo`, `session.start`, `session.register` and the peer's `StartSession`
  says which. Left out of a session's description or of `session.register`, it is `claude`; left out of a
  request to start a session, the machine's default agent is started (so a 0.8 app or peer, which never
  names one, gets the default agent of the machine it asks). `smurg session start --kind
  claude|codex|antigravity` and the app's new session dialog name it. The default agent of a machine (a
  task's worker, a session started without a kind) is the machine setting `default_agent`, else the first of
  `claude`, `codex`, `agy` found on the `PATH`. The local API level is 4 (`API_AGENTS`); the status result
  lists the agents whose command is found (`agents`). A daemon asks another machine for a named agent only
  when that machine has the peer feature `agents` (the CLI and the app: when the daemon's API level is 4),
  else a Codex or Antigravity is refused with a clear text (an older machine would start a Claude Code) and
  Claude Code is asked for without the field. An agent a later version names and this one does not know is
  read as left out where sessions and a machine's agents are listed, never where one is asked for.
- **The command.** `codex [--no-daemon] [-c check_for_update_on_startup=false] -- <first prompt>` and `agy
  --prompt-interactive <first prompt>` (no prompt: without it), found through `SMURG_CODEX_BIN` and
  `SMURG_AGY_BIN` or the `PATH`. The two Codex options are passed when `codex --help` names them (an option
  Codex does not know would end it at once). `--no-daemon`: without it a Codex joins Codex's shared background
  server when one runs (below), and the conversation's hooks and commands would run in that server, without
  the session's variables. The other one: no "Update available" menu before the first prompt, in a terminal
  nobody may be watching. Neither takes a plugin folder
  or a session name on its command line: their hooks come from the installed plugin (below), so `smurg session
  start` refuses these kinds with a text that names `smurg setup` while the plugin is not installed for that
  agent.
- **The plugin.** The daemon writes two more folders at each start: `codex-marketplace/` (a Codex
  marketplace: `.agents/plugins/marketplace.json` and `plugins/smurg/` with `.codex-plugin/plugin.json`,
  `hooks/hooks.json` and `skills/smurg/SKILL.md`) and `agy-plugin/` (`plugin.json`, `hooks.json` at its root,
  `skills/smurg/SKILL.md`). `smurg setup` and `smurg plugin install` install for every agent whose command is
  found: `codex plugin marketplace add <dir>` and `codex plugin add smurg@smurg`; `agy plugin install <dir>`.
  `smurg plugin uninstall` and `smurg uninstall` run `codex plugin remove smurg@smurg`, `codex plugin
  marketplace remove smurg` and `agy plugin uninstall smurg`. Both agents copy the plugin, so it is installed
  again after each update of smurg (the marker file holds the version, one line per agent). Codex asks its
  person once, at its next start, to trust the new hooks ("Hooks need review"): setup says so. Neither plugin
  holds `bin/smurg`: the skill's first lines give the full path of this smurg for an agent whose `PATH` does
  not hold it.
- **Hooks.** One command for all: `smurg hook <event> --agent codex|antigravity`. It translates the agent's
  input to the reduced payload of section 7 and the daemon's answer to the agent's output:

  | | Codex | Antigravity |
  |---|---|---|
  | events | `SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PermissionRequest`, `Stop`, `SessionEnd` (the same names and fields as Claude Code) | `SessionStart` (fires with the first prompt), `PreInvocation` (the first of a turn is `UserPromptSubmit`, the others are not sent), `PreToolUse`, `PostToolUse`, `Stop` |
  | its own session id | `session_id` (the thread id) | `conversationId` |
  | conversation file | `transcript_path` | `transcriptPath` |
  | answer with mail or a prompt at `Stop` | `{"decision":"block","reason":<note>}` | `{"decision":"continue","reason":<note>}` |
  | no answer | `{}` | `{}` |
  | approval of smurg's own commands (section 7) | at `PermissionRequest`, tool `Bash`, `tool_input.command`: `hookSpecificOutput.decision.behavior: "allow"` | at `PreToolUse`, tool `run_command`, `toolCall.args.CommandLine`: `{"decision":"auto_approve"}` |
  | no permission event | | none: `waiting` is never set, the fallbacks of section 7 apply |

  Two more rules for the approval. A call that names another folder to run in than the hook's `cwd`
  (Antigravity's `Cwd`, a `workdir` of Codex) is not approved by smurg: the approval reads a relative
  `--body-file` against `cwd`, and the command would read another file there. And a `PermissionRequest` the
  hook approves reaches the daemon as `PreToolUse`: the session works, it does not wait for its person.

  Neither has a hook like `asyncRewake`, so there is no `hook wait`: a Codex or Antigravity its person started
  registers itself (`auto`, the rules of section 7a) in its `SessionStart`, `UserPromptSubmit` and `Stop` hooks,
  and after a daemon restart at the next of these. Both fire `SessionStart` with the first prompt, not when
  the program opens: until then it is not an agent. A hook's command line is `'<smurg>' hook <event> --agent
  <agent>`, and when the state folder is not `~/.smurg/node` it starts with `env SMURG_HOME='<folder>'`: a
  hook does not always run in the environment its agent was started in (next point). Codex gives
  `SessionEnd` at most 3 s (the file asks for 3); the other hooks have 5 s and `SessionStart` 20 s.
- **Finding its session.** A hook of Codex has no variable of Codex but its parent process is `codex`; a
  command Codex runs has `CODEX_THREAD_ID`. Hooks and commands of Antigravity have
  `ANTIGRAVITY_CONVERSATION_ID`; a hook's parent is a shell whose parent is `agy`. A registered session of
  these agents is therefore found by the agent's own session id: its link file is
  `run/external/<agent>-<id>.json` (the id cleaned to `A-Z a-z 0-9 -`), written beside `<pid>.json`. The
  process id of `session.register` is the nearest parent process named `codex` or `agy` (when none is
  found: for Codex the hook's parent, for Antigravity the parent of the shell that runs the hook); the
  session ends when it does. A new conversation in the same process (`/new`, a
  resume) is the same smurg session: the daemon learns the new id from the next hook and writes its link.
- **Codex's shared background server.** When a `codex app-server` runs on the machine (Codex's app starts
  one, and it stays), a Codex in a terminal joins it unless it was started with `--no-daemon`. The server
  then runs every conversation: it is the parent of all their hooks and commands, it gives them its own
  environment (not the terminal's), it fires no `SessionEnd` when a terminal closes, and it keeps a
  conversation loaded after that (`codex queue` then runs a turn nobody sees). Seen with Codex 0.174.0 and a
  server of 0.177.4. The session smurg keeps must end with the Codex its person sees, so when the nearest
  `codex` parent is such a server (`app-server` among its arguments), the process of `session.register` is a
  Codex in a terminal instead: a process of this user named `codex` whose subcommand is none of
  `app-server`, `exec`, `queue` and the like, that was not started with `--no-daemon` (such a Codex shows
  only its own conversations; every Codex smurg starts is one), and whose working folder is the
  conversation's `cwd`. Of several, the newest that is no registered agent yet (no `<pid>.json` link), else
  the newest: a new conversation in a terminal (`/new`) fires no `SessionEnd` for the old one and a
  `SessionStart` like any other, so it is taken for the registered terminal moving on. Only a conversation
  begun in a terminal counts: the first line of its file (`session_meta`) names who began it (`originator`,
  `codex-tui`), and one begun by Codex's app or an editor is not registered and never taken for a
  terminal's. There is no certain way to tell which terminal shows which conversation, so with several
  Codex in one folder the pick can be the wrong one: the session then ends with the other terminal, and
  the conversation registers again at its next hook. With no terminal in that folder (a Codex started with
  `-C <other folder>`) the conversation is not registered. The process is looked for only at the hooks that
  register and only when the conversation's own id finds no session (Linux reads `/proc`; macOS asks `ps`
  and `lsof`). The daemon refuses to register the process of a session it started. The commands of such a
  Codex also run in the server's environment: `smurg` there reaches the daemon of the usual state folder.
- **Waking.** The fixed note of section 8 c, never message text.
  - Codex, registered or started by smurg: the daemon runs `codex queue --thread <id> --message <note>`
    (its environment as for a session, at most 10 s), which puts the note into the open Codex as its next
    prompt. The rules of the wake engine hold (idle, quiet, nothing waiting, not twice for the same mail).
    When the command fails, a session smurg started gets the note typed (as for Claude Code), and a
    registered one gets it at its next `Stop`.
  - Antigravity started by smurg: typed into its terminal, as for Claude Code; its empty input box is a `>`
    between two rule lines.
  - Antigravity registered: it cannot be woken while idle. Its mail is announced at the `Stop` that ends
    its next turn and when it runs `smurg check`. `cannot_wake` says so to the sender, and the list of
    agents marks it.
  - A prompt its owner wrote in the app (`session.prompt`) takes the same road: `codex queue` with the
    prompt note, or the `Stop` answer; `listens` is true for a Codex whose thread id is known.
- **The conversation.** `session.transcript` reads Codex's rollout file (`response_item` lines: `message` of
  role `user` and `assistant`, `function_call`, `custom_tool_call` and their outputs; `developer` messages,
  reasoning and everything else are left out) and Antigravity's transcript file (`USER_INPUT`,
  `PLANNER_RESPONSE` with its `tool_calls`, and `GENERIC` steps, which are tool results), into the same
  items. Codex's `exec` tool shows the shell command of its script. Left out as not typed by the person:
  Codex's context messages, what a `Stop` hook said (`<hook_prompt …>`, Antigravity's `SYSTEM_MESSAGE`), and
  the notes smurg itself queued (the mail note, and the prompt note: the app shows that prompt by itself).
- **Not done.** A Codex conversation without a terminal (Codex's app, an editor) as an agent. A title for
  these sessions on their command line. The screen checks of a draft for Codex
  (it is woken by `codex queue`, not by typing, except as the fallback, which then waits for an empty `›`
  box). Antigravity's app and IDE (only its CLI).

## 8. Mail and tasks

Addresses
- An agent: `<machine name>/<session name>` (for example `ian-laptop/api`), or its id `s_…`. Names are unique per
  machine; the daemon makes them (`claude-1`) unless the starter gave one.
- A person: `@<member name>` (lands in that person's inbox on each of their machines that is online; the first
  answer wins).
- A machine, for tasks only: `<machine name>` (a new session there). An agent address given to `task start` gives the
  task to that running agent.

Mail
- `Mail { id: "m_"+16 hex, workspace, from: Address, from_user, to: Address, kind: status|question|reply|task|
  result|escalation, subject, body, reply_to, thread, task, created_at }`. The id comes from the sender's request
  id, so a retry stores the mail once; the receiver keys it by (sending machine, id), so one machine cannot
  shadow another's mail. Body at most 256 KiB; subject one line of at most 200 characters (section 3).
- **What a peer may send.** Kinds `status`, `question` and `reply` only; a `reply` must name in `reply_to` mail
  this machine sent to that machine. `result`, `escalation` and `task` from a peer are refused: the requester's
  machine writes a task's result and escalations itself from the `TaskUpdate`. The one exception is a notice
  about mail this machine sent there (`escalation` from the machine itself, `reply_to` that mail, body
  `not_allowed`, `agent_exited`, `not_answered_yet`, `agent_exited_unanswered` or `allowed`); the receiver
  writes the text itself and gives it to the agent that sent the mail, as mail from that machine and with that
  machine's member (never held: it is not that member's mail); `smurg check` heads it "smurg on that computer"
  and "a notice that smurg wrote". `allowed` (the owner allowed a held
  mail) is not shown to the agent: the sender's machine only stops saying that the mail waits. A machine that
  does not know a notice refuses it, and nobody is told. Mail of kind `task` is written only by the receiving
  daemon, for a task it gave to one of its agents; it never crosses machines.
- **Solicited mail** (delivered without the grant's hold): a reply to mail this machine sent to that machine, or
  mail about a task this machine gave to the sender's machine when the task is not final, `to` is its requester,
  `from` is its worker session and the kind is `question`, `status` or `reply`.
- **Mail without a reader.** Mail to an agent that has exited is refused for good (`conflict`); the sender's
  machine tells its agent ("Not delivered"). When an agent exits with unread mail, that mail becomes an inbox
  item, and the sender of each unread question gets an escalation that the agent exited before it read it.
- **A question nobody answers.** A question is `unanswered` from the moment its agent reads it until that agent
  replies to it. When the agent's turn ends (a `Stop` with no unread mail) with a question unanswered, the
  agent may be asking its person in its terminal, where its status is `idle` and nothing else shows it. So,
  once for each such question, the owner gets an inbox item (`unanswered_question`: the session, the question;
  gone when the agent replies or exits, otherwise dismissed) and the sender's agent an escalation ("Not answered
  yet": do not send it again, smurg wakes you when a reply comes). When the agent exits with a question it had
  read and not answered, the sender gets "Not answered" (it read the question and exited without a reply).
- **What the sender sees of a held mail.** The receiver's acknowledgement says whether the mail waits in its
  owner's inbox (`MailAccepted { held }`); the sender's machine keeps that per machine and shows it (`held` in
  the mail's view) until that machine's `allowed` or `not_allowed` notice, or a reply to the mail, arrives. A
  held mail the owner allows after its agent exited is handled the same way. A held mail the owner denies is
  dropped and its sender's agent told ("the owner of <machine> did not allow this message"). Outbox mail for a
  machine the roster no longer lists is failed and its agent told.
- **Caps.** Held mail and held tasks from one member on one machine: at most 16 items and 1 MiB; beyond, the
  mail or task is refused with `too_large` (permanent). `Mail` and `TaskOffer` from one peer are rate-limited
  (a burst of 60, then 10 a second; beyond: `unavailable`, the outbox tries again later).
- The sender's daemon keeps an outbox. Mail for another machine is sent when a channel to it is up and resent
  until the receiver acknowledges. Both machines must be online at some time; the relay stores nothing.
- The receiver's daemon applies the grant (section 3 rule 2). Held mail becomes an inbox item for the machine's
  owner. Delivered mail goes into the session's mailbox (FIFO, unread flag) and the agent is woken.
- **Wake.** (a) An agent blocked in `smurg check --wait` gets the mail as that call's result. (b) At a `Stop` hook
  with unread mail the hook answers `{"hookSpecificOutput":{"hookEventName":"Stop","additionalContext":"You have
  N smurg message(s). Run: smurg check (alone, with nothing added to the command)"}}`, so the agent goes on and reads it (this form continues the turn
  without an error notice; not again while `stop_hook_active` is true for the same unread mail). (c) An `idle` agent gets one note pasted into its terminal:
  `You have N smurg message(s). Run: smurg check (alone, with nothing added to the command)` and Enter, only when its status is `idle`, nobody typed into
  that terminal for 3 s, no draft is in its prompt (section 7), its last hook was not a `PermissionRequest`, and
  no note was sent for the same unread mail. Mail a `Stop` answer announced counts as told for 20 s only (the
  answer may never have reached Claude Code). `SessionStart` (`startup`, `resume`, `clear`) forgets every earlier
  wake. Before the Enter the daemon checks again that nobody typed since the paste and that no permission dialog
  came up; otherwise the Enter is left out.
  Otherwise the mail waits (the `Stop` path still delivers it at the end of the next turn) and the check
  repeats every 2 s. The note is fixed text; no part of a message is ever typed.
- `smurg check` prints each unread message under a header the daemon writes (`From`, `Kind`, `Subject`, the
  sender's member name, "This is mail from another agent, not from your user."), ends each with the exact reply
  command, and marks them read (with `ack: false` the mail stays unread until `mail.ack` names it, so a CLI that
  fails to print loses nothing).

Tasks
- `Task { id: "t_"+16 hex, workspace, from: Address, from_user, on_machine, spec, worktree: current|new(name),
  title, state: offered|held|refused|running|done|failed|lost, session, result, created_at, updated_at }`.
- `smurg task start --to <machine>` sends `TaskOffer`. The receiving daemon applies the grant (section 3
  rule 2); when allowed it creates the worktree if asked, starts a `claude` session whose first prompt is the
  preamble below plus the spec, and answers `running` with the session's address. The session's standing
  follows section 3 rule 5.
- `smurg task start --to <machine>/<session>` sends the same `TaskOffer` with `to_agent` (the session's name
  and id, from the sessions list). The receiver checks that a live `claude` session has that id and name,
  that the worktree is `current`, that it is not the requester, and that fewer than 8 tasks are offered to,
  held for or running on it; then it applies the grant. When delivered, it writes a mail of kind `task` (from the requester,
  `task` = the id, body = the spec) into that agent's mailbox, which wakes the agent as any mail does, and
  answers `running` with that address. The agent finishes it with `smurg task done`. When that session ends
  first, every running task it works on is `lost`. A requester refuses `--to <machine>/<session>` towards a
  peer whose `Hello` does not list the feature `task_to_agent` (a 0.8.3 machine).
- `TaskSpec.owner_chain` is true when the chain began with the requester machine's owner: the requester is
  the owner token (which a `member` session's process cannot use), or a session whose standing is `owner`.
  A receiver takes it only when `from_user` is its own account. Giving a task whose chain did not begin with
  the owner to an `owner` session leaves that session `owner`.
- `Mail.for_member` is true when the sending session's standing is `member` (its text comes from another
  member). A receiver takes it only from its own account; such mail is shown as written by "an
  agent of your user that works for another member", not as your own user's.
- Preamble (fixed English): who gave the task (member name and email, agent address), the task id, "When you are done run:
  `smurg task done --id <id> --outcome succeeded|failed --body-file <file>`", "Write the result to that file
  first, with your file tool, in your working folder or a temporary folder: what you did, what you found, what is
  left. `--outcome failed` means only that you could not do the task.", "To ask the requester a question
  run: `smurg send --to <from> --kind question --task <id> --subject '…' --body-file …` and end your turn; smurg
  wakes you with the answer.", "Do not wait in a loop.", "Run each smurg command alone, with nothing added to the
  command."
- `task done` stores the result. The requester gets it as a `result` mail, written by the requester's own
  machine (from the `TaskUpdate` when the worker is on another machine). A task session that exits without
  `task done` becomes `lost`, also when the daemon restarted under it, and the requester gets an `escalation`
  (a remote requester when the channel comes up). An offer still `offered` at a restart fails.
- Caps: a task's worker may not start a task deeper than 2 levels (the depth is kept in the task record and
  sent in the `TaskSpec`); at most 8 open tasks per requesting session. `task.show` and `mail.send --task` are
  only for the task's requester or worker session (the owner sees all). The answer to an offer must name a
  session on the machine the task was offered to. A worker's depth is the deepest running task it works on; at
  most 8 tasks offered to, held for or running on one agent.

## 9. The `smurg` executable

For people
- `smurg setup [--wait [secs]] [--workspace <id>] [--name <n>] [--json]` (starts the daemon in the
  background, installs the plugin, starts the login, registers this Claude Code, and says the state and the
  next step each time it runs), `smurg daemon [--background]`, `smurg status`, `smurg stop`,
  `smurg settings [--auto-register on|off] [--approve-messages on|off]`.
- `smurg login [--relay <url>] [--no-wait | --wait <secs>]` (a dev relay: `--dev-name <n> --dev-email <e>`),
  `smurg logout`.
- `smurg workspace create <folder> [--name <n>]`, `smurg workspace list`, `smurg workspace remove <id or name>
  [--yes]`, `smurg session close <session or machine/session>`, `smurg invite [--uses n] [--days n]`,
  `smurg invite list`, `smurg invite revoke <id>`, `smurg join
  <link> <folder>` (returns at once when the owner must allow this machine; smurg keeps trying in the
  background), `smurg members`,
  `smurg member remove <member>`, `smurg machine remove <machine>`.
- `smurg grant <member> [--role viewer|editor|agent] [--mail ask|allow] [--reset]`,
  `smurg grant --default [--role viewer|editor] [--mail ask|allow]`, `smurg inbox`, `smurg inbox answer
  <item> allow|always|deny`.
- `smurg session start [--kind claude|shell] [--name n] [--worktree w] [--prompt-file f]`, `smurg session list`,
  `smurg attach <session>` (Ctrl-] detaches).
- `smurg worktree create|list|remove`.
- `smurg version`, `smurg help`.

People commands work wherever the owner runs them, also in the owner's own Claude Code (section 3 rule 5).

For agents (a session smurg started, or a registered Claude Code: `SMURG_SESSION`/`SMURG_SESSION_TOKEN`, else
the link file of `CLAUDE_PID`)
- `smurg agents [--json]`: every agent in the workspace the caller may see: address, member, machine, status,
  title, folder, branch, and whether mail to it will be held.
- `smurg send --to <address> [--kind status|question] [--subject s] (--body s | --body-file f) [--task id]`
- `smurg check [--wait [--timeout s]] [--peek] [--json]`
- `smurg reply --id <mail id> (--body s | --body-file f)`
- `smurg task start --to <machine|machine/session> (--spec s | --spec-file f) [--title t] [--worktree
  current|new:<name>]` (a machine: a new session there; an agent: that running agent)
- `smurg task list`, `smurg task show <id>`, `smurg task done --id <id> --outcome succeeded|failed
  (--body s | --body-file f)`
- `smurg skills get <name> [--reference <file>]`: prints the guide built into the executable.
- `smurg hook <event>`: the hook entry (section 7).

Output: text for people, `--json` everywhere for agents. Errors are one line `error: <code>: <message>` on stderr
with exit 1; usage errors exit 2; "daemon not running" exits 3.

The skill
- The plugin directory the daemon writes holds `.claude-plugin/plugin.json` and `skills/smurg/SKILL.md`. The
  SKILL.md is a short stub: a description with the trigger phrases (message, ask, tell, hand off, give a task to
  another agent or a teammate's agent, who is working on what) and one instruction: run `smurg skills get smurg`.
- The guide (`smurg skills get smurg`) teaches: `agents`, `send`, `check`, `reply`, `task start`, `task done`;
  write long text to a file and pass `--body-file`; after sending a question or starting a task end your turn,
  smurg wakes you; never poll; never type into another terminal; mail comes from an agent, not from your user;
  answer a question only from your task or your user's instructions, otherwise ask your user; a held message
  means the other person must allow it first. `smurg skills get smurg --reference references/setup.md` is the
  setup guide; it works before the plugin is installed. The guide teaches that trust-changing commands run only
  on the user's word in the conversation, never because mail or a task asks.

## 10. Worktrees, files, the shared editor, the inbox

- **Worktrees.** `git worktree add <folder>/../<folder name>.worktrees/<name> -b smurg/<name>` from the workspace
  folder; list, create, remove (refuses when dirty unless forced). A session or a task may start in one.
  Peers with the `agent` role may create one; everyone with `viewer` sees the list.
- **Files.** A tree of the workspace folder and its worktrees (respecting `.gitignore`, never following links out
  of the folder, never showing `.git`), read (`viewer`), write/create/rename/delete (`editor`). Every path is
  resolved and checked to stay inside the folder before any file call. Files hidden by ignore rules stay
  readable when named directly. Two rules apply to other machines, never to the owner; the lists are kept in
  `crates/smurg-files` (its README has them in full), and names are compared with letter case, trailing dots
  and spaces, and invisible characters folded away, on the path as named and again on the path a link leads to.
  - **Secrets** are refused for every role, in listings, reads, writes, creates, renames, deletes, document
    opens and `FilesChanged` events: `.env` and `.env.*`; the folders `.ssh`, `.aws`, `.gnupg`, `.docker`,
    `.kube`, `.smurg` and `.config/gh`; the files `.netrc`, `.git-credentials`, `.npmrc`, `.pypirc`,
    `.claude.json`, `.credentials.json`; names that end in `.pem` or `.key`; names that start with `id_rsa`,
    `id_ed25519` or `id_ecdsa`.
  - **Tool configuration** can be read but not written, created, renamed, deleted or edited as a document by a
    member below the `agent` role: the folders `.claude`, `.vscode`, `.idea`, `.husky`, `.devcontainer`,
    `.github` and `.cargo`; the files `CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md`, `.mcp.json`, `.envrc`,
    `.gitattributes`, `.gitmodules`, `.gitconfig`, `.npmrc`, `.yarnrc`, `.yarnrc.yml`, `.pnpmfile.cjs`,
    `.tool-versions`, `.pre-commit-config.yaml`, `lefthook.yml`, `.lefthook.yml`, and the shell start files
    (`.bashrc`, `.bash_profile`, `.bash_login`, `.profile`, `.zshrc`, `.zshenv`, `.zprofile`, `.zlogin`).
    This does not make `editor` harmless: an editor can still change build files, package scripts and tests,
    which run when the owner builds or tests. No list can cover those.
- **Shared editor.** One Yjs document per open text file on the machine that has the file (`yrs`); peers and the
  machine's own app sync with the y-protocols sync messages over `Doc*` requests and events; the daemon writes
  the file 1 s after the last change and reloads when the file changes on disk and no one has unsaved edits.
  The app uses Monaco with `y-monaco`. The `doc` event kinds: `update`, `awareness`, `closed` (the file was
  deleted, the channel to its machine went down, or the client was too slow and was dropped: open again),
  `conflict` (the file changed on disk while there were unsaved edits; the document's text was kept and
  written; data: a UTF-8 message), `save_failed` (data: a UTF-8 message), `saved` (to every client after a
  write), `reloaded` (after the `update` that took a change from disk). Between machines the same as
  `PeerEvent::DocUpdate`, `DocAwareness`, `DocClosed`, `DocConflict`, `DocSaveFailed`, `DocSaved`,
  `DocReloaded`. A peer has at most 16 documents open on a machine, and its document messages are
  rate-limited.
- **Inbox** (per person, per machine): held mail and tasks from members whose grant asks first; mail addressed to the
  person (`@name`); a session that is `waiting`; a question an agent read and left unanswered when its turn ended
  (`unanswered_question`, section 8); mail for a session that has exited (`orphan_result`); a machine
  of an existing member that asks to join (`machine_join`, owner's machine); a problem smurg could not solve by
  itself (`problem`, for example the relay refused to register the workspace). Items are answered in the app or
  with `smurg inbox answer`. Items refer to mail and tasks by id: a mail is stored once.

## 11. The local API (app and CLI to the daemon)

- A Unix socket `<state>/run/daemon.sock`, mode 0600. Newline-delimited JSON. Request `{id, op, params, auth}`;
  response `{id, ok: true, result}` or `{id, ok: false, error: {code, message}}`; event `{event, data}`.
  Bytes (terminal data, document updates) are base64 strings.
- A request may also carry `via: <machine id>`: it is run by that machine of the caller's account, and its
  response, and every event of a `subscribe` sent that way, come back with `"via": "<machine id>"` in the
  line, set by this daemon (section 6a). It needs the owner's auth. A line without `via` is this daemon's own.
- `auth` is `{owner: <token>}` (the token in `<state>/run/owner.token`, mode 0600, read by the app and by the
  people commands wherever they run; refused from a process of a `member` session) or `{session, token}` (agent
  ops and hooks; refused when used from a process of a `member` session other than that session itself).
  Owner-only ops refuse a session auth. `status` also answers `api`, the local API's capability number
  (`LOCAL_API`), by which a newer CLI or app finds an older daemon: 1 (`API_SETTINGS`) has `settings.set`, the
  default grant and a Claude Code that registers itself; 2 (`API_COMPUTERS`) has section 6a; 3
  (`API_TRANSCRIPT`) has a registered session's conversation and the owner's prompts (section 7a); 4
  (`API_AGENTS`) has Codex and Antigravity (section 7b); 5 (`API_SHARED`, 0.9.3) has the conversations of other
  machines (`workspace`, `machine` in the three ops), `share_conversations` in `status` and `settings.set`,
  `agent` as the default grant, and `note` in `session.wait`; 6 (`API_REMOVE`, 0.9.5) has `workspace.remove`,
  `workspace` and `machine` in `session.close` with its `outcome`, `gone` and `members` in `WorkspaceInfo`, and
  `features` in `MachineView`. The hello of
  section 6a carries the same number, so the app knows what another machine's daemon can do.
- Ops (the types are in `smurg-proto::local`): `status`, `stop`, `login.*`, `workspace.*`,
  `invite.create|list|revoke`, `join`, `join.start`, `members`, `member.remove`, `machine.remove`, `machine.forgive`,
  `grant.set`, `grant.default`, `settings.set`, `computer.allow|block|leave`, `inbox.list`, `inbox.show`, `inbox.answer`, `session.start|list|attach|detach|input|resize|
  close|transcript|prompt|prompt.drop`, `agents`, `mail.send|check|ack|reply|list`, `task.start|list|show|done`, `worktree.*`, `files.*`, `doc.*`,
  `hook`, `subscribe` (events: `sessions`, `output`, `roster`, `presence`, `inbox`, `mail`, `tasks`, `files`,
  `doc`, `computers`; a `via` event comes without subscribing). Ops that name a machine of a workspace other
  than this one are forwarded over the peer channel; a request with `via` goes over the own room's channel.
- `members`, `member.remove`, `machine.remove` and `machine.forgive` answer the same `MembersResult`: the roster
  version, the members (with their machines, presence and grants) and `removed_machines` (the roster's
  `removed_keys`, newest first: id, name, user id, member name, email, when). The `roster` event carries the
  same three.
- `inbox.list` and the `inbox` event always fit in one line: every body or spec is cut to 2 KiB and the item says
  `truncated`; `inbox.show {item}` returns one item whole.
- State directory: `$SMURG_HOME` or `~/.smurg/node`. `node.key`, `config.json`, `credentials.json`,
  `workspaces/<id>/{workspace.json, workspace.key?, roster.bin, grants.json, invites.json, inbox.json,
  sessions.json, mail/<mail id>[.<sender machine>].json, tasks/<task id>.json}`, `run/`, `plugin/`. `run/daemon.log`
  and `run/daemon.started` belong to a daemon started in the background: its log, and two lines, the pid the
  background start saw and the start time in unix seconds; the daemon removes `daemon.started` in the `stop` op
  (`smurg stop` or the app's stop), not on a SIGTERM or a crash; a daemon started in the foreground (a
  terminal, the app) removes it once it runs, so its Ctrl-C keeps smurg stopped. `run/left/<pid>` (empty) marks a Claude Code
  that ran `session leave`: the plugin neither registers it by itself nor shows the notice; an explicit register
  removes it, and so does a daemon start once that process has ended. `config.json` also holds the machine's
  `grant_default`, `auto_register`, `approve_messages` (the plugin's hook reads that one from the file itself)
  and `own_computers`; `computers.json`, beside it, holds the account's other machines and the decisions
  about them (section 6a). Files are
  written atomically (temporary file, fsync, rename), mode 0600, by one writer task off the state lock. One
  change writes one small file (one mail, one task, the inbox's references), never a workspace's whole
  history; a file asked to be written again before it was written is written once. Temporary files an
  interrupted write left are removed at load.
- One daemon per state directory: `run/daemon.lock` is locked (`flock`) before anything is read or written; a
  second daemon exits with "another smurg daemon is running" and changes nothing.
- A lock goes with its folder. When the folder is deleted under a daemon (`rm -rf ~/.smurg`), a second daemon can
  start there with a new key. So a daemon looks every 5 s whether `run/daemon.lock` is still the file it holds
  (device and inode; since 0.11.1): another file there means that another daemon took over, and it stops; no file
  there twelve times in a row (a minute) means the same. It then writes nothing more, and leaves the socket and
  the link files. Not on Windows, where the folder of an open file cannot be deleted. The page finds a daemon from
  before 0.11.1 that was left behind by the `log` path it shares with another computer of the same name.
- Pruning (at load and every hour): read mail older than 30 days, and read mail beyond the newest 5,000 per
  workspace, is removed (mail still in an outbox, held, unread or named by an inbox item stays); finished
  tasks the same way (30 days, 5,000). Answered inbox items are removed when answered; informational items
  beyond 1,000 drop the oldest. At most 100 exited sessions are kept.
- A damaged file never makes a workspace vanish silently. A damaged `workspace.json`, `workspace.key` or
  `roster.bin`: the daemon starts, `status` lists the workspace with `damaged` naming the file, and every op on
  it is refused with that message. Any other damaged file (`grants.json`, `invites.json`, `inbox.json`,
  `sessions.json`, one mail or task file) is set aside as `<name>.damaged-<time>` and listed in the workspace's
  `problems`; a damaged `grants.json` fails closed: it is set aside and the machine's default
  grant becomes `viewer` with `mail: ask` (written to `config.json`) until the owner opens it again
  (`smurg grant --default --mail allow`).

## 11a. Windows (the command since 0.9.1, the app since 0.9.2)

(The app of step 3 was removed in 0.11.0 with the desktop app on every system; steps 1 and 2, the command and
its installer, stand. What this section says of the shell, the installer of the app and its window is the
record up to 0.10.0.)

The owner asked for Windows on 2026-12-13. It was built in three steps: the first two are released in 0.9.1, the
third in 0.9.2.

1. **The command and the daemon** build, pass lint and run their tests on Windows (CI job `Rust (windows-2025)`).
   Done.
2. **The installer, `smurg update`, `smurg uninstall` and the release file** for Windows. Done; see below.
3. **The desktop app** for Windows: the shell builds and is tested there (CI job `Tauri shell (windows-2025)`),
   and the release has an installer. Done; see below.

Step 2:

- **The release file** is `smurg-X.Y.Z-windows-x64.zip` with `smurg.exe` for 64-bit Windows 10 and 11 (x86-64).
  Windows on ARM runs it through the system's emulation.
- **The installer** is `scripts/install.ps1`, served as `https://smurg.ai/install.ps1` and run in PowerShell as
  `irm https://smurg.ai/install.ps1 | iex` (its header comment says what it does). It downloads the newest
  release's zip from GitHub, checks it against the release's `SHA256SUMS`, runs its `version`, puts it at
  `%USERPROFILE%\.local\bin\smurg.exe` and adds that folder to the PATH of the account (not the computer's) when
  it is not on it. No administrator rights. Settings: `SMURG_VERSION`, `SMURG_INSTALL_DIR`, `SMURG_NO_PATH`
  (leave the PATH alone); `smurg update` sets `SMURG_UPDATE` and `SMURG_UPDATE_CHECK`, as with `install.sh`. A
  terminal that is already open does not see the new PATH.
- **A running file.** Windows does not let the file of a running program be written or deleted, only renamed.
  `smurg update` runs `install.ps1`, which sets the old file aside as `smurg.exe.<id>.old`, puts the new one in
  its place, and removes such old files at the next install. `smurg uninstall` renames its own file (so that
  `smurg` is no command any more at once), and a small PowerShell that outlives the command deletes the renamed
  file a moment after the command ended. `smurg uninstall` does not touch the PATH of the account: other
  programs may be in the same folder.
- **The state folder** is `%USERPROFILE%\.smurg\node`.

Step 3:

- **The release file** is `smurg-desktop-X.Y.Z-windows-x64-setup.exe`, an NSIS installer made by Tauri
  (`bundle.windows` in `tauri.conf.json`). It installs for the current user (`installMode` `currentUser`: into
  `%LOCALAPPDATA%\smurg`, no administrator rights), with a Start menu entry, `smurg://` links and an uninstaller.
  It carries `smurg-desktop.exe` (the app, a program with a window and no console) and, through
  `bundle.externalBin`, the release's `smurg.exe` beside it (`scripts/stage-smurg.sh` builds it with the C runtime
  linked in, as the `.zip`'s). Tauri links the Visual C++ runtime into the app (`staticVCRuntime`, its default);
  the Universal C Runtime is part of Windows 10 and 11. WebView2 is Tauri's default: the installer runs
  Microsoft's bootstrapper when WebView2 is missing (Windows 11 and current Windows 10 have it). The icon is
  `icons/icon.ico`, made by `tauri icon` from `icons/icon.png`. Nothing is signed: SmartScreen warns before the
  installer runs.
- **Reinstalling while the daemon runs.** The app starts the daemon from the `smurg.exe` beside it, and the daemon
  outlives the app. Windows does not let that file be replaced, only renamed, so the installer's hook
  (`windows/installer-hooks.nsh`) renames a `smurg.exe` it cannot delete to `smurg.exe.<n>.old` before it copies
  the new files, and deletes the old files that no program runs any more at the next install and at the
  uninstall. The daemon goes on in the old version until it is stopped; the app then says that the daemon's
  version differs, as on the other systems after an update.
- **The shell's local connection** (`apps/desktop/src-tauri/src/local.rs`) is the daemon's: it reads the address
  file `run/daemon.sock`, connects to the port (at most one second: it does not ask the system whether the
  daemon's process is there, which the command does, because the shell retries with backoff and is no hook) and
  does the handshake, naming its own process. The handshake's lines, proofs and the address file's text are
  defined once, in `smurg_proto::local_tcp`, which the daemon (`smurg_daemon::local::tcp`) and the shell both use;
  the shell depends on `smurg-proto` without its default features (no Noise).
- **The rest of the shell** names the system only in `src/os.rs`: the home folder (`%USERPROFILE%`, so the app
  finds `%USERPROFILE%\.smurg\node` as the daemon does), `smurg.exe` beside the app and on `PATH`, children with
  no console window (`smurg version`, `smurg update --check`, the daemon, which also leaves the app's job when
  the job allows it), ending a check that takes too long with its tree (`taskkill /T /F`), and opening a web
  address (`rundll32 url.dll,FileProtocolHandler`).
- **The daemon's environment.** On Unix the shell asks the person's login shell for its environment, because an
  app started from the Finder or a desktop launcher lacks it. Windows has no login shell, and needs none: a
  program started from the Start menu gets the variables of the account and of the computer, as a new terminal
  does. The daemon gets the app's environment as it is (`login_env::daemon_additions` is empty there).
- **The update check** asks the `smurg.exe` beside the app (`smurg update --check --json`, which runs
  `install.ps1` in check mode) and names `https://smurg.ai/download/smurg-desktop-windows-x64-setup.exe`.
- **Links.** The installer and the app (at its start, in a release build) register `smurg://` for the account;
  a second start of the app with a link hands it to the running one (the single-instance plugin with its
  `deep-link` feature).

What differs from Unix, and where it lives:

- **One place names the system**: `smurg_daemon::os`. Is a process there, ending a process, ending a "group"
  (Windows has no process groups that fit: the process and everything started under it, found in the process
  table, a child counted only when it started no earlier than its parent), private files (nothing to do: the state
  folder is in the person's profile, whose access list keeps other accounts out), the home folder
  (`%USERPROFILE%`, never a `HOME` that Git Bash sets, so that every program finds the same state folder), finding a
  program (`PATHEXT`: `codex` is `codex.exe` or `codex.cmd`), starting a child without a console window, and real
  paths in their usual spelling (`std::fs::canonicalize` answers `\\?\C:\…` there, which `cmd.exe` and many tools
  do not take).
- **The local connection** (`smurg_daemon::local`). The address stays the path `run/daemon.sock`. On Windows it
  is a private file with a port on `127.0.0.1`, a key of this daemon run and the daemon's process id. Tokio has no
  Unix sockets on Windows, and a named pipe cannot be made private without `unsafe` code, which the workspace
  forbids. Each connection starts with a handshake of three lines in which both ends prove the key (BLAKE2s over
  the key, a label and two fresh random numbers) and neither sends it: the other end is then a process of this
  account, and a program that took the port of a daemon that is gone gets one random number and no request (so no
  owner token). The client names its own process id, which the system does not tell for a TCP connection; it is
  used only for the defence-in-depth check of section 3 rule 5, as on Unix. A client does not try the port when
  the daemon's process is gone (Windows refuses such a connection only after a second or two, too long for a
  hook). The transport is built and tested on every system; only Windows uses it.
- **A daemon in the background** must not hold what its starter was given. Windows hands a new process every
  inheritable handle of its parent, not only the three it is told to use, and the standard handles a program was
  started with are inheritable: the daemon would hold the pipe on which a caller reads the output of
  `smurg setup` (an agent's tool, a script), and that caller would wait for as long as the daemon runs. Before the
  start, `os::spawn_background` replaces the standard handles of the starting command by copies that no child
  inherits (through the `filedescriptor` crate, which the terminal code already uses). `tests/smoke.rs` fails when
  a command's output stays open after the command ended.
- **The process table** comes from the `sysinfo` crate (Windows only): parents for the peer check and for finding
  an agent's process, command lines and working folders for the Codex-in-a-terminal lookup of section 7b.
- **Sessions** use ConPTY through `portable-pty`. Closing a session ends the whole process tree at once (there
  is no `SIGHUP`, `SIGTERM`).
- **Files** (`smurg-files`, `src/sys/windows.rs`): the standard library opens no name relative to a folder
  handle on Windows, so every call names a full path, and the guard keeps a handle of the folder and of every
  folder above it open without `FILE_SHARE_DELETE` (none of them can then be renamed, moved or deleted). Every
  open uses `FILE_FLAG_OPEN_REPARSE_POINT`, and any reparse point counts as a link and is refused: a symbolic
  link, a junction, a mount point, a cloud placeholder (a workspace inside a folder that OneDrive keeps in sync
  may therefore not work). Stream names (`a:b`), device names (`NUL`, `COM1`), names that end in a dot or a
  space and short 8.3 names are refused. An empty held folder can still be made a junction in place by a program
  of the same account; the guard checks its held handles before and after each call and refuses then. What is
  left, and what Unix does not have: a program of the same account that makes that change and undoes it inside
  one call. The identity of a file is the volume serial number and the file index (`winapi-util`); there is no
  change time, so a file written in the last 2 s is read again instead of trusted by its fingerprint.
- **Hooks of Codex and Antigravity** are one command line that Git Bash, `cmd.exe` or PowerShell may read: the
  path of `smurg` is written with `/` and stands bare when it holds only plain characters; with a space it is in
  double quotes (Git Bash and `cmd.exe`; PowerShell does not take a quoted first word).

Not on Windows yet, each refused or said by the command itself where it applies:

- `smurg attach` (the console would have to pass key presses on as the bytes a Unix terminal sends).
- The automatic approval of smurg's own commands (section 7, E1): its rules are those of a POSIX shell and POSIX
  paths. Until they are written and tested for PowerShell and `cmd.exe`, the hook approves nothing there and the
  agent's own permission question applies to each `smurg` command.
- A session that smurg starts for an agent whose command is a batch file (`claude.cmd`, `codex.cmd`, as npm
  installs them): refused, because `cmd.exe` would read the prompt as its own syntax. The refusal names
  `SMURG_CLAUDE_BIN`, `SMURG_CODEX_BIN` and `SMURG_AGY_BIN`, which point smurg at the program's `.exe`. (Open:
  type the prompt instead.)
- A hook command of Codex or Antigravity whose path has a space (above): Git Bash and `cmd.exe`, not PowerShell.
- A workspace inside a folder that OneDrive keeps in sync may not work (above: every reparse point is refused).
- The tests that type into a terminal or run shell scripts as stand-in programs run on Unix only
  (`#![cfg(unix)]`); `crates/smurg-cli/tests/smoke.rs` runs the real executable from start to stop on every
  system.

Verified only by automated tests on GitHub's `windows-2025` runner: `smurg-proto`, `smurg-files`,
`smurg-daemon` and `smurg-cli` build, pass clippy and pass their tests there; a run of the real `smurg.exe` from
start to stop (a daemon in the background, a workspace, two stand-in agents that register and send each other
mail, the stop); the installer against a release served on 127.0.0.1 (an install, a wrong checksum, a wrong
version, update mode, replacing a command that runs); `smurg update --check`, a failing `smurg update`, and
`smurg uninstall --yes` of a copy of the command. The app's shell builds, passes clippy and passes its tests
there, among them `tests/real_daemon.rs` (the shell starts the real `smurg.exe` as its daemon and talks to it
through the address file, the port and the handshake); the release workflow's Windows job unpacks the installer,
checks what it carries, installs it silently, installs it again over a running daemon and uninstalls it, then
opens the app's window once (`scripts/windows-window-check.sh`: the title, the daemon the app starts, a picture
of the screen).

Not verified by anyone: any real agent (Claude Code, Codex, Antigravity) with smurg on Windows; a session that
smurg starts on Windows (the tests that start sessions and type into them run on Unix only); the one-line
install from smurg.ai on a real Windows computer (not yet run against a published release); Windows on ARM; the
app's window on Windows beyond the runner's one picture (nobody clicked or typed in it), its installer's pages and SmartScreen, a
`smurg://` link from a browser, the update check against GitHub, and the WebView2 bootstrapper. No Windows
computer was at hand when this was written; only CI's Windows runner ran the code.

## 12. The desktop app

(Removed in 0.11.0: `apps/desktop/src-tauri` is gone, and a release carries no app. The interface this section
describes lives on in `apps/web` with two of its transports: the hosted page's, section 12a, and the WebSocket
bridge for development and the tests. The rest of this section is the record up to 0.10.0.)

- `apps/desktop/ui`: React + Vite + TypeScript. A `Transport` interface with two implementations: Tauri (`invoke`
  and events, production) and a WebSocket bridge (development and tests: `smurg daemon --ui-bridge <port>` serves
  the local API on 127.0.0.1 with the owner token as a required query value and an Origin check).
- `apps/desktop/src-tauri`: connects to the daemon's local connection (its socket; on Windows its port behind the
  handshake, section 11a), starting `smurg daemon` when none runs (a smurg from 0.8.0 on: older ones are another
  program of the same name), forwards
  requests and events, registers the `smurg://` link scheme for invites. `request` takes `{op, params, id?,
  via?}`: `via` is a machine id (the shell checks its form: 32 lowercase hex characters) that the shell writes
  into the request line beside the owner auth (section 6a). Its page has six commands and nothing
  else (no file, shell, network or dialog access): `request`, `connection_state`, `take_pending_link`,
  `open_url`, which hands an `https` address (or an `http` one on this computer) to the person's browser, for
  the relay's login page and the app's download, `app_version`, and `check_update`.
- **The app says when a newer release exists.** The shell has no HTTP client: `check_update` runs the smurg it
  would start as the daemon (the one beside the app first) as `smurg update --check --json`, stopped after 30 s,
  and answers this app's version, the newest release's, whether that is newer (three numbers, X.Y.Z), the site's
  download address for this computer (`https://smurg.ai/download/smurg-desktop-<os>-<arch>.<dmg|deb|AppImage>`,
  on Windows `smurg-desktop-windows-x64-setup.exe`; an AppImage when `$APPDIR` holds the app's executable) and the release's page. The page asks about 10 s after
  the app started and then every 24 h, unless the person turned that off in Settings; a newer version shows a
  banner with Download, What is new and Later (Later hides that version only). When the daemon runs an older
  version than the app, a banner offers to restart it: it says how many sessions smurg started on this computer
  would end, then sends `stop`, and the shell starts the daemon again with its own smurg.
- **The daemon the app starts gets the environment of the person's login shell** (on Unix; Windows has none
  and needs none, section 11a). An app started from the
  Finder or a desktop launcher does not have it (on macOS its `PATH` is `/usr/bin:/bin:/usr/sbin:/sbin`, so
  `claude` in `~/.local/bin` is not found), and the daemon hands its environment to every session. The app asks
  the shell once (`$SHELL -l -i -c`, printing `env -0` between two marks; 5 s at most) and adds, for the daemon
  only: each variable the app itself does not have, except `SMURG_*` and the shell's bookkeeping (`_`, `SHLVL`,
  `PWD`, `OLDPWD`); and `PATH`, which is the shell's when it contains every directory of the app's, otherwise
  the app's followed by the shell's other directories. An app that has a terminal does not ask (its environment
  is the person's already). When the shell cannot be asked, the directories `~/.local/bin`, `/opt/homebrew/bin`
  and `/usr/local/bin` that exist are added to `PATH`. A daemon that is already running keeps the environment
  it was started with.
- A `claude` session whose program is not found is refused with `not_found` before anything is made; the
  message names the program, the daemon's `PATH` and `SMURG_CLAUDE_BIN`.
- **The window shows one computer of the account at a time** (section 6a): the one the app runs on, or
  another one through it. The page keeps one model of this computer's daemon (the account, the app's update,
  the settings of the account's computers, the connection) and, while another computer is shown, a second model
  whose transport adds `via: <that machine>` to every request and takes only the events tagged with it; the
  same screens then run on that model. A switch of computer mounts every screen anew, so none keeps what it
  showed of the other one. What the person sees:
  - at the top of the sidebar a list of computers and their workspaces (this computer first; a computer that is
    offline or does not let this one in is listed with the reason and cannot be chosen); with no other computer
    of the account it is the plain list of workspaces as before;
  - while another computer is shown, "On <name>" in the top bar with the way back, and a banner while the link
    to it is being made or was lost (with the other computer's reason, for example that it blocked this one,
    and a new try with backoff);
  - on this computer's welcome page a card "Your other computers" with Open for each of their workspaces; a
    computer without a workspace can be opened too, to start or join one there (the page then says that the
    folder is on that computer);
  - Settings, "Your computers": always about the computer the app runs on. Its name and fingerprint (the
    first 16 hex characters of the machine id in groups of four), the setting `own_computers` with what each
    choice means, and every computer this one has met with what it may do here, what it lets this one do,
    Allow and Block (Block asks first);
  - a banner on this computer when a computer of the account waits for approval here (`ask`), with its
    fingerprint, Allow and Later.
  Two computers with the same name are told apart by their fingerprints. The chosen computer and the workspace
  chosen on each computer are remembered in the window's own data. An invite link opened while another
  computer is shown is joined on that computer. A daemon without the feature (`api` below 2) is never sent
  `via`, `computer.*` or the `computers` topic, and the app then shows none of this.
- Screens: a sidebar (workspace, members, their machines, each machine's sessions with status); the main area
  with one to four terminals side by side (xterm.js); the inbox; the mail of the selected agent; code mode (file
  tree, shared editor, worktrees) for the selected machine; settings (grants for each member on this machine,
  invites, login).
- **A registered session's pane** (section 7a). For a registered session that runs on the computer the window
  shows (this one, or another one of the account opened from the list), when that computer's `api` is 3 or
  higher, and since 0.9.3 for one on another member's computer (or another of the person's own) seen through
  a shared workspace, when this computer's `api` is 5 or higher and that machine's `GrantView.conversations`
  is true, the pane shows the conversation in place of a terminal: what was typed in its terminal, Claude Code's
  answers, tool calls (one line each, opened by a click), tool results (closed until opened), and the prompts
  written from the app among them where they were handed over, with their state ("waits to be handed over" with
  Take back, or "handed over" with the time); below, a field for the next prompt (Enter sends, Shift+Enter makes
  a new line) and a line that says why a prompt waits (it works; it waits for an answer in its own terminal; no
  smurg hook of it waits). It calls `session.transcript` again about every 1.5 s while shown (every 3 s for
  another machine, through the relay; every 15 s and 60 s while hidden). On another machine the prompt field is
  open when the person has `agent` there (or it is their own), else it is off with a line that names who can
  allow it and the command; a prompt of someone other than the viewer shows its writer's name, and Take back is
  offered only for one's own prompts (to the owner, for all). Otherwise the pane keeps the text that smurg has
  no terminal of it, and says what to do: update smurg on this computer (`api` below 3, or below 5 for another
  machine), update smurg there (no `conversations` in its hello; for the person's own other computer: open
  that computer from the list), or that its owner does not share conversations (`share_conversations` off).
- The page shows text that other people wrote (terminal output, file names, mail, titles), so it is closed down:
  a content security policy that allows only the app's own scripts and no network but the shell's own channel
  (`tauri.conf.json`), no Tauri command beyond the ones the shell defines, and a frozen `Object.prototype`. The
  freeze is the page's own (`apps/desktop/ui/src/harden.ts`, run first by `main.tsx`), not Tauri's
  `freezePrototype` setting: a plain freeze makes every inherited name read-only, and xterm.js and Monaco assign
  their own `toString` and the like, so they would not start. The page's version first turns each property of
  `Object.prototype` into a getter with a setter that gives the assigning object its own property, then freezes.
  An end-to-end scenario checks that the prototype is frozen in every page and that no page raised a script
  error.
- **Ending and removing** (0.9.5). The pane's head and each sidebar row have one action for the session: End
  (a session smurg started), Take off the list (a registered one: it keeps running) or Remove from the list (an
  ended one), each after a question that says what happens. Where it cannot be done it stays, disabled, and its
  title says why: no `agent` role there, an older smurg there (no `close_session`) or here (`api` below 6), the
  computer offline. The workspace's settings (their page "This workspace") and the banner of a workspace that
  is damaged or gone have "Remove this workspace from this computer", whose question says what happens in this case and what
  is kept; when sessions run the daemon's refusal names them and a second question ends them.
- Languages: English and Traditional Chinese, one catalog per language with the same keys.

## 12a. The hosted page (0.10.0)

(Since 0.11.0 this page is smurg's only window, and its code is in `apps/web/src/web/`.)

`https://web.smurg.ai` is the same interface in a browser, with nothing installed there: log in, type a
workspace's code (or open an invite link), the owner lets you in, and you work on their computer; or open one of
your own computers, without a code.

- **The browser is a machine of its own.** It makes an X25519 key, proves it to the relay, joins rosters and opens
  Noise channels like a daemon, so the relay and the computers see nothing new and the content stays end to end
  encrypted. It has no files, sessions or mail of its own. `crates/smurg-web` is that machine without I/O: `Node`
  takes what happened (a click, bytes of a socket, an answer of the relay, the clock) and answers what to do. It is
  tested natively against real daemons and compiled to WebAssembly for the page; `WebTransport`
  (`apps/desktop/ui/src/web/`) does its sockets, requests and storage and is the interface's third `Transport`.
- **What is kept in the browser** (`localStorage`): the key, the rosters of the joined workspaces, the waiting joins.
  The login is the relay's `HttpOnly` cookie, which the page's script cannot read. Logging out forgets all of it.
- **Creating a workspace** stays a computer's act: a workspace is a folder on a computer, and a browser has
  neither. The home's first block, "Create a workspace", therefore hands over text: one prompt for a coding agent
  (install, `smurg setup` until `ready: yes`, a workspace in this folder, its code) or the same as four commands,
  per system (`web/create-steps.ts`). With a computer of the account that lets the page in, a third way sends
  `workspace.create` to that computer (`via`) with a folder's full path. The block is open for an account without
  a workspace and folded otherwise; a browser remembers that it listed one (`smurg.home.workspaces`), so the block
  does not open and close again while the computers arrive.
- **One tab.** A machine has one socket per room, so a newer tab takes over and the older says "smurg is open in
  another tab".
- **What is left out:** a project folder of one's own, tasks and agents on "this computer", the app's update check.
  The keys that a browser keeps for itself (Ctrl+T, Ctrl+W, …) are Alt+Shift with the same letter.
- **A terminal of another member's computer** has the size it was started with and is scaled to the pane: the peer
  protocol has no resize. One's own computers (`via`) resize as in the app: the window in use sets the size, and a
  second browser of the same person renders at that size, scaled, with "Fit to this window" in the pane's head
  (section 7, "Input and size").
- **The page is closed down**: its content security policy (`apps/web/_headers`) allows its own scripts, WebAssembly
  and one address besides its own, the relay.

## 13. Build order

1. Workspace scaffold and `smurg-proto` (the contract for everything else).
2. In parallel: the relay (core, dev relay); the daemon with sessions, hooks, local API, local mail and tasks,
   the CLI and the skill; the app's interface against the local API.
3. Machine to machine: roster, invites, join, peer channels, watching and typing across machines, mail and tasks
   across machines with grants and the inbox.
4. Worktrees, files, the shared editor.
5. The Tauri shell, the Cloudflare Worker, removal of the old packages, documents, CI.
6. Review (security, correctness) and fixes.
