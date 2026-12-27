# smurg.ai

The product page of smurg at <https://smurg.ai> (English) and <https://smurg.ai/zh-TW/> (Traditional Chinese),
with the entry to the page in the browser (<https://web.smurg.ai>: Log in, Sign up), the install line and the
files of the command, the prices (`/pricing/`), the terms of service (`/terms/`) and the privacy policy (`/privacy/`), each also under `/zh-TW/`. The guides are not here: the
pages link them in the repository on GitHub.

Three parts make it:

| Part | Where | What it does |
|---|---|---|
| The pages' source | `apps/site/` (this directory) | templates (`pages/`), the words of each language (`strings/`), and the files that are served as they are (`public/`) |
| The generator | `crates/smurg-site` (`smurg-site build`) | writes `apps/site/dist/` (git-ignored) from the source, and refuses to when something is wrong |
| The Worker | `crates/smurg-site-worker` | a Cloudflare Worker (Rust) with `dist/` as its static assets; its own code answers only `/download…` |

## Downloads

A release on GitHub holds seven files: the command for five targets (four `.tar.gz` and the Windows `.zip`,
whose names carry the version), `SHA256SUMS` and `THIRD-PARTY-NOTICES.txt`. The pages link each one without the
version, for example `/download/smurg-linux-x64.tar.gz`, and the Worker answers with a redirect (302) to that
file in the **newest release**. So the links follow a new release by themselves, about five minutes after it is
published, without a deploy of the site.

- The list of the seven names is `DOWNLOADS` in `crates/smurg-site/src/downloads.rs`. The generator and the
  Worker both use it: a page cannot link a download the Worker does not answer, and each home page must link
  every name.
- **The desktop app ended with 0.10.0.** The apps still in use open the addresses of its seven files
  (`/download/smurg-desktop-…`; `ENDED_DESKTOP` in the same file) when they offer an update. The Worker answers
  each with a redirect (302) to `/desktop/`, a page in both languages that says the app ended, that the browser
  replaces it, and how to keep the command before removing the app. Keep those addresses answered.
- The Worker learns the newest version from where `https://github.com/gclinian/smurg/releases/latest` redirects
  to, and remembers it for five minutes. That request carries nothing about the visitor. When it fails, the
  Worker uses the version it was built from, so a download never fails because of it.
- A pre-release is never offered: GitHub's "latest" does not name one.
- When a release adds, removes or renames a file, change `DOWNLOADS`, the links in `pages/home.html` and the
  test that lists the names, and deploy the site after the release is published.

The first button of a home page opens smurg in the browser (`https://web.smurg.ai/?signup`), and every page's
header has Log in (`https://web.smurg.ai/`) and Sign up (the same address as the button). A test holds both.

## Editing

- **Words:** `strings/en.json` and `strings/zh-TW.json` have the same keys; a value is HTML. Change both. The
  two home pages are one template, so they always have the same parts in the same order.
- **Keep the home page short:** the main sentence and one line under it, the button that opens smurg in the browser with the one line that
  installs the command right below it (large: it was easy to miss lower down), the diagram of agents working
  across computers and accounts, the interface, four features (a heading and a picture each) and the command's files. Do
  not add explanations or warnings to it: they belong in the documents. A test holds
  that each home page links the security model and that it says there is no sandbox.
- **Say agents, not one agent's name,** in the titles and the main sentence (a test holds this). Claude Code is
  named where it is a fact a reader needs, such as what smurg runs today and what must be installed.
- **Say only what is true.** Every sentence of the pages follows `README.md`, `docs/HOW-IT-WORKS.md` and
  `docs/SECURITY-MODEL.md`. What was tested and what was not is in the README. The pages say that Windows is new
  and little tested and that smurg is not affiliated with Anthropic; a test holds these lines.
- **The pages name no version.** What changed in a version is the changelog's job. The one exception is
  `/desktop/`, which says that the desktop app ended with 0.10.0.
- **Templates:** `{{name}}` is a value of the page (`title`, `prefix`, `other_path`, …; the list is in
  `crates/smurg-site/src/build.rs`) or else the string of that name; `{{>name}}` is the partial
  `pages/partials/name.<language>.html` or `pages/partials/name.html`. A new page is one entry of `PAGES` there,
  with its strings `<template>.title` and `<template>.description`.
- **No inline script or style**, no `style="…"`, no `on…=` attribute: the Content-Security-Policy in
  `public/_headers` allows only this site's own files and one script from elsewhere, and requires Trusted Types,
  so `site.js` sets text and attributes only. The generator refuses a page that breaks this. There are no cookies.
- **Visits are counted twice**, and the privacy policy says how. Every page loads Cloudflare Web Analytics'
  script (`pages/partials/head.html`; its token is the one of the site `smurg.ai` on the maintainer's Cloudflare
  account, so a site of your own takes the line out or puts its own token in). That script and the address it
  reports to are the only other origins the policy names (`ANALYTICS_SCRIPT` and `ANALYTICS_REPORTS` in
  `crates/smurg-site/src/build.rs`). The site's Worker also counts each request for a page, an installer or a
  download itself (`crates/smurg-site-worker`). [docs/STATISTICS.md](../../docs/STATISTICS.md) has both.
- **The look** is the one of the page in the browser (`apps/web/src/styles/tokens.css`): neutral grounds, ink for
  the main action, amber as the one accent; light by default, dark with the system. `public/style.css` has the
  colours of both looks at its top. The top bar stays in view; a home page is the sentence with the two buttons,
  the card with the lines that install the command, the diagram, the interface in a browser's window, the four
  features as cards, and the command's files.
- **The fonts** are two files of this site, `public/fonts/` (Inter and JetBrains Mono, the Latin part of each,
  under the SIL Open Font License; each license stands beside its font). They are copies of
  `files/inter-latin-wght-normal.woff2` of `@fontsource-variable/inter` 5.3.2 and
  `files/jetbrains-mono-latin-wght-normal.woff2` of `@fontsource-variable/jetbrains-mono` 5.3.1, the packages
  the page in the browser uses (`apps/web/package.json`): copy them again when those versions change. Chinese
  text uses the visitor's own fonts. Nothing is loaded from a font service.
- **The privacy policy** is `pages/partials/privacy-body.en.html` and `privacy-body.zh-TW.html`. Google's review
  of the login reads `https://smurg.ai/privacy/`: keep both addresses, change both languages together, and move
  the date at the top. Change the policy **before** the site or a relay starts handling data in a new way.
- **The prices** are `pages/pricing.html` with the words `pr.*` of `strings/`, and the terms of service are
  `pages/partials/terms-body.en.html` and `terms-body.zh-TW.html`. The amounts that are charged are the product's at Polar
  and `price` in `crates/smurg-proto/src/relay.rs`: change all three together, and see what the terms promise about a higher price first.
- **Addresses of the 0.7 site** that other pages may still name (`/docs/…`, `/license/`, `/github`) are answered
  by `public/_redirects`, without the Worker. `/install.sh` is the installer of the 0.8 command: the generator
  copies `scripts/install.sh` there, and `public/_headers` serves it as text. `/install.ps1`, the installer on
  Windows (`irm https://smurg.ai/install.ps1 | iex`), is `scripts/install.ps1`, copied and served the same way.

## The diagram

The second part of a home page shows what smurg is for: agents on different computers and under different
accounts reach each other. It is a drawing, not a recording: three computers (two of Ann's account, one of Bo's)
around the relay, and four messages that travel in a loop of 14 seconds (a task and its result, a question and
its answer).

- The drawing is `pages/partials/diagram-wide.html` and, below 720 pixels, `diagram-tall.html`: inline SVG, the
  same parts at other places. Its words are strings (`dg.*`), so both languages have it.
- Everything that moves is in `public/style.css` (`dg-*` keyframes; the roads of the messages are the
  `offset-path` rules, which must follow the drawing's coordinates). The two cards under the drawing light up in
  step with it. Change the times in all keyframes together.
- People who ask for reduced motion get the drawing still, with one message on each road; so does a browser that
  cannot move a mark along a path, without the messages. `site.js` adds a Pause button (a loop longer than five
  seconds needs one).
- The drawing claims only what the documents say: messages pass through the relay, which cannot read them
  ([docs/SECURITY-MODEL.md](../../docs/SECURITY-MODEL.md)).

## Pictures

`node apps/site/scripts/pictures.mjs` (after `source scripts/env.sh`; it needs Google Chrome, which it runs
headless and offline) draws, and you commit the results:

- `public/og.png` and `public/zh-TW/og.png`, the preview picture of a link, from each language's `hero.h1`;
- `public/favicon.ico` and `public/apple-touch-icon.png` from `public/favicon.svg` (smurg's icon);
- `public/shots/*.webp` except `demo*.webp`, the pictures of the interface, cut from the screenshots in `shots/` as
  its `SHOTS` table says. When a picture's size changes, change the `width` and `height` of its `<img>` in `pages/home.html`.

The screenshots in `shots/` (dark, twice the density, English, and one in Traditional Chinese) show the real
interface with real Claude Code sessions, staged: two members (Ann and Bo) with made-up addresses, the machine
names `ann-laptop` and `bo-desktop`, and a small made-up project (`storefront`). Nothing private may be in a pixel
of them: no real name, address, host name, home folder, or Claude account or plan.

They show the page of 0.11.0 (the one web.smurg.ai serves), and they are **not pictures of a window**: the stage,
`scripts/demo-stage.mjs`, starts `smurg-relay-dev` and two daemons, serves the built page (`apps/web/dist-web`),
and opens it for Ann and for Bo in a browser without a screen, logged in through the dev relay's form. So they
have no title bar; the home page draws a browser's frame around the first one in CSS. The screenshots committed
were made on 2026-12-18 from 0.11.0 on Linux with Chrome 159 and Claude Code 2.1.348 to 2.1.352:

- `terminals.png` and `terminals.zh-TW.png` (2880 x 1800): Ann's whole page, 1440 x 900, with her session and
  Bo's side by side, both at work.
- `mail.png`, `inbox.png` and `task.png` (800 x 1696): only the panel, the page's right 400 pixels under the top
  bar (`clip` of the screenshot). The rest of the page is left out because a terminal behind the panel may show
  the banner of Claude Code.
- `editor.png` (1256 x 1570): only the editor of Ann's page (the page 1180 wide), with a file of Ann's computer
  that Bo has opened from his page too, and his cursor in it.

To make them again:

- A machine's name: the stage writes `{"machine_name": "…"}` into each `$SMURG_HOME/config.json` before the
  daemon's first start. Otherwise a daemon uses the host name, and it would be in the pictures: the page's home
  and the foot of the sidebar show it. (`smurg join --machine-name` names the computer in the workspace only.)
- Give Claude Code a project folder whose path shows nothing (its banner prints the working directory, the model
  and the plan), and give each agent enough work that the banner has left the terminal before a picture of it.
- The person who runs the stage may have the smurg plugin installed for their own Claude Code. `STAGE_CLAUDE`
  names a wrapper that starts Claude Code with `--settings '{"enabledPlugins":{"smurg@smurg":false}}'` (the
  daemon gives the session its own copy) and whose `CLAUDE_CODE_SHELL_PREFIX` makes `smurg` in the agent's shell
  the build under test, not the installed one.
- Put `{"spinnerTipsEnabled": false}` into `.claude/settings.local.json` of both project folders before the
  sessions start: a tip under the spinner may say what the account has left of something.
- The inbox: mail waits for a person only when the sender's role is below `agent`. For that picture Bo ran
  `smurg grant Ann --role editor --mail ask`, and `smurg grant Ann --reset` after it.
- smurg keeps ended sessions in the sidebar: use fresh state folders for a clean picture.
- Read every picture at full size before keeping it, and search the page's text for the names that must not be
  there.

### The recording in the READMEs

`public/shots/demo.webp` and `demo.zh-TW.webp` (1440 x 832, about 1.7 MB each, 40 seconds) are recordings of
the same stage, not drawings: Ann types a question for the agent on Bo's computer, and the frames show what her
page showed until the answer was back. The READMEs show them first. The home pages did until 2026-12-11: the
owner found the recording too crowded there, so the pages show the diagram above and the still picture
`terminals*.webp` instead. They were made on 2026-12-18 with the pictures above, at 1280 x 740 CSS pixels and
twice the density. To make them again:

1. `STAGE_DIR=<an empty private folder> STAGE_CLAUDE=<the wrapper> VW=1280 VH=740 node
   apps/site/scripts/demo-stage.mjs` (its header says what it needs) and, through its socket: Ann creates the
   workspace `storefront` from her project folder, Bo joins, and each starts one session (`checkout`, `api`).
   What a member may do needs no command: the default is the widest.
2. `openPage('ann', 'zh-TW')` opens Ann's page in Chinese. In Ann's page click her session, then Shift+click
   Bo's; do the same in Bo's page with his own first, so that his terminal has the size of the pane Ann watches
   it in ("99%" in its header).
3. Let the agents exchange one question first (`say`, then `settle`): the first time, each loads the smurg skill
   and reads its guide, which makes a long take. Then give each some work whose answer fills its terminal
   (`say`, `settle`), so that the banner of Claude Code is out of sight.
4. `record(page, 'frames', '<the question>')`, then
   `python3 apps/site/scripts/demo-assemble.py <STAGE_DIR>/frames public/shots/demo.webp 1440 68`.
5. Look at a frame of every turn at full size (what stands under the spinner changes from turn to turn), at the
   first and the last frame, and at the animation in a browser, before you keep it: the same rules as for the
   pictures. Then `stop`.

## Checks

```sh
cargo test -p smurg-site -p smurg-site-worker     # the download rules, the generator, this site's own build
cargo run -p smurg-site -- build                  # writes apps/site/dist/; lists every problem when it refuses
```

To look at it, run the Worker locally (wrangler's own runtime, no Cloudflare account; `worker-build` as in
[docs/DEVELOPMENT.md](../../docs/DEVELOPMENT.md#the-workers-under-wrangler)):

```sh
source scripts/env.sh
export PATH="$PWD/.tools/cargo/bin:$PATH"
cd crates/smurg-site-worker
pnpm exec wrangler dev --env dev --ip 127.0.0.1 --port 8790     # http://127.0.0.1:8790
```

Look at both languages, light and dark, at 1440, 820 and 390 pixels wide. Deploying is a maintainer's job:
[docs/RELEASING.md](../../docs/RELEASING.md#4-deploying-the-site).
