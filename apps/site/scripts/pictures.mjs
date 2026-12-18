// The pictures of smurg.ai that are drawn, not written: run after changing what they are drawn from, and commit
// the results.
//
//   node apps/site/scripts/pictures.mjs            (after `source scripts/env.sh`; needs Google Chrome)
//
//   public/og.png, public/zh-TW/og.png   the preview pictures of a link (1200 x 630), from each language's h1
//   public/favicon.ico (16, 32, 48 px), public/apple-touch-icon.png (180 px)   from public/favicon.svg
//   public/shots/*.webp                  the pictures of the interface, cut from the screenshots in shots/ (SHOTS below)
//
// Everything is drawn by the system's Chrome, headless, through the playwright-core that the end-to-end tests
// already use; nothing is downloaded and no page of the network is opened.
import { createRequire } from 'node:module';
import { mkdir, readFile, writeFile, access } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const site = join(dirname(fileURLToPath(import.meta.url)), '..');
const require = createRequire(join(site, '../e2e/package.json'));
const { chromium } = require('playwright-core');

// A picture of the interface: the screenshot in shots/ it is cut from, the part of it that is kept (left, top, width
// and height as fractions of the screenshot), and the width in pixels it is saved at.
const SHOTS = [
  { out: 'terminals.webp', from: 'terminals.png', part: [0, 0, 1, 1], width: 2480 },
  { out: 'terminals.zh-TW.webp', from: 'terminals.zh-TW.png', part: [0, 0, 1, 1], width: 2480 },
  // The features. The three panels are screenshots of the panel alone (800 x 1696: the drawer of 400 CSS pixels at
  // twice the density), of which the upper 500 CSS pixels are kept; the editor is a screenshot of the editor alone.
  // All four are 4 to 5, the shape the page shows them in (.shot in style.css).
  { out: 'mail.webp', from: 'mail.png', part: [0, 0, 1, 1000 / 1696], width: 800 },
  { out: 'inbox.webp', from: 'inbox.png', part: [0, 0, 1, 1000 / 1696], width: 800 },
  { out: 'task.webp', from: 'task.png', part: [0, 0, 1, 1000 / 1696], width: 800 },
  { out: 'editor.webp', from: 'editor.png', part: [0, 0, 1, 1], width: 1200 },
];

const LANGUAGES = [
  { code: 'en', dir: '', font: "system-ui, 'Segoe UI', 'Helvetica Neue', Arial, sans-serif", size: 84 },
  { code: 'zh-TW', dir: 'zh-TW', font: "'PingFang TC', 'Noto Sans TC', 'Noto Sans CJK TC', sans-serif", size: 70 },
];

const chrome = process.env.SMURG_TEST_CHROME ?? (process.platform === 'darwin'
  ? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'
  : '/usr/bin/google-chrome');
const browser = await chromium.launch({ executablePath: chrome, headless: true });
const context = await browser.newContext({ deviceScaleFactor: 1 });
const page = await context.newPage();
const dataUrl = (type, bytes) => `data:${type};base64,${Buffer.from(bytes).toString('base64')}`;
const mark = dataUrl('image/svg+xml', await readFile(join(site, 'public/favicon.svg')));
// The site's own font for the Latin letters of the preview pictures.
const inter = dataUrl('font/woff2', await readFile(join(site, 'public/fonts/inter-latin-wght-normal.woff2')));
const escape = (text) => text.replace(/&/g, '&amp;').replace(/</g, '&lt;');

// The preview pictures.
for (const language of LANGUAGES) {
  const strings = JSON.parse(await readFile(join(site, 'strings', `${language.code}.json`), 'utf8'));
  await page.setViewportSize({ width: 1200, height: 630 });
  await page.setContent(`<!doctype html><meta charset="utf-8"><style>
    @font-face { font-family: 'Inter Variable'; font-weight: 100 900; src: url(${inter}) format('woff2-variations'); }
    body { margin: 0; width: 1200px; height: 630px; box-sizing: border-box; padding: 72px 80px; background: #0a0a0c;
      color: #f4f4f5; font-family: 'Inter Variable', ${language.font}; display: flex; flex-direction: column;
      justify-content: space-between; position: relative; overflow: hidden; }
    /* the page's own ground: a faint grid and an amber light from the top */
    body::before, body::after { content: ''; position: absolute; inset: 0; }
    body::before { background-image: linear-gradient(rgb(255 255 255 / 0.05) 1px, transparent 1px),
      linear-gradient(90deg, rgb(255 255 255 / 0.05) 1px, transparent 1px); background-size: 60px 60px;
      -webkit-mask-image: radial-gradient(ellipse 80% 90% at 50% 0%, #000 20%, transparent 100%); }
    body::after { background: radial-gradient(ellipse 60% 70% at 50% 0%, rgb(245 176 65 / 0.22), transparent 100%); }
    body > * { position: relative; z-index: 1; }
    .brand { display: flex; align-items: center; gap: 20px; font-size: 42px; font-weight: 650; letter-spacing: -0.02em; }
    .brand img { width: 72px; height: 72px; border-radius: 18px; box-shadow: 0 0 0 1px rgb(255 255 255 / 0.14); }
    h1 { margin: 0; max-width: 980px; font-size: ${language.size}px; line-height: 1.1; font-weight: 650;
      letter-spacing: ${language.code === 'en' ? '-0.04em' : '0'}; text-wrap: balance; }
    p { margin: 0; color: #a1a1aa; font-size: 28px; font-weight: 500; }
  </style><div class="brand"><img src="${mark}" alt="">smurg</div><h1>${escape(strings['hero.h1'])}</h1><p>smurg.ai</p>`);
  await page.evaluate(() => document.fonts.ready);
  const out = join(site, 'public', language.dir, 'og.png');
  await mkdir(dirname(out), { recursive: true });
  await page.screenshot({ path: out });
  console.log(`drew ${out}`);
}

// The icons: the SVG drawn at each size. An .ico file is a small table followed by the PNG of each size.
async function markPng(size, round) {
  await page.setViewportSize({ width: size, height: size });
  // The phone's home screen rounds the corners itself, so its icon fills the square.
  const fill = round ? 'transparent' : '#1c2230';
  await page.setContent(`<!doctype html><style>html, body { margin: 0; background: ${fill}; }
    img { display: block; width: ${size}px; height: ${size}px; }</style><img src="${mark}" alt="">`);
  return page.screenshot({ omitBackground: round });
}
const sizes = [16, 32, 48];
const pngs = [];
for (const size of sizes) pngs.push(await markPng(size, true));
const header = Buffer.alloc(6 + 16 * sizes.length);
header.writeUInt16LE(1, 2);
header.writeUInt16LE(sizes.length, 4);
let offset = header.length;
sizes.forEach((size, i) => {
  const at = 6 + 16 * i;
  header.writeUInt8(size, at);
  header.writeUInt8(size, at + 1);
  header.writeUInt16LE(1, at + 4);
  header.writeUInt16LE(32, at + 6);
  header.writeUInt32LE(pngs[i].length, at + 8);
  header.writeUInt32LE(offset, at + 12);
  offset += pngs[i].length;
});
await writeFile(join(site, 'public/favicon.ico'), Buffer.concat([header, ...pngs]));
await writeFile(join(site, 'public/apple-touch-icon.png'), await markPng(180, false));
console.log('drew public/favicon.ico and public/apple-touch-icon.png');

// The pictures of the interface.
await mkdir(join(site, 'public/shots'), { recursive: true });
for (const shot of SHOTS) {
  const from = join(site, 'shots', shot.from);
  try {
    await access(from);
  } catch {
    console.log(`skipped ${shot.out}: there is no shots/${shot.from}`);
    continue;
  }
  await page.setContent('<!doctype html><canvas></canvas>');
  const result = await page.evaluate(
    async ({ source, part, width }) => {
      const image = new Image();
      image.src = source;
      await image.decode();
      const [left, top, w, h] = part;
      const sw = Math.round(image.naturalWidth * w);
      const sh = Math.round(image.naturalHeight * h);
      const canvas = document.querySelector('canvas');
      canvas.width = Math.min(width, sw);
      canvas.height = Math.round((canvas.width * sh) / sw);
      const pen = canvas.getContext('2d');
      pen.imageSmoothingQuality = 'high';
      pen.drawImage(image, Math.round(image.naturalWidth * left), Math.round(image.naturalHeight * top), sw, sh, 0, 0, canvas.width, canvas.height);
      const blob = await new Promise((done) => canvas.toBlob(done, 'image/webp', 0.86));
      const bytes = new Uint8Array(await blob.arrayBuffer());
      let text = '';
      for (let i = 0; i < bytes.length; i += 0x8000) text += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
      return { base64: btoa(text), width: canvas.width, height: canvas.height };
    },
    { source: dataUrl('image/png', await readFile(from)), part: shot.part, width: shot.width },
  );
  await writeFile(join(site, 'public/shots', shot.out), Buffer.from(result.base64, 'base64'));
  console.log(`cut public/shots/${shot.out} (${result.width} x ${result.height}): width="${result.width}" height="${result.height}"`);
}

await browser.close();
