# Status: what was and was not verified

For version 0.11.2 and the code on `main`. 0.8 is a rewrite in Rust and it is young.

There is no desktop app any more: 0.10.0 was its last version, and 0.11.0 removed it from the code and from the
releases. The window is the page https://web.smurg.ai in a browser. The entries below that name the desktop app,
its window, its installers or the Tauri shell are the record of what was tested up to 0.10.0; they are kept as
they were written. If you still have the app, install the command (`curl -fsSL https://smurg.ai/install.sh | sh`,
then `smurg setup`) before you remove it: the app carried the command.

Verified

- The Rust workspace (`cargo test --workspace`): 541 tests pass on Linux, none fail, and two are ignored (they need
  a relay that is already running). 46 of them are of the site (smurg.ai: its download links, its
  generator, the installer of the command, the release scripts and the Worker's answers). They run the `smurg` executable, the daemon and the dev relay on
  one machine and with two or three daemons and a relay in one test (a hostile peer included), and the file tree
  and the shared editor on one machine and across machines (the Yjs documents checked against bytes made by the
  JavaScript yjs). They use a stand-in program for Claude Code (`smurg-test-claude`) and the dev relay's dev login.
  One test (`check_acknowledges_only_after_the_output_was_written`) runs on Linux only.
- What 0.11.0 changes: the desktop app is gone, a release carries only the `smurg` command, and smurg.ai opens
  the page (Log in, Sign up) where it offered the app. Verified by automated tests on Linux: the site's tests
  (the generator, the pages' links, the download names, the release scripts on a made-up build and the Worker
  that answers `/download`), among them that each file name of the desktop app, which the apps in use still ask
  smurg.ai for, is answered with a redirect to the page https://smurg.ai/desktop/ that says the app ended. The
  site's pages were looked at in headless Chrome, in English and Chinese, 1440 and 390 pixels wide, light and
  dark. The page has a new look (colours, fonts, the login card with sign-up, the home, the account's menu): the
  interface's unit tests hold the login, the home and the menu against the mock (`src/web/web-screens.test.tsx`),
  the end-to-end tests log in, join and log out through the new screens, and every screen was looked at in headless
  Chrome with the mock, in both languages, 1440 and 390 pixels wide, light and dark. Nobody has used the new look
  with a real account yet. The release workflow's new builds (the command alone, for
  the five targets on Linux, macOS and Windows) passed a dry run on GitHub's runners before the release. Not tried:
  an app 0.10.0 on a real computer that follows its update notice to that page.
- smurg.ai after 0.11.0 (2026-12-18): the site has the look of the page (its colours, Inter and JetBrains Mono as
  files of the site, a top bar that stays, the pictures of the page of 0.11.0). Verified by the site's tests on
  Linux (among them: every font the stylesheet names is published with its licence, and the site's policy allows
  fonts from the site only) and by looking at every page in headless Chrome, in English and Chinese, 1440, 820 and
  390 pixels wide, light and dark, also under the Worker's real headers. The pictures and the READMEs' recording
  were staged again with real Claude Code sessions in Chrome on Linux (`apps/site/README.md`). Not looked at:
  Firefox, Safari, a phone.
- The page after 0.11.0 (2026-12-18): its home lists workspaces, each one once with the computers of the account
  that are in it (it listed computers), and the computers are folded below. In a workspace the way back to the home
  is at the top left; the top bar has no Home and no Terminals button, Code and Settings are toggles at its right
  end, and a workspace that several computers of the account are in gets a choice of the computer the page works
  through. Verified by the interface's unit tests on the mock (the list, the way a workspace opens, the toggles, the
  way back) and the end-to-end tests on Linux (real daemons, the dev relay, Chrome), and looked at in headless
  Chrome with the mock, in English and Chinese, 1440, 820 and 390 pixels wide, light and dark. Not tried: a real
  account with two computers in one workspace (the tests' second computer is the mock's). The pictures on smurg.ai
  still show the top bar of 0.11.0.
- The page's terminals keep to the terminal's real size (2026-12-18). In 0.11.0 a terminal of one's own computer kept
  the size its own window had asked for: with the page open in a second browser of the same account (or `smurg
  attach`), each set the size and the other drew the program's output for another size, so the list Claude Code opens
  when a `/` is typed landed all over the screen; and an attach answer that crossed the pane's own request (through
  the relay) left the view at the old size. Now every view renders at the size the computer announces, only the
  window in use asks for a size, and a view whose size changed takes a fresh snapshot. Verified by unit tests of the
  rules (`terminal-sizing.test.ts`, the crossed answer among them), and on Linux with real daemons, the dev relay,
  Chrome and the real Claude Code 2.1.352: two browsers of one account on one session, each in turn typing `/sk`,
  and a second person's page watching the same session. Not tried: the crossed answer through the real relay (only
  its unit test), `smurg attach` next to the page, Codex and Antigravity.
- The page's settings in two places, and colour (2026-12-18): Settings (the gear) are the person's own, the
  account, their computers, the language and look, on a page with no workspace around it; what belongs to one
  workspace (who may do what on this computer, the code and invites, removing or leaving it) is in that workspace,
  behind the button beside its name in the sidebar. The look has colour that shows: the main action in the mark's
  amber, a warm light behind the home page and the login, and a hue of its own for each workspace and each person
  (one of eight, from the id). Verified by the interface's unit tests on the mock and the end-to-end tests on Linux
  (real daemons, the dev relay, Chrome), and looked at in headless Chrome with the mock, light and dark. Not
  looked at: with a real account, in Chinese at every width, Firefox, Safari, a phone. The pictures on smurg.ai
  still show the look of 0.11.0.
- "Create a workspace" on the page's home (2026-12-18): the first block of the home gives one prompt for a coding
  agent, or four commands for a terminal, for macOS and Linux or for Windows, each with a copy button; with a
  computer of the account online the page also makes the workspace there from a folder's path. Folded to one line
  for an account that has a workspace. Verified by the interface's unit tests and the end-to-end tests, and once
  by hand on Linux with the real Claude Code (2.1.352) in a home of its own against the dev relay: the prompt
  pasted as the page gives it, the released 0.11.0 installed from smurg.ai with `smurg` not on PATH, the login
  link allowed in a browser, the workspace made and its code told, `ready: yes` after `/reload-plugins`; the
  workspace appeared on the open home by itself, and the form made a second workspace on that 0.11.0 computer and
  said so when the folder did not exist. Not tried: the Windows prompt and commands with any agent, the prompt
  with Codex or Antigravity or a smaller model, macOS, the real relay and a real account.
- Counting visits, installs, sign-ups and use (2026-12-22; [STATISTICS.md](STATISTICS.md)): smurg.ai loads Cloudflare
  Web Analytics' script and its Worker counts each request for a page, an installer or a download; the shared
  relay counts logins, connections, new workspaces and codes under hashes, and keeps the day it first saw each
  account; `node scripts/stats.mjs` prints all of it. Verified by unit tests of what is and is not counted (the
  relay's core, the site's Worker, the generator's rule for the one script from elsewhere), and by hand with both
  Workers under `wrangler dev`: pages, installers, redirects and headers answer as before through the Worker, and
  login, claim and room sockets work with the counting on. Under `wrangler dev` the written data points cannot be
  read back, so what reaches Cloudflare was checked on Cloudflare (2026-12-22). The site: the deployed Worker's
  records for pages and `/install.sh` were read back with `node scripts/stats.mjs`. The relay: nobody had logged in
  to the shared relay yet, so the same build ran once as a throwaway Worker with the dev login, its own storage and
  the dataset `smurg_relay_dev` (deleted afterwards); two made-up accounts logged in, one of them twice, claimed a
  workspace and opened room sockets, and all seven records were read back: the number of accounts went 1, 2 and
  stayed 2, with the owner, the member, the own room and the version in their columns. The shared relay's own records
  were read back later that day, after the owner's computers had reconnected: connections as owner, as member and
  to the own room, the accounts counted as new once each, and the number of accounts in its column. A login
  through the shared relay, of a new account, was read back on 2026-12-24. Not tried: a code through the shared relay
  with the counting on, the daemon's version on the room socket with a
  released smurg (it is sent from the next release on), and the numbers under sampling. Cloudflare Web
  Analytics refused the script's reports until the site was set to "Enable with JS Snippet installation" in
  Cloudflare's dashboard (done 2026-12-22; it took effect a few minutes later): since then Chrome's report from
  smurg.ai is accepted (204) under the site's content security policy, and `node scripts/stats.mjs` shows the views.
  A dashboard named `smurg` in the Cloudflare account shows the same numbers live (made by hand on 2026-12-22,
  [STATISTICS.md](STATISTICS.md#the-dashboard-on-cloudflare)): its panels for accounts, computers, workspaces, pages,
  linking sites, countries, installers and Web Analytics showed the numbers the command printed that day, and it
  opened on a Worker's Metrics tab and on the Dashboards page. Not tried: its Live refresh, and a time range other
  than the last 24 hours.
- Deleting a workspace on the page (2026-12-25): a bin beside each workspace of the home, and "Delete this workspace" in
  its settings. Verified by the interface's unit tests on the mock (the key on a computer other than the one the home
  opens, a session that starts after the question, another person's workspace, the key's computer offline, one that
  ended), and end to end on Linux with a real daemon, the dev relay and Chrome: the owner deletes it with a shell
  running in it, the file in the folder stays, a member's page says that it ended and clears it, and the old code is
  refused. That the command takes the code back is a test of the daemon (in 0.11.1). Not tried: a real
  account with two computers in one workspace, Firefox, Safari, a phone.
- A relay that charges for shared workspaces (built 2026-12-27; `relay.smurg.ai` does since 0.12.0, any other only when it
  is set to). Verified on Linux with real daemons, at the dev relay and at the real Worker under `wrangler dev`: a
  workspace takes a place when the first other account comes in and gives it back when it is alone again or deleted;
  when the trial ends the others are out and the owner's own computers stay; a new person then waits in the owner's
  inbox and the owner is told why. The tests with several machines also pass at a relay with a plan, but for one that
  attacks it. A join of a small team exchanges less than 4 KiB with the owner. With the released 0.9.5: with a plan it can
  join, and as the owner's it cannot share and the reason is said.
- Paying (2026-12-27), walked through at the same Worker with the page in a browser and Polar's sandbox: the trial, a fourth
  workspace that waits, a payment with a test card and everybody let in after it, a sixth workspace for one more place (US$4.99
  charged for the rest of the month), one fewer from the next month on, cancel, resume, a subscription that is revoked at Polar
  (sharing falls back at once), and the mails of a trial, which went to a stand-in for Resend. Unit tests against a
  stand-in for Polar cover what takes days: a charge that fails, the seven days after it, Polar out of reach, a lost,
  repeated, late or forged message. Not tried: a charge of a real monthly renewal and its message from Polar to a deployed relay, a
  workspace with hundreds of computers, hibernation of the room on Cloudflare with a plan, a Mac, Windows, Firefox, Safari.
- A daemon whose state folder was deleted (0.11.1, 2026-12-26): it gives way to the one that is set up there next.
  Verified on Linux with the real executable: the first of two daemons on one folder ends within seconds, also by a
  signal, and the second keeps its socket and its state. The page's help for an older daemon left behind was run
  once through the whole way on Linux with the released 0.8.6 beside this version, the dev relay and Chrome: two
  computers of one name, the line that ends the old one, the list that forgets it, the new one untouched. Not
  tried by hand: macOS (the test of the daemon runs there in CI); the minute without a folder, which no test waits for.
- The statistics page <https://stats.smurg.ai> (2026-12-25; [STATISTICS.md](STATISTICS.md#the-page-statssmurgai)):
  verified by unit tests (what is refused without Access, the spans, the history, what is sent to the browser, a part
  that fails, text from strangers), under `wrangler dev` with the real numbers in Chrome (light and dark, two
  languages, 390 to 1180 pixels wide), and deployed: without a login every path answers with Access's login (302, or
  401 to the page's own questions), and before Access was in front of it the Worker answered 403 to all of them. The
  maintainer's login showed the page with the numbers that `node scripts/stats.mjs` printed. GitHub refused the
  Worker (403) every time that day, and the page got the counts from the browser instead. Not tried: a login that is
  not a member of the account, a login that runs out while the page is open, "All" with more than three months of
  days (only in tests), Firefox, Safari and a real phone.
- What 0.10.0 adds: the hosted page web.smurg.ai and workspace codes (`docs/design/v0.8.0/DESIGN.md`, sections 4 and
  12a). Verified by automated tests on Linux with the dev relay and its dev login. In the Rust workspace, the page's
  core as a native program against real daemons: a code, the owner's approval, a shell on the owner's computer, the
  page loaded again, a second tab that takes over, leaving; a person who is refused; an invite link; a removed
  member; a browser that waits when the owner's computer is set to `--own-computers ask`; the computers of one's own
  account (`crates/smurg-cli/tests/peers_web`). In Chrome, the built page with the headers it is deployed with
  against real daemons: the same from the login to the terminal, and a file in the editor
  (`apps/e2e/tests/web.e2e.test.ts`, 8 tests). Not tried: Firefox, Safari, a phone, the real agents
  through the page, two people on two real computers.
- What 0.9.5 adds: ending and removing sessions on any computer of the workspace, and taking a workspace off a
  computer (`docs/design/v0.8.0/DESIGN.md`, sections 4 and 7). Verified by automated tests on Linux with stand-ins
  only. In the Rust workspace, with two or three daemons and the dev relay: a member with `agent` ends a session on
  another machine and then removes it from the list; a registered session there only leaves the list, its process
  untouched; the command takes `<machine>/<session>`; a `viewer` is refused with the command that would allow it
  (`closing_a_session_on_another_machine`); a peer that announces no `close_session` is never asked
  (`closing_is_not_asked_of_an_older_machine`). A member's machine removes the workspace: refused while a session
  smurg started runs, then forced; the owner's roster loses the machine without remembering its key, and it joins
  again with a new invite; the project folder and its files are untouched (`a_member_removes_the_workspace`). The
  same with the owner's machine stopped: the output says the owner's roster still lists it and names `smurg
  machine remove` (`a_member_removes_the_workspace_with_the_owner_offline`). The owner's machine removes it: both
  other machines take the last roster, show it ended with a note, and remove it themselves
  (`the_owner_ends_the_workspace`). The interface's tests hold the new buttons, their questions and their
  disabled reasons against the mock daemon, and one end-to-end scenario ends and removes a session of another
  computer between two real daemons (below). Not tried: the real Claude Code, Codex or Antigravity, the real
  desktop window, two real computers, a machine that was offline when the owner ended the workspace.
- What 0.9.3 adds: the conversation of another member's registered session in the app, and prompts to it
  (`docs/design/v0.8.0/DESIGN.md`, section 7a, "Other members"); the setting `share_conversations`; `agent` as the
  default grant. Verified by automated tests on Linux with stand-ins only. In the Rust workspace, with three
  daemons and the dev relay (`members_read_and_prompt_a_registered_session`): with no grant set, a member types
  into a terminal; a member reads a registered session and writes it a prompt, the session gets it at its `Stop`
  under the member's sentence (a prompt of the owner in the same answer keeps the owner's), a third member cannot
  take it back and its writer can; a `viewer` reads and is refused a prompt with the command that would allow
  it; a member who loses `agent` loses their waiting prompt; with `share_conversations` off both are refused and
  the owner's own computer still reads. With the owner's second computer and a hostile peer
  (`own_machines_read_and_prompt_and_old_peers_are_not_asked`): the second computer reads and prompts with
  sharing off, under the owner's sentence, and a peer that announces no `transcript` is never asked. One daemon
  (`default_grant`, `an_earlier_default_is_kept_and_none_follows_the_new_one`): `agent` out of the box, `--role
  viewer` closes it, a `config.json` with a default the owner set keeps it, one without follows the new default,
  and a member's own grant is kept. The interface's tests hold the pane against the mock daemon (read, prompt,
  the author's name, Take back, the notes for an older smurg here and there and for the setting off), and one
  end-to-end scenario holds it between two real daemons (below). Not tried: the real Claude Code, Codex or
  Antigravity with a member's prompt, the real desktop window, two real computers.
- What 0.9.2 adds: the desktop app for Windows, an installer (NSIS) for the current user that carries
  `smurg.exe` ([DESIGN.md](design/v0.8.0/DESIGN.md), section 11a, step 3). It was verified only by automated
  checks on GitHub's `windows-2025` runner. The app's shell builds, passes clippy and passes its tests there (CI's
  job `Tauri shell (windows-2025)`), among them its end of the local connection against a stand-in daemon on the
  Windows transport, and `tests/real_daemon.rs`: the shell asks the real `smurg.exe` of the checkout its version,
  starts it as the daemon the way the app does, connects through the address file, the port and the handshake,
  asks `status`, subscribes and stops it. The release workflow's dry run builds the installer and checks it:
  unpacked, it holds an x86-64 program with a window that needs no Visual C++ runtime and the `smurg.exe` that
  was checked; it installs silently, installs again while a daemon runs from the installed `smurg.exe`, and
  uninstalls. Then it opens the app's window once (`scripts/windows-window-check.sh`): the window is titled
  smurg, the app starts its own daemon, which answers `smurg status`, and the picture of the screen kept with the
  job shows the Welcome page connected to that daemon. No person has used the window on Windows.
- What 0.9.1 adds: the `smurg` command for 64-bit Windows 10 and 11 (x86-64), its installer
  (`irm https://smurg.ai/install.ps1 | iex`), and `smurg update` and `smurg uninstall` there
  ([DESIGN.md](design/v0.8.0/DESIGN.md), section 11a). It was verified only by automated tests on GitHub's
  `windows-2025` runner; no Windows computer was at hand, so only that runner ran the code. There, `smurg-proto`,
  `smurg-files`, `smurg-daemon` and `smurg-cli` build, pass clippy and pass their tests (CI's job
  `Rust (windows-2025)`). Among those tests: a run of the real `smurg.exe` from start to stop (a daemon in the
  background, a workspace, two stand-in agents that register and send each other mail, the stop); the installer
  against a release served on 127.0.0.1 (an install, a wrong checksum, a wrong version, update mode, and
  replacing a command that runs); and `smurg update --check`, a failing `smurg update` and `smurg uninstall
  --yes` of a copy of the command. What was not verified is listed below.
- What 0.9.0 adds: the Codex CLI and the Antigravity CLI as agents beside Claude Code
  ([DESIGN.md](design/v0.8.0/DESIGN.md), section 7b). Automated tests in the Rust workspace hold it with stand-ins
  for both programs (the real ones are never run by a test): sessions of each agent start with their own
  command (`sessions_of_other_agents_start_with_their_command`); `smurg setup` installs the plugin in every
  agent found (`setup_installs_the_plugin_in_every_agent_found`) and a Codex session needs it
  (`plugin_install_makes_codex_sessions_possible`); the hooks of each agent are read and answered in its own
  form (`codex_hooks_have_codex_shape`, `agy_hooks_have_antigravity_shape`, `hook_output_per_agent`); a Codex its
  person started registers itself, is woken by `codex queue` with the fixed line and with its owner's prompts,
  gets its mail at its next `Stop` when `codex queue` fails, has its smurg commands approved at
  `PermissionRequest`, and leaves (`a_registered_codex_is_woken_by_codex_queue`); a new conversation of the same
  Codex is the same session (`a_new_codex_conversation_is_the_same_session`); an Antigravity its person started
  is never woken while idle and gets its mail at its `Stop` (`a_registered_antigravity_waits_for_its_stop`); the
  conversation files of both are read (`a_codex_rollout_file`, `an_antigravity_transcript`); an older peer reads
  the new fields as before (`start_session_agent_is_compatible`). The interface's unit tests hold the New session
  dialog with the agents found and the default agent in Settings, against the mock daemon. On 2026-12-13, on
  Linux, with the real Codex CLI 0.174.0 and Antigravity CLI 1.5.30 (a branch build, a state folder of its own):
  `smurg setup` installed the plugin in both; each registered itself with its first prompt in a workspace
  folder; mail went between a Codex and an Antigravity in both directions; a Codex (registered, and one smurg
  started) was woken by `codex queue`, an Antigravity smurg started by the typed line, and a registered
  Antigravity at the end of its turn; a prompt written through the local API (`session.prompt`, not in the app's
  window) reached a registered Codex; `session.transcript` read the conversation of both; a registered Codex that
  ran under Codex's shared background server registered, took a prompt and ended when its terminal closed; and
  `smurg plugin uninstall` removed the plugin from both. What was not tried, and what is known not to work, is
  listed below.
- What 0.8.7 adds: the app shows the conversation of a Claude Code its person started (a registered session)
  and takes prompts for it ([DESIGN.md](design/v0.8.0/DESIGN.md), section 7a). In one run of `pnpm check` on the
  branch of its pull request on 2026-12-12, 414 Rust tests pass, none fail and one is ignored; 271 unit tests of
  the interface (32 files; 272 after one more was added) and 40 of the Tauri shell pass. Among the Rust tests:
  the reader of the conversation file (the end first, then from a cursor; a line still being written is left for
  the next read; other kinds of lines, very long ones included, are passed over; long texts are cut); and, with
  a stand-in process for the Claude Code and the real `smurg hook` commands, the owner reads the conversation and
  writes prompts that are handed over in the answer to `Stop` while the session works, through the waiting hook
  while it is idle, once each, with the mail line when mail is unread, through an older hook by way of the mail
  line, taken back while they wait, and refused for a session's auth and for a session that smurg started
  (`the_owner_reads_and_prompts_a_registered_session`). With two daemons and a relay, one computer of an account
  reads the conversation of a registered session on another and writes it a prompt
  (`one_computer_uses_another_of_its_account`). The 14 end-to-end scenarios pass (`pnpm check:e2e`); the one about
  the computers of one account now also shows that conversation in the window of the person's other computer,
  writes a prompt there and sees it handed over. With the real Claude Code 2.1.345 and 2.1.346 on Linux (Haiku
  5.5 and Opus 5.5, in tmux, a branch build, a state folder of its own): a Claude Code opened in a workspace
  folder registered itself; a prompt written through the local API woke it while it was idle and it did what
  was asked (it wrote a file); a prompt written while it worked was taken up when its turn ended; and
  `session.transcript` answered the typed prompts, the answers, the tool calls and the results, without the
  hooks' own text. The pane was looked at in headless Chrome against the mock daemon, in the light and the dark
  theme. What was not tried is listed below.
- What 0.8.6 adds: the computers of one account. Every computer logged in to an
  account finds the others through a room of that account at the relay, and one uses another as its owner
  (`smurg computers`, `smurg settings --own-computers`, the app's list of computers;
  [DESIGN.md](design/v0.8.0/DESIGN.md), section 6a). All of it ran on Linux only, with the stand-in for Claude
  Code and the dev relay's dev login. In one run of `pnpm check` on the branch of its pull request on 2026-12-12,
  406 Rust tests pass, none fail and one is ignored; 242 unit tests of the interface (30 files) and 40 of the
  Tauri shell pass. Among the Rust tests, with two or three daemons and a relay in one test: one computer lists
  another's workspaces and starts, types into and closes a session there
  (`one_computer_uses_another_of_its_account`); a computer set to `ask` keeps a new one waiting until its owner
  allows it (`a_computer_that_asks_first_lets_another_in_on_its_owners_word`); a blocked computer is kept out and
  is not used from here either (`a_blocked_computer_is_not_used_from_here_either`); a link ends when the other
  computer goes and opens again when it is back; a socket in the account's room that shows no token of the relay
  for its key is not let in (`a_socket_in_the_accounts_room_must_show_whose_computer_it_is`); a computer in use,
  driven by hand, cannot pass its lines off as this computer's
  (`a_computer_in_use_cannot_pass_its_lines_off_as_this_computers`); and the commands print what a person
  expects (`the_computers_commands_as_a_person_runs_them`). The relay's part: tests of the room's admission, its
  limits and the identity token, and the smoke test (two computers of one account meet, another account's
  computer meets nobody, a proof made for another room is refused). That smoke test also passed against the
  Worker under wrangler's local runtime; through that local Worker two daemons of one made-up account listed
  each other, a request with `via` started a shell session on the other one, and `stop` with `via` was refused.
  The 14 end-to-end scenarios pass (`pnpm check:e2e`). The new one: a fourth daemon, of Bo's account and in no
  workspace, opens the workspace of Bo's other computer in its window, starts a session there and types into
  it; the other computer's own window shows what was typed; and after a block there, the first window says that
  the link is lost and why. A review of the daemon's part by a second model that had not written it made nine
  findings. Eight were faults and are fixed, with tests where a test can hold them (among them: a computer in
  use could put a line of its own making on the app's connection, and requests were still served after a
  logout). The ninth is a property of the design and is now said in the documents: trust passes on through a
  shell, so `ask` protects only when every computer of the account is set to it
  ([SECURITY-MODEL.md](SECURITY-MODEL.md#your-other-computers)). What was not tried is listed below.
- 0.8.6 also adds the desktop app's check for a newer version. Tests of the Tauri shell hold what it reads from
  `smurg update --check --json`, when a release counts as newer, and the download address for each platform;
  tests of the interface against the mock daemon hold the banner (Download, What is new, Later), the switch in
  Settings and the banner that offers to restart an older daemon. Not seen in the app's own window, and not
  against a real release newer than the app (0.8.6 is the first version that asks).
- What 0.8.5 adds: `smurg update`. Tests run it on Linux and macOS on a copy of the command, against releases
  served from the test's own computer: `--check` downloads nothing; a wrong checksum leaves the command as it
  was; the update replaces the file; a release that is this version or older changes nothing. On Linux a test
  also holds that a background daemon is stopped and the new command is asked to start one, and that a daemon
  not started in the background is left running. Not run against the real GitHub release (that needs a version
  after 0.8.5), not by hand on a Mac, and not with a session that smurg started still running.
- 0.8.5 also adds `smurg uninstall`. Tests run it on Linux and macOS with a made-up home folder, a stand-in
  `claude` and a copy of the command: without `--yes` nothing changes; with `--yes` the plugin calls are made and
  the state folder and the command are gone; a folder that is not smurg's stays; `~/.smurg` goes only when empty.
  On Linux a test also holds that a running daemon ended before the command returns. Not run with the real
  Claude Code, nor by hand on a Mac, nor on a command inside the smurg app or an AppImage.
- What 0.8.4 adds (made on the branch of pull request #27): Claude Code sets smurg up (`smurg setup`, the
  daemon in the background, the two-step login, the join that keeps trying), the people commands in your own Claude
  Code and their refusal in a session that works for another member, the machine's default grant and the mail setting
  that governs tasks, tasks to a running agent (on one machine and across machines, and refused towards a peer without
  the feature), a Claude Code that registers by itself, the plugin that starts the daemon again, and the approval of
  read-only commands and of an agent's own messages. Each has automated tests in the Rust workspace, run on Linux with
  the stand-in for Claude Code and the dev relay: in one run of `cargo test --workspace` on that branch on 2026-12-08,
  374 tests pass, none fail and one is ignored (among them `setup_from_nothing`, `setup_against_an_older_daemon`,
  `background_daemon_detaches_with_a_clean_environment`, `the_plugin_starts_the_daemon_again`,
  `a_claude_code_registers_by_itself`, `task_to_a_running_agent`, `task_to_a_remote_running_agent`,
  `owner_chain_across_own_machines`, `default_grant`, `approves_only_read_only_smurg`,
  `approves_an_agents_own_messages` and `the_plugin_approves_an_agents_own_messages`); the interface's unit tests
  (207) and the 13 end-to-end scenarios pass too. On 2026-12-08 parts of it were also tried with the real Claude Code
  2.1.339 on Linux (this development computer), as follows, in three runs at commits 4622c96, 613f111 and 63144f3 of
  that branch (after 63144f3 only texts that an agent reads changed, and those later wordings were not tried: the
  skill and the guides on how to pass a text and when smurg's plugin can approve a command, and a task's text on where
  to write the result and how to quote a subject): two accounts on one computer, each with its own state folder
  (`SMURG_HOME`), the local dev relay with its dev login, and a local file server that served `install.sh` and a build
  of the branch. Each step was driven through Claude Code's own terminal interface in permission mode `default`. The
  install line was pasted into Claude Code, which ran it and then `smurg setup` until `ready: yes`; the person
  approved Claude Code's permission prompts, named the folder (or chose to create a workspace) and typed
  `/reload-plugins` once, and a script confirmed the login against the dev relay in the browser's place. One agent
  made an invite and the other joined with the link. A question to the other member's idle agent: smurg woke it, it
  answered, and the answer woke the asker. A task given to the other member's running agent (`smurg task start --to
  <machine>/<session>`): smurg woke it, it did the task, and the result woke the requester. In the first run a Claude
  Code opened in a workspace folder became an agent by itself, was told so, and was woken by mail. The plugin approved
  read-only commands without a permission prompt, and an agent's own messages from the second run on (a plain `send`
  in the second run; `send`, `reply`, `task start` and `task done` in the third). In the second run a woken agent
  added `; echo exit=$?` to `smurg check` and built a reply with a compound command: those two were asked, as designed
  for a compound command. After that the wake line, `smurg check` and a task's first prompt were made to say to run
  each smurg command alone. In the third run the agent woken by the question ran `smurg check` alone and answered with
  `smurg reply --id … --body '…'`. The agent that got the task ran `smurg check` alone, wrote the result with its file
  tool into a temporary folder and ran `smurg task done … --body-file …`. None of these commands brought a permission
  prompt. Still asked in the third run, as designed: the install commands, every `smurg setup`, `smurg workspace
  create`, `smurg join`, `smurg invite`, `smurg invite list` and `smurg stop`. In that run one daemon was also stopped
  and started again through its agent (`smurg stop`, then `smurg setup`; the person approved those prompts): the
  Claude Code kept its name, and a question woke it afterwards and it answered with no prompt. In that run both
  daemons also still ran after both Claude Code sessions were closed. Not tried: `claude plugin marketplace add` and
  `claude plugin install` themselves (a stand-in answered them, so that the developer's own Claude Code settings
  stayed untouched, and the plugin was loaded with `--plugin-dir`); the plugin that starts the daemon again after a
  restart of the computer; the first prompt of a task in a new session; Claude Code's sandbox; macOS (the Mac-only
  code paths of this change are compiled and tested by CI's macOS job only); the shared relay (relay.smurg.ai) and two
  real computers; a task that starts a new real Claude Code session; and the desktop app's new parts against a real
  daemon on a screen.
- A Claude Code that its person started, as an agent with no app and no window (new in 0.8.3): with the real
  Claude Code 2.1.333 on Linux, in two terminals (tmux), two sessions registered themselves from a plain request,
  one asked the other a question and each idle one was woken by the plugin's hook; also a daemon restart,
  `/clear`, closing a Claude Code, and a `claude -p` run. Not tried on macOS.
- The one-line install (`scripts/install.sh`, new in 0.8.3): with the published 0.8.3, it installed the command
  in clean Ubuntu 20.04, Ubuntu 22.04, Debian 12, Rocky Linux 9 and Alpine containers (x86-64), where the daemon
  then started and stopped, and on macOS 27.2 with Apple silicon; the line as the site gives it
  (`curl -fsSL https://smurg.ai/install.sh | sh`) was run in a Debian 12 container and on that Mac after the
  site's deploy. Four tests run it against a local stand-in for the releases (a wrong checksum, another version,
  a copy cut short, and so on). Not tried on an Intel Mac or on 64-bit ARM Linux. With the published 0.8.4, the
  site's line was run once on 2026-12-09, after the site's deploy, on Linux (x86-64) into an empty home folder: it
  installed the command, which said `smurg 0.8.4`, and printed the `smurg setup` line. `smurg setup` was not run
  from there.
- The static Linux command of the `.tar.gz` (new in 0.8.3): a build made in a container passes the Rust tests of
  the command, the daemon and the protocol; the one a dry run of the release workflow built for x86-64 starts its
  daemon in clean Ubuntu 20.04, Rocky Linux 9 and Alpine containers, and `smurg login` reached the shared relay
  from Alpine. The 64-bit ARM one was built and checked by the workflow only (it is static and says its version).
- The same Rust tests on macOS: on a Mac with Apple silicon (macOS 27), one run of the 247 tests of 0.8.2, of which 245 pass
  (the two Linux-only tests are not built there; the site's tests came later), and on GitHub's `macos-15` runner in CI for each release.
- CI on GitHub (`.github/workflows/ci.yml`): all five jobs passed on the commit of each release (0.8.0, 0.8.1, 0.8.2, 0.8.3, 0.8.4).
- The interface's unit tests (vitest in jsdom, against an in-memory mock of the daemon): 300 pass, in 34
  files.
- The Tauri shell of the desktop app, up to 0.10.0 (`cargo test` in `apps/desktop/src-tauri`, removed in
  0.11.0): 29 tests passed, and clippy was clean. No window was opened.
- End to end (`pnpm check:e2e`, [docs/DEVELOPMENT.md](DEVELOPMENT.md#the-end-to-end-tests)): 16 scenarios
  against a dev relay and real daemons (two, then three, then four) with the stand-in for Claude Code, and the
  built interface in headless system Chrome, one page per daemon. All of them pass, among them:
  1. onboarding: a fresh daemon shows the welcome; after create, invite and join both pages show the same members
     and machines, online;
  2. a Claude session: started from the dialog, a typed prompt runs a turn; B watches read-only, then types with
     the agent role (after A closed the default with `smurg grant --default --role viewer`);
  3. a Claude Code A started herself: B reads its conversation in his own window and writes it a prompt; A's
     window names B as its writer; it gets the prompt at its `Stop` under the sentence for a member (0.9.3);
  4. ending a session on another computer: B, with the agent role on A, ends A's session from his pane, then
     removes it from the list on both computers (0.9.5);
  5. mail: B's agent asks A's agent; A allows it once from the inbox; A's agent answers; both mail panels show the
     thread;
  6. a task: B's agent gives A's machine a task in a new worktree; A runs it from the inbox; the result reaches B's
     tasks panel;
  7. code mode: B reads A's file as a viewer; with the editor role both type in it, see each other, and the file on
     disk merges; a change on disk reaches both;
  8. A's daemon stops: B shows A offline and its terminal and editor read-only; after the restart they recover and
     the ended session is said so;
  9. a second computer of an existing member: the join form waits for the owner's approval; the owner sees who,
     which computer and its key, and allows it in the inbox; no invite use is taken;
  10. code mode: an editor changes a normal file but not tool configuration (`.claude/settings.json`); the page says
      why;
  11. held mail: a member without the agent role has at most 16 messages waiting; the 17th is refused and B's page
      says why;
  12. a damaged state file: after A's daemon restarts, A's page lists it as set aside, nothing deleted, and the
      workspace still works;
  13. hardening: every page ran with `Object.prototype` frozen, and no page raised a script error.
- A release build of the desktop app on Linux x64 (up to 0.10.0), made the way the release workflow made it: the `.deb` and the `.AppImage` each
  contain a `smurg` that says its version. The packages were not installed, and the app in them was not started.
- A release build of the desktop app on macOS (Apple silicon, up to 0.10.0): `smurg.app` with an ad hoc signature and the `.dmg`. The app was
  started once over ssh with a temporary state directory: it stayed up, started the `smurg` daemon it carries,
  and `smurg status` answered. Its window was not seen.

- The real Claude Code (2.1.332) on that Mac, with two daemons and the dev relay, from the command line
  (`smurg attach` in tmux): a session answered a typed prompt; asked to, one member's Claude found the other
  member's agent with the skill and sent it a question; the question waited in the other person's inbox until it
  was allowed; that agent was woken, asked its person, and replied; the first agent was woken with the reply. The
  two wake fixes were each seen to fail with 0.8.0 and to work with the fix.
- The desktop app started the way the Finder starts it (LaunchServices, `PATH=/usr/bin:/bin:/usr/sbin:/sbin`) on
  that Mac: with 0.8.0 the daemon it started could not find `claude`; with the fix the daemon had the login
  shell's `PATH` and started a Claude session.
- The desktop window, used by a second Claude Code session with mouse and keyboard on another Mac (macOS 26.5,
  Apple M3), started the way the Finder starts it, with the real Claude Code (2.1.332), in three rounds. First
  the released 0.8.1: 13 scenarios (a Claude session and a shell session in their terminals, the editor, an
  invite and a second member, a question between two members' agents, a task that ran on the other member's
  machine in a new worktree, a teammate's file read as viewer and edited as editor, both languages, quitting and
  reopening the app). All worked, and 18 problems were found. Then a build with the first fixes, and then builds
  of 0.8.2's final code made on that Mac, which that session also corrected until it found nothing broken: the
  13 scenarios again, the six confirmation dialogs, the keyboard after a dialog, a restart, a view change and a
  click on the interface, the right click, narrow panes with Claude at 62 columns, a question to an idle agent
  with its inbox item and its notice, cancelling a login, and Escape and the Ctrl keys with the Zhuyin input
  method on (as system key events, not from the physical keyboard). Not every item was repeated on the very
  last build; the builds of that round differ in one style value and one rule about the keyboard.
- The shared relay on Cloudflare (`https://relay.smurg.ai`, deployed from 0.8.1): a login with Google from the
  `smurg` command, and a login from the app's "Log in" button with the browser already logged in at the relay.

Not verified

- Of the page in a browser (since 0.10.0): Firefox, Safari, a phone, the real agents through the page, and two
  people on two real computers. It was tried in Chrome on Linux only, by automated tests.
- Of the desktop app, which ended with 0.10.0 (the next two entries): the packages of the 0.8.2 release were not looked at in a window: the last window tests used builds made on
  the tester's Mac (with a newer macOS SDK than the release build's; its title bar looked different there).
- The desktop window was used on one Mac only. Nobody has looked at it on Linux (no display on the test machine)
  or in the light appearance, and no person has typed into it with an input method. The app is not signed
  by Apple, so macOS (Gatekeeper) holds it when it comes from a browser. On macOS 26.5.1 in Chinese, the released
  0.8.2 for Apple silicon, downloaded with Chrome and copied in the Finder to a test folder, was held with the
  warning “smurg” Not Opened and the buttons Done and Move to Trash, which is the highlighted one (the English
  words are from macOS's own translations). On macOS 27.2, a copy whose quarantine mark (set by hand) was removed
  before its first start started normally. Apple's own way (Open Anyway in System Settings) was not tried.
- Through the shared relay only logins were tried, with one account: no workspace with two machines ran through
  it, so Cloudflare Durable Object hibernation and the room over TLS were not exercised. Nobody else's Google
  login was tried.
- Two real computers were used once, and not through the shared relay: on 2026-12-03 the released 0.8.3 ran on
  a Linux server (a Claude Code its person started, registered as an agent) and on a Mac with Apple silicon (a
  session smurg started), both of one account, through the dev relay on the server, which the Mac reached over
  an ssh tunnel. The Mac joined with the owner's approval; each agent asked the other a question and the idle
  one was woken; the server's agent gave the Mac a task in a new worktree and got its result; a file of the Mac
  was read from the server; both daemons were restarted and met again. It found that an agent took its
  person's other computer for another member and held its answer (fixed after 0.8.3; both questions were then
  repeated with a build of the fix and new agents, and were answered with nobody stepping in). Two people with
  an account each on two computers, sleep and changing networks were not tried.
- macOS on Intel was never run, and neither was Linux on arm64: their release builds come from GitHub's runners.
- Of 0.8.4: `smurg setup` run by the real Claude Code on a Mac; `claude plugin marketplace add` and `claude plugin
  install` themselves; the plugin that starts the daemon again after a restart of the computer; a daemon started
  from a Claude Code tool call inside Claude Code's sandbox; the shared relay, and waking an agent and a task to a
  running agent across two computers; a task that starts a new real Claude Code session; the desktop app's new
  parts against a real daemon on a screen; the first prompt of a task in a new session, with the real Claude Code;
  and, on a Mac with the real Claude Code, that a session started for another member's task gets `owner_only` for
  `smurg grant` with its session variables unset (`env -u SMURG_SESSION -u SMURG_SESSION_TOKEN smurg grant …`),
  which is what shows that the walk up a process's parents works on macOS.
- Of a registered session's conversation and prompts (0.8.7): the app's own window (the pane ran in headless
  Chrome over the UI bridge and against the mock daemon); macOS; two real computers through the shared relay;
  a prompt written in the app for the real Claude Code (the real one got its prompts through the local API, the
  app's prompts went to a stand-in); a prompt while the real Claude Code shows a permission question; a
  conversation file of many megabytes from real use, and one of another Claude Code version than 2.1.345 and
  2.1.346 (its form is not promised); and a Claude Code that kept its older waiting hook across an update, with
  the real Claude Code (a test holds it with a stand-in).
- Of the computers of one account (0.8.6): two computers through the shared relay (before the release the
  Worker's new paths ran under wrangler's local runtime only); two real computers; macOS (CI's
  macOS job runs the Rust tests, nothing else did); the new screens in the app's own window (they ran in headless
  Chrome over the UI bridge and against the mock daemon); more than one other computer of an account in the
  app; and a computer that sleeps or changes networks while another one shows it.
- Of Codex and Antigravity (0.9.0): macOS (the Mac's way to find a Codex in a terminal, through `ps` and
  `lsof`, has run nowhere); the app's own window with them (the interface is tested against the mock daemon
  only); two real computers with these agents, through any relay; a command that Codex runs in its sandbox
  reaching smurg's socket (Codex's Linux sandbox does not start on the test machine); conversation files of
  other versions than Codex 0.174.0 and Antigravity 1.5.30 (their form is not promised); Antigravity's app and IDE
  (only its CLI is supported).
- Of Windows (0.9.1 and 0.9.2), by anyone: any real agent (Claude Code, Codex, Antigravity) with smurg on
  Windows; a session that smurg starts on Windows (the tests that start sessions and type into them run on Unix
  only); the one-line install from smurg.ai on a real Windows computer (not yet run against a published
  release); Windows on ARM. Of the app: its window beyond one picture (a script opened it on CI's runner; nobody
  clicked or typed in it; the interface is tested in Chrome on Linux), the installer's own pages and SmartScreen's warning (the test runs it
  silently), the Start menu entry, a `smurg://` link from a browser, the update check against GitHub, the
  WebView2 bootstrapper on a computer without WebView2, and the app on a real Windows computer. No Windows
  computer was used at all: only CI's runner ran the code.

Known limits on Windows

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
- A terminal that was open before the install does not see the new PATH. `smurg uninstall` leaves the PATH of
  the account as it is.

Known limits of Codex and Antigravity (0.9.0)

- Codex asks its person once, at its first start after the plugin was installed or changed, to trust smurg's
  hooks ("Hooks need review", then "Trust all and continue"). Until someone answers, its hooks do not run. A Codex
  that smurg starts in the background waits at that question until someone answers it: attach to it once
  (`smurg attach`, or open it on the page), or answer the question in any Codex first.
- Both run their first hook with the first prompt, not when the program opens: a Codex or Antigravity that you
  opened is not an agent before its first prompt.
- An Antigravity you started yourself cannot be woken while it is idle. It hears of its mail at the end of its
  next turn or when it runs `smurg check`, and gets a prompt from the page at the end of its next turn.
- Codex's shared background server (`codex app-server`, which Codex's app starts and which stays): a Codex in a
  terminal joins it unless it was started with `--no-daemon`, and then its hooks come from the server, not from
  the terminal. smurg then ties the session to the Codex in a terminal in the conversation's folder. With several
  Codex terminals in one folder it may pick the wrong one; the session then ends with that one, and the
  conversation registers again at its next hook. A conversation in Codex's app or in an editor is not an agent.
  Sessions that smurg starts use `codex --no-daemon` and are not affected.
- `codex plugin remove` (run by `smurg plugin uninstall` and `smurg uninstall`) leaves Codex's own records of the
  trusted hooks (`[hooks.state…]` entries) in `~/.codex/config.toml`.

Also: the command runs on Linux and macOS, and on Windows since 0.9.1, where it is new and tested only by
automated checks (above).
