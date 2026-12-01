# smurg.ai

The product page of smurg at <https://smurg.ai> (English) and <https://smurg.ai/zh-TW/> (Traditional Chinese),
with the download links and the privacy policy (`/privacy/`, `/zh-TW/privacy/`). The guides are not here: the
pages link them in the repository on GitHub.

Three parts make it:

| Part | Where | What it does |
|---|---|---|
| The pages' source | `apps/site/` (this directory) | templates (`pages/`), the words of each language (`strings/`), and the files that are served as they are (`public/`) |
| The generator | `crates/smurg-site` (`smurg-site build`) | writes `apps/site/dist/` (git-ignored) from the source, and refuses to when something is wrong |
| The Worker | `crates/smurg-site-worker` | a Cloudflare Worker (Rust) with `dist/` as its static assets; its own code answers only `/download/<name>` |

## Downloads

A release on GitHub holds twelve files whose names carry the version. The pages link each one without it, for
example `/download/smurg-desktop-darwin-arm64.dmg`, and the Worker answers with a redirect (302) to that file
in the **newest release**. So the download buttons follow a new release by themselves, about five minutes after
it is published, without a deploy of the site.

- The list of the twelve names is `DOWNLOADS` in `crates/smurg-site/src/downloads.rs`. The generator and the
  Worker both use it: a page cannot link a download the Worker does not answer, and each home page must link all
  twelve.
- The Worker learns the newest version from where `https://github.com/gclinian/smurg/releases/latest` redirects
  to, and remembers it for five minutes. That request carries nothing about the visitor. When it fails, the
  Worker uses the version it was built from, so a download never fails because of it.
- A pre-release is never offered: GitHub's "latest" does not name one.
- When a release adds, removes or renames a file, change `DOWNLOADS`, the links in `pages/home.html` and the
  test that lists the names, and deploy the site after the release is published.

The first button of a home page offers the file for the visitor's system (`public/site.js` shows one of the
buttons that are already in the page; it asks nothing of any server). A Mac does not say which chip it has, so
a Mac gets the Apple silicon file, with the Intel one beside it. Without scripts the button leads to the list.

## Editing

- **Words:** `strings/en.json` and `strings/zh-TW.json` have the same keys; a value is HTML. Change both. The
  two home pages are one template, so they always have the same parts in the same order.
- **Say only what is true.** Every sentence of the pages follows `README.md`, `docs/HOW-IT-WORKS.md` and
  `docs/SECURITY-MODEL.md`. The pages say plainly that there is no sandbox, that every member can watch the
  terminals, what was not tested, and that smurg is not affiliated with Anthropic; a test holds these lines.
  When the status section of the README changes, read the pages again (the notes under the two download cards,
  "Know this before you invite someone").
- **The pages name no version.** What changed in a version is the changelog's job.
- **Templates:** `{{name}}` is a value of the page (`title`, `prefix`, `other_path`, …; the list is in
  `crates/smurg-site/src/build.rs`) or else the string of that name; `{{>name}}` is the partial
  `pages/partials/name.<language>.html` or `pages/partials/name.html`. A new page is one entry of `PAGES` there,
  with its strings `<template>.title` and `<template>.description`.
- **No inline script or style**, no `style="…"`, no `on…=` attribute: the Content-Security-Policy in
  `public/_headers` allows only this site's own files, and requires Trusted Types, so `site.js` sets text and
  attributes only. The generator refuses a page that breaks this. There are no web fonts, no analytics, no
  cookies and no request to another site from a page; the privacy policy says so.
- **The privacy policy** is `pages/partials/privacy-body.en.html` and `privacy-body.zh-TW.html`. Google's review
  of the login reads `https://smurg.ai/privacy/`: keep both addresses, change both languages together, and move
  the date at the top. Change the policy **before** the site or a relay starts handling data in a new way.
- **Addresses of the 0.7 site** that other pages may still name (`/docs/…`, `/license/`, `/github`) are answered
  by `public/_redirects`, without the Worker. `/install.sh` (the 0.7 installer) is gone on purpose.

## Pictures

`node apps/site/scripts/pictures.mjs` (after `source scripts/env.sh`; it needs Google Chrome, which it runs
headless and offline) draws, and you commit the results:

- `public/og.png` and `public/zh-TW/og.png`, the preview picture of a link, from each language's `hero.h1`;
- `public/favicon.ico` and `public/apple-touch-icon.png` from `public/favicon.svg` (the app's icon);
- `public/shots/*.webp`, the pictures of the app, cut from the screenshots in `shots/` as its `SHOTS` table
  says. When a picture's size changes, change the `width` and `height` of its `<img>` in `pages/home.html`.

The screenshots in `shots/` are of the real app with the real Claude Code, staged: two members (Ann and Bo) with
made-up addresses and machine names, a small made-up project. Nothing private may be in a pixel of them: no
real name, address, host name, home folder or Claude account.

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
