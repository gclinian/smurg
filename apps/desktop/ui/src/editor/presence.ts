// Other people's cursors in the shared editor: a stable colour per member and the CSS that y-monaco's decoration
// classes (`yRemoteSelection-<clientID>`, `yRemoteSelectionHead-<clientID>`) need. Nothing here imports Monaco.
//
// The name and id in an awareness state are what the other client claims (awareness is free-form JSON relayed by the
// daemon); the colour is computed here from the claimed id, never taken from the state, and the name is cut short and
// escaped before it reaches a stylesheet.

/** Readable on the light and the dark theme alike. */
export const PRESENCE_COLORS = ['#d9534f', '#2f80c9', '#3f9a4a', '#b8741a', '#8e5cc2', '#1e9c95', '#c2477f', '#6b7d1f'] as const;

/** The same member always gets the same colour (FNV-1a over the id). */
export function colorFor(id: string): string {
  let hash = 0x811c9dc5;
  for (let i = 0; i < id.length; i++) {
    hash ^= id.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  return PRESENCE_COLORS[hash % PRESENCE_COLORS.length] as string;
}

/** What smurg puts in its own awareness state under `user`. */
export interface PresenceUser {
  readonly id: string;
  readonly name: string;
}

export interface RemoteCursor {
  readonly clientId: number;
  readonly id: string;
  readonly name: string;
  readonly color: string;
}

const MAX_NAME = 32;

/** The remote people in an awareness state map (not this client; one entry per client with a `user`). */
export function remoteCursors(states: ReadonlyMap<number, Record<string, unknown>>, selfClientId: number): RemoteCursor[] {
  const out: RemoteCursor[] = [];
  for (const [clientId, state] of states) {
    if (clientId === selfClientId || !Number.isSafeInteger(clientId)) continue;
    const user = state['user'] as { id?: unknown; name?: unknown } | undefined;
    if (!user || typeof user !== 'object') continue;
    const name = typeof user.name === 'string' && user.name.trim() ? user.name.trim().slice(0, MAX_NAME) : '?';
    const id = typeof user.id === 'string' && user.id ? user.id : name;
    out.push({ clientId, id, name, color: colorFor(id) });
  }
  return out.sort((a, b) => a.name.localeCompare(b.name) || a.clientId - b.clientId);
}

/** A CSS string literal that can hold any text: every character outside [A-Za-z0-9 ] as a hex escape. */
export function cssString(text: string): string {
  let out = '"';
  for (const ch of text) {
    out += /^[A-Za-z0-9 ]$/.test(ch) ? ch : `\\${(ch.codePointAt(0) ?? 0x3f).toString(16)} `;
  }
  return `${out}"`;
}

/** The stylesheet for the remote cursors: a tinted selection, a coloured caret and the name above it. */
export function cursorCss(cursors: readonly RemoteCursor[]): string {
  return cursors
    .map(
      ({ clientId, name, color }) =>
        `.yRemoteSelection-${clientId}{background-color:${color}33;}` +
        `.yRemoteSelectionHead-${clientId}{position:absolute;border-left:2px solid ${color};height:100%;box-sizing:border-box;}` +
        `.yRemoteSelectionHead-${clientId}::after{content:${cssString(name)};position:absolute;left:-2px;top:-1.35em;padding:0 4px;` +
        `border-radius:3px 3px 3px 0;background:${color};color:#fff;font:600 10px/1.35em var(--font-ui);white-space:nowrap;pointer-events:none;z-index:10;}`,
    )
    .join('\n');
}
