// The terminal's font comes with the page (JetBrains Mono, imported in main.tsx). xterm.js measures the size of a
// cell once, when a terminal opens, with whatever font is loaded then: so the page waits for the font before it
// draws the app, but never long.
const FACES = ["13px 'JetBrains Mono Variable'", "bold 13px 'JetBrains Mono Variable'"];

/** Resolves when the terminal's font is loaded, or after `capMs` when it is slow or missing. */
export async function terminalFontReady(capMs = 2500): Promise<void> {
  const fonts = typeof document === 'undefined' ? undefined : document.fonts;
  if (!fonts || typeof fonts.load !== 'function') return;
  const loaded = Promise.all(FACES.map((face) => fonts.load(face))).catch(() => undefined);
  await Promise.race([loaded, new Promise((resolve) => setTimeout(resolve, capMs))]);
}
