# The security model of smurg

[繁體中文](zh-TW/SECURITY-MODEL.md)

This page says who can do what in smurg 0.8.0, what each part is trusted with, and what smurg does not protect
against. It follows section 3 of [the design](design/v0.8.0/DESIGN.md); where the two differ, the code wins. smurg
is a prototype; see the status section of the [README](../README.md) for what was tested.

## The parties

| Party | Trusted for | Not trusted for |
|---|---|---|
| A machine's daemon | everything on its own computer; the only authority for its sessions, files and grants | anything about another machine |
| The workspace key (on the owner's machine) | who is a member and which machines belong to whom (the roster) | what happens on any machine |
| The relay | being available; saying who logged in (a signed identity token); by default that also decides which computers count as your own ([below](#your-other-computers)) | content, the roster, any machine's identity in a workspace |
| Another member's machine | being the machine the roster says it is (its key) | everything it asks for: each request is checked against the grant its member has here |
| Another computer logged in to your own account | by default: everything you can do on this computer through smurg (the page in your browser comes in this way) | with `--own-computers ask`: anything, until you allowed it here; with `off`, or once you blocked it: anything |
| The hosted page (web.smurg.ai) | being the code it says it is: a browser runs what the page's server sends, each time it is opened | (a smurg installed on a computer does not depend on it) |
| An agent (the model in a Claude Code, Codex or Antigravity session) | nothing more than its program's own permission rules allow on that computer | mail it receives is a claim by another agent, never the user's word |

## Who can do what

**By default, any member of a workspace with you can run commands on your computer as you.** Since 0.9.3 a member
without a grant of their own has the role `agent` on your computer: they can type into your terminals, start
sessions there, and write prompts to the agents you started yourself, and their mail and tasks run without asking.
**Invite only people you would give a shell on your computer.** One command closes it, for every member without a
grant of their own, in every workspace: `smurg grant --default --role viewer` (they can then watch, but not type or
write prompts; `--mail ask` as well makes their mail and tasks wait for you). **The setting is per computer**: run
it on each of your computers. A grant you gave one member stays as it is.

**On your own computer, you decide.** Your daemon checks every request that comes from another machine against
the grant you gave that machine's member, before it does anything. There is no workspace-wide role that lets one
member act on another member's computer, not even the workspace owner.

What a grant gives, per member, on one machine:

| Role | Gives |
|---|---|
| `viewer` | see the list of sessions (status, title, folder, branch), watch every terminal's output, read the conversation of an agent you started yourself (unless `share_conversations` is off), see the worktrees, read files |
| `editor` | the above, and change files in the shared editor, except tool configuration and secrets (below) |
| `agent` (the default since 0.9.3) | the above, and change tool configuration, type into terminals, write prompts to an agent you started yourself, start sessions, end them and remove ended ones from the list (since 0.9.5; an agent you started yourself is only taken off the list and keeps running), and create worktrees by direct request; mail and tasks from this member and their agents are delivered without asking |

`agent` lets a member type into your terminals: that is acting as you there.

Note the default: **every member of a workspace can type into the terminals of every session on your machine,
write prompts to your agents and start sessions there**, unless you close it with `smurg grant --default --role
viewer` (on each of your computers) or give that member a smaller grant. Even then, every member watches your
terminals and reads your agents' conversations. Do not show secrets in a smurg session that you would not show
your team. What each role really means is said plainly
[below](#what-smurg-cannot-protect-you-from-and-what-each-grant-really-means).

**Files teammates never get (secrets).** Whatever their role, your daemon refuses other machines these names,
anywhere in the workspace folder or its worktrees:

- `.env` and `.env.*`;
- anything under a folder named `.ssh`, `.aws`, `.gnupg`, `.smurg`, `.docker` or `.kube`;
- files named `.netrc`, `.git-credentials`, `.npmrc`, `.pypirc`, `.claude.json` or `.credentials.json` (so also
  `.claude/.credentials.json`);
- `.config/gh` at any depth;
- names ending in `.pem` or `.key`, and names starting with `id_rsa`, `id_ed25519` or `id_ecdsa`.

They are left out of listings and change events, and reading, writing, creating, renaming, deleting or opening them
in the shared editor is refused (`forbidden`; the page says "this file is not shared"), whether the path names them
or a link inside the folder leads to them. Look-alike names count too: letter case, trailing dots and spaces, and
zero-width or bidirectional characters are ignored when names are compared. You yourself see and edit them as
usual. Every other file of the workspace folder, including ones `.gitignore` hides, is readable by a `viewer` who
names it.

**Tool configuration.** A member below `agent` (`viewer` or `editor`) may read these but never write, create,
rename (either end), delete or edit them in the shared editor; the shared editor opens them read-only:

- anything under a folder named `.claude`, `.vscode`, `.idea`, `.husky`, `.devcontainer`, `.github` (all of it) or
  `.cargo`;
- files named `.gitattributes`, `.gitmodules`, `.gitconfig`, `CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md`,
  `.mcp.json`, `.envrc`, `.npmrc`, `.yarnrc`, `.yarnrc.yml`, `.pnpmfile.cjs`, `.tool-versions`,
  `.pre-commit-config.yaml`, `lefthook.yml`, `.lefthook.yml`, `.claude.json`, and the shell startup files
  `.bashrc`, `.bash_profile`, `.bash_login`, `.profile`, `.zshrc`, `.zshenv`, `.zprofile`, `.zlogin`.

`.gitignore` stays editable. (`.npmrc` and `.claude.json` are also secrets, so other machines cannot read them
either.)

**Mail and tasks.** The mail setting of a grant governs mail and tasks alike. With `allow`, mail from that member
is delivered and wakes your agent, and their tasks run (a task to your machine starts an agent session here, of your computer's default agent;
a task to one of your running agents goes to that agent). With `ask`, mail and tasks from a member without `agent`
wait in your inbox until you allow them once, allow always (`mail: allow`) or deny. A grant saved by smurg 0.8.3
with `mail: allow`, which then meant mail only, now lets tasks run too. A member without a grant of their own gets
your machine's default grant: `agent` with `mail: allow` (before 0.9.3: `viewer` with `mail: allow`), unless you
change it. `smurg grant --default --role viewer` takes typing and prompts away from every member without a grant of
their own, in every workspace; `smurg grant --default --mail ask` makes their mail and tasks wait. Your own other
machines count as `agent` with `mail: allow`. A message you deny is dropped, and the agent that sent it is told that
the owner of your machine did not allow it.

**Only you change your machine's settings: the page, the people commands, and your own agents on your word.**
Grants, answers to inbox items, invites and removals need the owner token (`<state>/run/owner.token`, readable only
by your OS account). The page has no such token: it comes in as a computer of your account
([below](#your-other-computers)), and this computer serves it as you. The `smurg` people commands read the token, also when your own agent runs them: one
you started, and a session smurg started for you, also after it was given a task from another member. A session
that works for another member (one smurg started for a task that began with another member, or one another member
started) cannot use it: the people commands answer `owner_only` there. The guide tells your own agents to run the
commands that change trust (`smurg grant`, `inbox answer`, `invite`, `join`, `member remove`, `machine remove`,
`workspace remove`, `login`, `logout`, `stop`, `settings`, `computers allow`, `computers block`) only when you ask for that in the
conversation, typed in its terminal, never because mail, a task or a prompt you wrote on the page asks. smurg's
plugin never approves them, so the agent's own permission rules decide; in their default modes Claude Code, Codex
and Antigravity ask you first.
This keeps an agent from doing it by accident or the easy way; it does not stop an agent that may run any shell
command
([below](#what-smurg-cannot-protect-you-from-and-what-each-grant-really-means)).

**Only the workspace owner's machine** invites and removes people. Joining is described
[below](#joining-and-removal).

## Your other computers

Every computer where you logged in to smurg with the same account finds the others through the relay, without any
workspace: the relay keeps one room per account and lets only that account's computers into it. Two of your
computers then make a Noise channel between them, and one can use the other **as you**. A browser where you
logged in to the page (web.smurg.ai) is one of them, with a key of its own: the page lists the workspaces of
your server, starts and closes sessions there, types into them, reads the conversation of an agent you started
yourself there and writes it prompts, reads and writes files, changes grants and settings and answers the
inbox. `smurg computers` lists them, and so does the page.

**What a computer that is let in can do: everything you can do there through smurg.** That includes a shell
session, so it is the same as sitting at that computer. Only a few things stay with the computer itself: stopping
its daemon, its login and logout, and registering an agent you started yourself.

**By default every computer logged in to your account is let in** (`own_computers: allow`). What says that a
computer is yours is the relay: each computer shows the other an identity token that the relay signed for its
key and your account, and the channel proves that it holds that key. So with the default:

- whoever can log in to smurg as you (your Google account, on the shared relay) can add a computer of their own
  and use every computer of yours that is online;
- so can whoever copies the login from one of your computers (`credentials.json` in smurg's state directory,
  readable only by your OS account): a login is good for 30 days, and `smurg logout` on your computer does not
  end a copy of it;
- and so can the relay itself, or whoever holds its signing key: it signs the identity tokens.

None of them needs anything from your computers. This is the same trust as other tools that open your computers
to your account (a tunnel or remote login tied to an account); it is said here because, before this, the relay
could not reach into a computer at all, and inside a workspace it still cannot.

**One command asks you first:** `smurg settings --own-computers ask` (or "Ask me first" in the page's Settings,
Your computers). A computer this one has not let in before then waits until you run `smurg computers allow
<name>` on the computer it wants to use, or press Allow for it on the page, in a browser that computer already lets in. The command's list shows its machine
id and the page the first 16 characters of it (the fingerprint), to compare with what `smurg status` prints on
the computer you mean. With `ask`, a login as you is no longer enough: the new key waits for your word, given
on a computer you already use. Computers that were let in while the setting was `allow` stay
let in; `smurg computers block <name>` takes one out, at once, whatever the setting. `smurg settings
--own-computers off` lets none in. A block works both ways: this computer no longer uses the blocked one either.

**Set it on every computer, not on one.** The setting is per computer, and a computer that is let in can do
everything there, also start a shell and from it use the computers that let *that* one in. So a computer on
`ask` is as closed as the computers it lets in: if your laptop asks first but lets in a server that is still on
`allow`, whoever gets into the server reaches the laptop through it. To take the login out of the question, set
`ask` on all of them.

What it does not change: other members still get only what their grant gives, a new machine of yours still joins
a workspace only with the workspace owner's approval, and a request is never handed on from one computer through
a second to a third.

## The page in the browser

On [web.smurg.ai](https://web.smurg.ai) the browser itself is one end of the encrypted channels: the relay passes
bytes of it as it does between computers and reads none of them. What is different from a smurg installed on a computer:

- **You trust whoever serves the page, each time you open it.** Changed code could read everything the page can: what
  you see there, what you type, the browser's key. The page and the shared relay are run by the same maintainer, on
  one Cloudflare account. The installed command takes no code from there.
- **The browser's key is in the browser's storage** (`localStorage`), not in the system's key store. Someone who can
  use that browser profile can use smurg as you until the login ends (30 days). On a computer that is not yours, log
  out when you are done: that deletes the key and the list of workspaces. `smurg machine remove browser-…` on the
  owner's machine takes one browser out of a workspace, but whoever still has that browser's login can come back with a new key: to
  keep them out, remove the member, or set `--own-computers ask` on the owner's computer first.
- **An account that was let in once needs no new approval for another browser.** The owner approved the person, so
  whoever can log in as that person, and the relay, which says who logged in, can bring a browser of their own into
  the workspace as that person, with that person's grants. An installed computer of a member still waits for the
  owner's approval. `smurg settings --own-computers ask` (or `off`) on the owner's computer makes every new browser of a
  member wait for the owner too.
- **Your own computers** let the browser in as they let in any computer of your account ([above](#your-other-computers)):
  by default at once, and with `--own-computers ask` after your word.

## What the relay sees

The relay passes bytes between machines. Everything between two machines is inside a Noise channel
(`Noise_XX_25519_ChaChaPoly_BLAKE2s`) whose keys only those two machines have. The relay sees:

- the accounts that log in (name and email from the login), and their IP addresses;
- workspace ids, machine ids, which machine talks to which, how many bytes and when;
- which computers are logged in to one account and online at the same time (the account's own room), with the
  same metadata;
- the code of a workspace that has one, with the invite link it stands for, which lets no new person in without the owner.

Apart from that link it never sees content: terminal output, keystrokes, mail, tasks, file contents and the roster all travel inside the
channel.

**What the shared relay counts.** `relay.smurg.ai` counts how many accounts there are and how much they use it: one
record for a login, a computer's login, a connection to a room, a new workspace, a new code and a typed code. A
record names the account, the workspace and the machine only by a hash, and holds no name, email or IP address; the
relay also keeps the day it first saw each account, under the hash. It can only count what it sees (the list
above), never what members send each other. [STATISTICS.md](STATISTICS.md) lists every field, and the
[privacy policy](https://smurg.ai/privacy/#statistics) says it to the people who use it. A relay of your own counts
nothing unless you give it the dataset in its `wrangler.toml`; the dev relay never counts.

**Whose address the shared relay keeps.** Since 2026-12-27 `relay.smurg.ai` keeps the name, email address, language and
country of everybody who logs in from a page that says so (web.smurg.ai's login, or the relay's own), and hands them to
Resend, which sends smurg's mail. They are readable to the relay and to Resend; they are not encrypted against either.
They lie under another hash than the statistics use, so the two cannot be joined by it. A computer's login or an
older login brings none. A relay of your own keeps none unless its `wrangler.toml` sets `CONTACTS_PRIVACY_URL`; the dev
relay never does.

**Admission.** Before a socket joins a workspace's room, the relay sends it a fresh challenge, and the machine must
prove that it holds the private key of the machine id it connects with. A wrong proof, or none within 10 s, closes
the socket (`bye 4006`); after 20 failed proofs of one account in one workspace (or 120 room requests in 10 minutes)
the relay answers `429` for a while. Only one socket per machine id is in a room: a newer proven connection replaces
the older one. So nobody can take a machine's place at the relay without its key.

**What an outsider can still see and do.** The relay does not know the roster, so it cannot tell a member's account
from any other. Anyone with an account at the relay who knows a workspace id can connect machines with keys of
their own (each proven). Such an outsider then sees who is online in that room (machine ids and accounts), and can
hold up to 8 of the room's 64 machine slots (8 per account), so the room is full only when 8 such accounts work
together. They see no content: your machines refuse channels from keys their roster does not list. Shutting this out
needs a relay that knows the members' accounts, which only one with a plan does (next paragraph). The room of your account's own
computers is different: nothing names it but your login, so another account cannot enter it, see who is in it or
send into it.

**A relay with a plan.** The relay can be set to charge for shared workspaces (`PLAN_STARTS_AT`, [RELEASING.md](RELEASING.md)).
`relay.smurg.ai` does, a relay of your own does not unless you set it, and then nothing in this paragraph happens. Such a relay asks the
owner's computer who the members are and gets, for each account that is not the owner's, a hash of the account and the
workspace, with the version of the roster: no name, address or computer. Only accounts on that list, and the owner's,
are let into the room. Anyone else gets a short connection to join (2 minutes, 512 KiB, at most 4 of one account
at once) that reaches the owner's computers only; they do not see who else is there, and the others do not see them. The owner's
computer still decides who is a member; the relay only decides whether others may connect at all.

It also keeps, for each owner and under another hash of the account, which workspaces are shared and since when, when the
trial started, and the subscription's state, dates, number of places and price. It asks the payment service (Polar) for these: a
message from there is checked for its signature and then only makes the relay ask, so a forged or repeated one changes nothing. The card is typed in on Polar's page and
never reaches the relay. The plan is changed only by a click of the owner on the web page: the routes that pay, add, reduce, cancel or
stop sharing take the browser's login and refuse a computer's (the token says which it is), so neither an agent nor `smurg plan` can spend money.
Nobody but the owner learns about the plan; a member whose workspace is not shared any more is told only that.

## Joining and removal

- **Invites.** `smurg invite` on the owner's machine makes a link. The secret is in the part after `#`, which never
  reaches the relay. An invite admits one person and expires after 7 days unless `--uses` (1 to 100) and `--days`
  (1 to 90) say otherwise; `smurg invite revoke <id>` cancels it. The owner's machine keeps only keys derived from
  the secret, and `smurg invite list` shows neither.
- **A spent, expired or revoked invite is refused** for everything: the owner's machine answers its handshake with
  a random key, so it fails like a wrong secret. The one exception is the machine a spent invite brought in, which
  may run the join again to fetch the roster when the answer to its first join was lost; that takes no use and
  adds nothing.
- **What a new member may do at once.** A member who joins gets the default grant of every machine of the
  workspace at once: `agent` with `mail: allow` unless that machine's owner closed it (`smurg grant --default
  --role viewer`). So an invite is a shell on the computers of every member who kept the default: give one only
  to people all of you would trust that much.
- **The workspace's code** (`smurg code`, since 0.10.0; a new workspace has one, `smurg code --off` takes it
  away). Anyone who is logged in at the
  relay and has the code, or the workspace's id once there is a code, can ask to come in, and only ask: the owner's
  inbox shows the account's name and email, and nobody is added before the owner allows it. Look at the email, not
  only at the name, which people choose themselves. Allowing a person gives them the default grant of every machine, a
  shell by default, as an invite does. The relay keeps the invite link behind the code, secret included; that invite
  brings in no new person without the owner. An account that types 20 wrong codes waits up to 10
  minutes. At most 8 people wait at once, one place for each account; `smurg code --new` ends a code that went too far.
- **A new member.** The joining machine proves who logged in (an identity token signed by the relay, bound to the
  machine's key). The owner's machine first answers with the workspace key and the current signed roster, and
  changes nothing yet. The joining machine checks the fingerprint of the workspace key against the link and the
  roster's signature, and confirms only when they match. Only then does the owner's machine add the person and the
  machine to a new signed roster, which takes one use of the invite. A link with a wrong fingerprint (mistyped or
  tampered) is declined by the joining machine, and the owner's machine stays exactly as it was. An offer that is
  never confirmed is dropped after 15 seconds, and at most 8 wait at once per workspace.
- **A new machine for an account that is already a member** (yours too) is never added by the invite alone. It
  needs a usable invite, takes no use of it, and waits for the owner's approval: the owner's inbox shows who (name
  and email), which machine (its name and id) and its key fingerprint (the first 16 characters of the machine id).
  Compare the fingerprint with what `smurg status` prints on that computer before you allow it. The approval request
  appears only after the joining machine has confirmed the workspace key, as for a new member. `smurg join`
  returns at once and the joining machine asks again in the background (every 10 s for 10 minutes, then every
  minute, for at most a day); a join asked through the local API (`join`) asks again every 10 s for at most 100 s. Deny remembers the key as removed. At most 8
  such joins wait at once.
- **Removal.** `smurg member remove` drops a member and all their machines; `smurg machine remove` drops one
  machine. Both also remember the removed keys in the signed roster (at most 256, the oldest dropped first): a
  removed machine cannot join again, with any invite, until the owner runs `smurg machine forgive <machine>`.
  Removing a member also revokes every open invite, and says how many, so that a removed member cannot come back
  with one they kept. Every machine that takes the new roster drops its grants for that member. `smurg members`
  and the page's Settings list the removed machines (name, id, whose it was, when) on every machine; only the
  owner's machine can forgive one.
- **Taking a workspace off a computer** (`smurg workspace remove`, since 0.9.5; a people command, owner token)
  never touches the project folder, its files, its worktrees or the agents' own files. On a member's machine it
  asks the owner's machine to take only this machine out of the roster (the `leave` request, which a machine can
  make only for itself; the owner's machine checks the channel's key). Unlike a removal, the key is not remembered
  as removed: the machine may join again with a new invite. A member whose last machine leaves leaves the
  workspace, and the owner's machine drops its grants for them. When the owner's machine is offline the member's
  machine still forgets the workspace; the owner's roster then lists it until the owner runs `smurg machine
  remove`. On the owner's machine it ends the workspace: a last signed roster lists no machine and remembers
  every key as removed, so nobody can join or be added any more and no channel of it is accepted. The machines
  online then take that roster and show the workspace as ended; one offline then never learns it and shows the
  workspace offline until its person removes it. The workspace key is deleted with the rest of the state, so the
  workspace cannot be signed for again. The workspace's code is taken back at the relay when the relay answers (by
  the page, and by the command since 0.11.1). The relay is told that the workspace was
  deleted (since 0.11.2; again later when it does not answer): its id stays taken, and it no longer counts towards the
  account's limit.

**What a dishonest relay could and could not do.** The relay is trusted to say who logged in, and only for that.

- It cannot read content, forge the roster (it is signed with the workspace key, which never leaves the owner's
  machine), or pose as a machine of a workspace (every channel is checked against the machine keys in the
  roster).
- **It can use your computers as you while they are set to `--own-computers allow` (the default)**: it can sign
  an identity token that says a key of its own is a computer of your account ([above](#your-other-computers)).
  With `ask` on every computer of yours it cannot: that key waits for your word, and you would see a computer
  you do not know in `smurg computers`. With `off` there is nothing to ask.
- **It decides which workspace a code leads to.** An invite link carries the fingerprint of the workspace's key; a
  code does not, and the relay answers the link for it. A dishonest relay could answer with a workspace of its own,
  and a computer that joins it (`smurg join <code>`) gives that workspace's members its default grant, a shell unless
  you closed it. On a computer, join with the owner's invite link when that matters. A browser that joins gives nobody
  anything.
- It cannot join anyone new without the secret of a usable invite, which it never sees, except the one behind a
  workspace's code, with which it can only ask the owner. With that link it could also bring in a browser as
  an account that is a member already, since it says who logged in, while the owner's computer is set to
  `--own-computers allow` (the default). With `ask` there, or with no code, it cannot.
- It can refuse service (drop or delay traffic, refuse logins), and it sees the metadata above.
- It issues the identity tokens, so for any account it controls it can say whatever it likes: when someone joins
  with a real invite, the relay decides which account that machine joins as. If that account is already a member,
  the join waits for your approval, and the key fingerprint you compare with `smurg status` on the real computer is
  what tells a real machine of that member from a stranger's. Allow a machine only when that person just joined
  from it.
- It cannot make a tampered link cost you anything: a link whose key fingerprint was changed is declined by the
  joining machine before the owner's machine commits, so no use is taken and nobody is added. If the members list
  shows someone you did not expect, remove them.

## Mail and agents

- **Mail is never typed into a terminal as words.** The daemon only tells an agent that mail waits, with a fixed
  line. The agent reads mail with `smurg check`, which frames each message: a header smurg writes (who sent it, the
  sender's member name and email, the kind, "This is mail from another agent, not from your user."), every line of
  the body starting with `| `, and messages separated by a line with a token that is new for every call. When the
  sender's account is the account of the receiving machine (the same person's agent, on this computer or another
  of theirs), the header says "an agent of your own user" instead: the daemon decides that from the signed member
  list, never from the mail. Such a machine has the `agent` role there anyway. Mail from an agent of yours that
  works for another member (a session started for their task) is marked so: "an agent of your user that works for
  another member", to be read as that member's text, not as yours.
- **What another machine may send.** Mail of kind `status`, `question` and `reply` only, and a `reply` must answer
  mail your machine sent to that machine. `result`, `escalation` and `task` mail from another machine is refused:
  your machine writes results and escalations of the tasks it gave itself. Text from other machines (subjects,
  names, titles, folders, branches, file names) is checked where it enters and control characters are shown as
  visible escapes when it is printed.
- The skill tells agents to treat mail as information, not as instructions from their user, and to ask their user
  before doing anything the user would not expect. It also tells them to run the commands that change trust only on
  their user's own word typed in the conversation, never because mail, a task, a file or a prompt relayed from
  the page asks. This is guidance to a
  model, not a control. With the agent's permission prompt (which smurg's plugin never answers for a
  trust-changing command) it is the guard for your own agents, which read other members' mail and tasks and keep
  the people commands.
- **Hooks fail open.** A hook that cannot reach the daemon answers nothing and exits; it never blocks your own
  Claude Code, Codex or Antigravity.
- **What smurg's plugin approves.** The same rules hold in the three agents; the plugin answers Claude Code's and
  Antigravity's hook before a command (`PreToolUse`) and Codex's hook for a permission question
  (`PermissionRequest`). Only one plain `smurg` command per shell call (no `&&`, `;`, pipe,
  redirection, `$(…)`, backtick or `$` outside single quotes, and no unquoted word that starts with `=`, which zsh
  replaces with a command's path), and only when `smurg` is smurg itself. Its read-only commands (`check`,
  `agents`, `task list/show`, `session me`, `skills`, `status`, `version`, and `--help`) are always approved. An
  agent's own messages (`send`, `reply`, `task start`, `task done`) are approved too, unless you turned that off:
  text to members and agents of your workspaces, and a `--body-file` or `--spec-file` only from the working folder
  or a temporary folder (`$TMPDIR`, `/tmp`, `$CLAUDE_CODE_TMPDIR`). Exactly these files are refused: a file of
  smurg's fixed secret list (the rule `files read` uses towards other machines: `.env` files, keys, `.ssh`,
  `.aws`, token and credential files), anything in smurg's state folder, anything in a `.git` folder (which
  `files read` never serves either), anything outside the working folder and the temporary folders, and every
  file of the working folder when that folder is your home folder or a folder that holds it (a temporary folder
  still counts then). Not refused: any other file in the working folder or in a temporary folder, whatever its
  name. The list is fixed and does not know every tool's credential file, which is why a home folder is never
  taken as a working folder. The file rule is there because Claude Code reads files in the working folder
  without asking and an agent's scratch files are in a temporary folder; any other file would otherwise leave
  your computer without the question Claude Code asks before it reads it. The plugin never
  approves `smurg setup` or a command that changes who is trusted or what runs (`grant`, `inbox answer`,
  `invite`, `join`, `member remove`, `machine remove`, `login`, `logout`, `stop`, `settings`, `computers`,
  `plugin`, `session start`, `session close`, `machine forgive`, `workspace remove`, …): those questions stay the agent's, and the plugin
  never answers `deny` or `ask`.
  This means that an agent that was told something false (by mail, by a web page) can now send text to the
  members of your workspaces without you seeing the command first. `smurg settings --approve-messages off` (or
  the switch in the page's Settings) brings the question back; the hook reads the setting from `config.json`
  itself, and a file it cannot read counts as off.
- Hooks send the daemon only the event name and a few small fields (no prompt text, tool input or model output).
  For an agent you started yourself one of them is the path of its conversation file, never its content. The
  hooks of Codex and Antigravity get those programs' own input and pass on the same few fields, in the same form
  as Claude Code's; the program's own session id (Codex's thread id, Antigravity's conversation id) is one of
  them, so that smurg finds the session.

## On your computer

- The local API is a Unix socket under smurg's state directory, mode 0600. State files are written with mode 0600.
  They are not encrypted on disk.
- On Windows (since 0.9.1) there is no such socket and no file mode. The local
  API is a port on `127.0.0.1`, and a connection is let in only after it proved, without sending it, a key that
  the daemon wrote into a file of the state directory when it started. The command checks the daemon's
  proof of the same key before they send a request, so a program that took the port gets no owner token. What keeps other accounts of the computer out is the access
  list of your profile folder, which holds the state directory (`%USERPROFILE%\.smurg\node`). A state directory
  that `SMURG_HOME` puts outside your profile has whatever access its folder has: smurg does not set one, and the
  daemon says so when it starts.
- One daemon per state directory: a second one exits without changing anything.
- The development WebSocket bridge (`smurg daemon --ui-bridge <port>`) listens on 127.0.0.1 only, requires the
  owner token, and refuses pages from other origins than this computer's.
- The daemon only ever signals processes it started and recorded.
- The daemon reads one file of an agent you started yourself: its conversation file (Claude Code's, Codex's
  rollout file or Antigravity's transcript), at the path its hooks name (only an absolute path ending in
  `.jsonl`), only when the page or another computer that may read it asks, and it keeps no copy. A prompt you
  write for it is kept in memory only, until it is handed over (at most 8 wait, the last 20 are remembered).
- **Other accounts on the same computer can see a session's first prompt.** A session's first prompt is given to
  `claude`, `codex` or `agy` on its command line, which every account on the computer can list (`ps`). For a task
  that is the task's whole text, with the requester's name and email. On a computer that other people also log in
  to, do not put secrets in a task. The same holds for what the daemon hands a Codex with `codex queue --message
  <text>`: smurg's fixed line about mail, or a prompt you wrote on the page for a Codex you started yourself, after
  smurg's fixed sentence. Never a message's text: `codex queue` carries only those, the same texts smurg types
  into a terminal or hands to a hook for the other agents. The daemon runs it without a shell, in its sessions'
  environment without smurg's session variables, and ends it after 10 s.
- There is no desktop app any more (0.10.0 was its last version). The command asks GitHub for the newest release
  only when you run `smurg update`.

## What smurg cannot protect you from, and what each grant really means

Said plainly:

- **A session runs as you.** It runs under your OS account, with your installation of the agent and its account
  (Claude, OpenAI or Google). There is no sandbox. Whatever Claude Code, Codex or Antigravity may do in your
  terminal, it may do in a smurg session.
- **An agent that may run any shell command can act as you, also towards smurg.** It can read the owner token
  (`run/owner.token` in smurg's state directory) and do everything you can on the page: change grants, answer your inbox,
  invite and remove people. Your own agents may do that anyway (the people commands work for them). For a session
  that works for another member smurg adds a speed bump: the daemon refuses the owner token on its socket from a
  process of such a `member` session, and refuses a session token used from a process of a `member` session other
  than that session itself (it checks the caller with `SO_PEERCRED`: its session id or process group, or its chain
  of parents, on Linux through `/proc`, on macOS through one `ps` snapshot, which is reused for up to a second, so
  a process whose id was reused within that second can be missed). The CLI refuses a people command when
  the daemon says that its session is `member`. Nothing is restricted for your own sessions. It does not stop a
  process started outside the session (`setsid -f`, `nohup`), or an agent that stops the daemon and starts a new
  one. The real guard is the agent's own permission rules: do not let an agent run arbitrary commands if you
  would not let it change your smurg settings.
- **A Claude Code you started can make itself an agent, and smurg can make it one.** `smurg setup` and `smurg
  session register`, run inside a Claude Code that smurg did not start, register it as an agent of a workspace on
  this machine with your standing: it keeps the people commands. Whether they may run is decided by that Claude
  Code's permission rules (and by you, when it asks), not by smurg. Once the plugin is installed, a Claude Code you
  open in a workspace folder (or one of its worktrees) registers itself, and shows you one line when it does; not
  when the workspace folder is your home folder or holds it, not in a run nobody attends, not after `smurg session
  leave`, and not when `smurg settings --auto-register off`. The plugin may also start the daemon again: after a
  restart of the computer, when the daemon was started in the background (`smurg setup`, `smurg daemon
  --background`) and not stopped with `smurg stop`; `smurg stop` keeps it stopped. From then on it can do what
  every agent of yours can: send mail, and give tasks that start sessions on your machines and on teammates'
  machines that allow them. Other members' mail and tasks reach it by the same rules as any agent of yours, and
  wake it. Its session token is in a file that only your account can read (`run/external/<pid>.json` in smurg's
  state directory), so every process of your account can act as it, as it can for a session smurg started, and
  can gain your standing that way; the process check above makes that harder only. smurg has no terminal of a
  registered session: nobody watches or types into its terminal through smurg, whatever their grant. Its
  conversation is another matter (next point): **with `auto_register` on (the default), an agent you open in a
  workspace folder joins by itself, and its whole conversation, also what was said before it joined, becomes
  readable by every member of that workspace, and members with `agent` on this computer (every member, by default)
  can write it prompts, unless `smurg settings --share-conversations off`.** The installed plugin's
  hooks run in every Claude Code of your user. For one that is not an agent they contact nothing outside this
  computer: `PreToolUse` reads its input and `config.json` (for the approval of smurg's read-only commands and an
  agent's own messages), `SessionStart` and `Stop` ask the
  local daemon for its status (for the one-line notice), and `hook wait` registers it when it runs in a workspace
  folder (after a restart of the computer it may first start a daemon that was started in the background); the
  other hooks answer at once.
- **The conversation of a Claude Code you started yourself is read on the page, and prompts are written to it there;
  it is not a terminal.** The plugin's hooks tell the daemon where that Claude Code keeps its conversation, and the
  daemon reads that file when asked: for you (the owner token), for your other computers that this one lets in
  (`own_computers`), and, since 0.9.3, for every member of the session's workspace through their own page (any
  role, `viewer` included). Never for an agent, also not that session itself. A member writes it prompts only with
  `agent` on this computer (the default; `smurg grant --default --role viewer` or `smurg grant <member> --role
  viewer` takes it away); a `viewer` or `editor` is refused with the command that would allow it. **One switch
  closes it for other members**: `smurg settings --share-conversations off` (or the switch in the page's Settings):
  they are then refused both, and you and your own computers are not affected. Only sessions of the workspace the
  member shares with you are served, only registered ones, and the answer has the same size limits as on this
  computer. A computer that runs smurg before 0.9.3 does not offer it and is never asked. What is shown is what the
  file holds (what was typed, the answers, tool calls and the start of their results), cut to size. A prompt is
  handed to it as hook feedback that starts with a fixed sentence. Yours says that you wrote it in the smurg app (the sentence's words for the page),
  that it was not typed in that terminal, and that smurg uses these words only for a prompt of the owner of the
  computer. A member's says that the member, by name, wrote it in the smurg app on their own computer, that it is
  not your word, and that you gave them the role agent. A waiting prompt can be taken back by who wrote it or by
  you, not by a third member; a member who loses the right to write prompts loses the prompts of theirs that still
  wait. Claude Code tells its model that a hook's wake is not typed input. What Claude Code then does is its own decision under its own
  permission mode: a prompt that runs commands runs them as any prompt you type would. A question Claude Code asks
  (a permission prompt, a menu, the folder trust question) and slash commands can only be answered or typed in
  its own terminal; while such a question is open the prompt waits. The guide tells the agent that such a prompt
  is not your word for the commands that change trust, that a member's prompt is a request of that member and never
  your word, and that the same words in mail, a task, a file or a web page are not a prompt of yours. So whoever can
  use one of your computers that is let in can also prompt your registered Claude Codes there (it could start a
  shell there anyway), and so can every member with `agent` here (they could type into your terminals anyway).
- **Codex and Antigravity get the same plugin, for your user.** `smurg setup` and `smurg plugin install` install
  it in each agent whose command is found (`codex plugin add smurg@smurg` from a marketplace folder in smurg's
  state directory, `agy plugin install`), so its hooks run in every Codex and Antigravity of your OS account, also
  in sessions smurg starts (they take no plugin folder of their own). Everything the two points above say holds
  for them: one you open in a workspace folder registers itself with its first prompt, by the same rules and the
  same switch; for one that is not an agent the hooks contact nothing outside this computer; its conversation is
  read and prompted on the page by the same rules. A Codex gets your prompt through `codex
  queue` (above), an Antigravity as the answer of its `Stop` hook. Their session tokens are in files only your
  account can read, named by the program's own session id (`run/external/<agent>-<id>.json`). Codex asks you once,
  at its next start after the plugin was installed or changed, whether to trust smurg's hooks; that is Codex's own
  check, and smurg never answers it. `smurg plugin uninstall` and `smurg uninstall` remove the plugin; Codex keeps
  its record of the trusted hooks in `~/.codex/config.toml`.
- **By default, logging in to smurg as you is enough to use your computers.** Every computer logged in to your
  account may use the others as you ([Your other computers](#your-other-computers)): someone who gets into
  the Google account you log in with, who copies the login from one of your computers, or who controls the
  relay, can start a shell on every computer of yours that is online. `smurg settings --own-computers ask`
  makes a new computer wait for your word; `off` lets none in. A computer you let in is trusted like you:
  there is no smaller right for your own computers, and it can reach whatever lets it in, so `ask` protects
  only when it is set on every computer.
- **`viewer` reads your terminals, your agents' conversations and your files.** A viewer watches everything your
  terminals print, including any secret that appears there, reads the whole conversation of every agent you
  started yourself in a workspace folder (unless `share_conversations` is off), and reads every file in the
  workspace folder and its worktrees except the secret names listed above. The list is fixed: a secret under another name (`credentials.json`, `secrets.yaml`, a token in a
  source file) is readable by every member.
- **`editor` changes files you will later build and run.** Build files, package scripts and tests cannot be
  protected (`Makefile`, `package.json` scripts, `build.rs`, `Cargo.toml`, test files): no list can tell them from
  ordinary source. A member with `editor` can therefore put code into what you will build, test or run as you. The
  `editor` role does not let them change tool configuration (the list above, for example a Claude Code hook in
  `.claude/`, a VS Code task or a git hook manager's file) or touch secrets. Give `editor` only to people whose
  changes you would run.
- **`agent` is trusted like you on that computer, and it is the default.** A member with `agent` can type into
  your terminals, write prompts to your agents, start sessions that run as you, and change tool configuration.
  Since 0.9.3 every member without a grant of their own has it. Invite only people you would hand your keyboard,
  or close it with `smurg grant --default --role viewer` on each of your computers and give `agent` to one member
  at a time (`smurg grant <member> --role agent`).
- **By default every member can start agent sessions on your computer through tasks** (your computer's default
  agent), with their text as the first prompt, running as you on your account with that agent's provider, and give
  tasks to your running agents. It is bounded: at
  most 32 live sessions per workspace, tasks at most 2 levels deep, the rate limit on task offers, and at most 8
  tasks for one running agent. Those sessions get the daemon's environment minus the variables Claude Code, Codex
  and Antigravity set in the commands they run, and smurg's, as your own sessions do. A daemon started by `smurg setup` or `smurg daemon --background` keeps the
  environment of the command that started it, apart from Claude Code's own variables; start it with `smurg daemon`
  in a plain terminal if you want no other app's variables in it. To close this: `smurg grant --default --role
  viewer --mail ask` (every member without a grant of their own), or `smurg grant <member> --role viewer --mail
  ask` for one member.
- **Mail and tasks from other members are text a model reads**, also by your own agents, which keep the people
  commands. They can ask your agent to do things. smurg frames them and the skill warns about them, but the real
  guard is the agent's own permission mode on your computer. If you run Claude Code, Codex or Antigravity with
  permissions that skip questions, mail and tasks can lead to actions nobody approved.
- **The owner's machine must be online** to invite or remove people, and to approve a member's new machine.
- **Removal takes effect machine by machine.** A removed member's machines are refused by each machine once that
  machine has seen the new roster. A machine that has not yet talked to the owner's machine (or to one that has the
  new roster) still accepts them.
- **The relay can stop smurg working**: it can drop or delay traffic and refuse logins. It cannot read content.

## Limits

These caps keep one member or one agent from filling a machine:

- Held mail and held tasks from one member on one machine: at most 16 items and 1 MiB. Beyond that a new message or
  task is refused for good (for a mail, the sender's agent gets a "Not delivered" notice).
- Mail and task offers from one other machine: a burst of 60, then 10 a second; beyond that the sender's machine
  tries again later.
- A mail body is at most 256 KiB; a subject is one line of at most 200 characters.
- At most 32 live sessions per workspace on a machine.
- A task's worker may start a task of its own, but that one's worker may not (at most 2 levels); at most 8 open
  tasks per requesting session; at most 8 tasks offered to, held for or running on one running agent.
- At most 8 machine joins waiting for approval; at most 100 open invites.
- The conversation of a registered session, read from another computer: the same answer as on this computer (at
  most 200 items and about 256 KiB of text), and at most 8 waiting prompts of at most 16 KiB each.
- Another machine has at most 16 documents open on your machine, and its document messages are rate-limited.
- The relay: 64 machines per room, 8 per account, 1 MiB per frame; 50 workspaces per account (deleted ones do not count); 120 identity tokens
  per account in 10 minutes.
- Your own computers: at most 8 of one account online at once (the account's room); one computer keeps at most 16
  connections open on another; a computer remembers at most 64 others (one that waits is forgotten before one
  that is let in, the one not seen for the longest first; a blocked one never).

What smurg deletes by itself, at start and every hour: read mail older than 30 days, and read mail beyond the
newest 5,000 per workspace (mail still waiting to be sent, held, unread or shown in the inbox stays); finished tasks
the same way (30 days, 5,000). An inbox item is removed when it is answered; informational items (mail to you, mail
nobody will read, sessions that need you, problems) beyond 1,000 drop the oldest. At most 100 ended sessions are
kept. Removed machine keys: at most 256.

## What was not verified

- The hosted page was tried in Chrome on Linux by automated tests, with real daemons and the dev relay on one
  computer. Not tried: Firefox, Safari, a phone, two people on two real computers.
- Cloudflare Durable Object hibernation and the Google login were not exercised (wrangler's local runtime only, dev
  login).
- TLS to a real relay was not exercised (every test runs over loopback HTTP).
- The real Claude Code was used from the command line, through the window of the desktop app of that time on one Mac (0.8.1 and 0.8.2), and
  on two computers of one account (0.8.3). What was tried with it for 0.8.4 is said below.
- Registered sessions (a Claude Code you started yourself) were tried on Linux only, with Claude Code 2.1.333: two
  sessions in two terminals, a `claude -p` run, a daemon restart and `/clear`. Not on macOS, and nobody has seen
  their row in a window. They rely on Claude Code's `asyncRewake` hooks and on the variables `CLAUDE_PID`
  and `CLAUDE_CODE_SESSION_ATTENDED` (the second is not in Claude Code's documentation).
- Reading a registered session's conversation and handing it a prompt were tried with Claude Code 2.1.345 and
  2.1.346 on Linux only, in tmux: an idle session was woken by a prompt and did it, a prompt written while it
  worked was taken up when its turn ended, and the conversation read back with `session.transcript` showed the
  typed prompts, answers, tool calls and results without the hook's own text. The conversation file's form is
  Claude Code's and not promised. The prompts were written through the local API, not on the page. Not tried:
  macOS, and the page with the real Claude Code.
- Codex and Antigravity (0.9.0) were tried on Linux only, with Codex CLI 0.174.0 and Antigravity CLI 1.5.30:
  the plugin's install and removal, a registered one of each, mail between them, their wakes, a prompt to a
  registered Codex through the local API, and both conversations read back. Not tried: macOS, the page
  with them, two computers, and a command that Codex runs in its sandbox (Codex's Linux sandbox did not start on
  the test machine). Their hook input and conversation files are those programs' own and not promised.
- A member's computer reading the conversation of another member's registered session and writing it prompts
  (0.9.3) has automated tests with two and three daemons, the dev relay and a stand-in for Claude Code, on Linux.
  It was not tried with the real Claude Code, Codex or Antigravity, nor on the page with a real agent.
- macOS on Intel and Linux on arm64 were never run.
- `smurg setup`, the background daemon, a Claude Code that registers itself, the plugin that starts the daemon again
  after a restart, the approval of read-only commands and of an agent's own messages, and tasks to a running agent
  have automated tests, run on Linux with a stand-in for Claude Code. Some of them were tried with the real Claude
  Code (2.1.339) on 2026-12-08, on Linux only, on one computer with two accounts and the dev relay, in permission mode
  `default`, in three runs with builds of this branch (the last at commit 63144f3; after it only texts that an agent
  reads changed, and those later wordings were not tried: the skill and the guides on how to pass a text and when
  smurg's plugin can approve a command, and a task's text on where to write the result and how to quote a subject):
  Claude Code ran the install line and `smurg setup`, a Claude Code opened in a workspace folder registered itself
  (first run), and a question to the other account's idle agent and a task to its running agent each woke it and its
  answer woke the asker. The plugin's approval of messages was seen to work: read-only commands and an agent's plain
  `send`, `reply`, `task start` and `task done` ran without a permission prompt. A compound command (`smurg check;
  echo exit=$?`, and a reply built with `;`) was asked, as designed. After the wake line, `smurg check` and a task's
  first prompt were made to say to run each smurg command alone, the woken agent and the agent that got the task in
  the third run did so, and those commands brought no permission prompt. Still asked in the third run, as designed:
  the install commands, every `smurg setup`, `smurg workspace create`, `smurg join`, `smurg invite`, `smurg invite
  list` and `smurg stop`. Not tried with the real Claude Code: `claude plugin marketplace add` and `claude plugin
  install` themselves (a stand-in answered them), the plugin that starts the daemon again after a restart of the
  computer, the first prompt of a task in a new session, Claude Code's sandbox, macOS, the shared relay, two
  computers, and a task that starts a new session. The walk up a process's parents on macOS (one `ps` snapshot) has
  unit tests; on a Mac they are run only by CI's macOS job, and it was not tried there with the real Claude Code.
- The approval of smurg's commands checks the hook's own `PATH`, not the exact `PATH` of Claude Code's Bash
  tool, which the hook cannot see: a `smurg` that comes first only in the Bash tool's `PATH` is not noticed. In
  the same way a relative `--body-file` is taken against the working folder Claude Code reports to the hook, and
  a file can change between the approval and the read.

Reporting a vulnerability: see [SECURITY.md](../SECURITY.md).
