// A simulated teammate in a shared document of the mock daemon (`pnpm dev:mock`): a second Yjs client with its own
// document and awareness, connected to the DocHost like any other client, so the app sees real Yjs updates and
// y-protocols awareness from someone else. With the `editor` role (Mei on this machine) it types a line and
// erases it again, over and over; with `viewer` (Ravi) it only moves its cursor: the machine refuses its edits.
import * as awarenessProtocol from 'y-protocols/awareness';
import * as Y from 'yjs';
import { fromBase64, toBase64 } from '../base64.ts';
import type { DocHost } from './doc-host.ts';

export interface TeammateOptions {
  readonly host: DocHost;
  readonly id: string;
  readonly name: string;
  readonly writable: boolean;
  /** What it types (an editor), at the end of the first line, as a new line. */
  readonly line?: string;
}

export class MockTeammate {
  readonly doc = new Y.Doc();
  readonly awareness: awarenessProtocol.Awareness;
  readonly key: string;
  private readonly options: TeammateOptions;
  private readonly text: Y.Text;
  /** Just after the last character it typed (sticks to that character). */
  private cursor: Y.RelativePosition | null = null;
  private typed = 0;
  private phase: 'typing' | 'pause' | 'erasing' | 'rest' = 'rest';
  private wait = 3;
  private gone = false;

  constructor(options: TeammateOptions) {
    this.options = options;
    this.key = `mate:${options.id}`;
    this.text = this.doc.getText('content');
    const opened = options.host.open(this.key, { deliver: (kind, data) => this.deliver(kind, data) }, options.writable);
    Y.applyUpdate(this.doc, fromBase64(opened.state), 'host');
    this.doc.on('update', (update: Uint8Array, origin: unknown) => {
      if (origin === 'host' || this.gone) return;
      try {
        this.options.host.update(this.key, toBase64(update), this.options.writable);
      } catch {
        // a viewer: the machine refuses
      }
    });
    this.awareness = new awarenessProtocol.Awareness(this.doc);
    this.awareness.on('update', ({ added, updated, removed }: { added: number[]; updated: number[]; removed: number[] }, origin: unknown) => {
      if (origin !== 'local' || this.gone) return;
      this.options.host.applyAwareness(this.key, awarenessProtocol.encodeAwarenessUpdate(this.awareness, [...added, ...updated, ...removed]));
    });
    this.awareness.setLocalState({ user: { id: options.id, name: options.name } });
    this.placeAt(Math.min(this.text.length, this.text.toString().indexOf('\n') + 1 || 0));
  }

  private deliver(kind: string, data: Uint8Array): void {
    if (kind === 'update') Y.applyUpdate(this.doc, data, 'host');
    if (kind === 'closed') this.leave();
  }

  /** One step of the script (the mock's timer calls it about every 150 ms). */
  step(): void {
    if (this.gone) return;
    if (!this.options.writable || !this.options.line) {
      // A viewer reads along: the cursor goes down a line now and then.
      if (--this.wait > 0) return;
      this.wait = 8;
      const lines = this.text.toString().split('\n');
      const line = Math.floor(Math.random() * Math.max(1, lines.length - 1));
      const offset = lines.slice(0, line).reduce((n, l) => n + l.length + 1, 0);
      this.select(offset, offset + Math.min(lines[line]?.length ?? 0, 12));
      return;
    }
    const line = this.options.line;
    switch (this.phase) {
      case 'rest':
        if (--this.wait > 0) return;
        {
          const end = this.text.toString().indexOf('\n');
          const at = end < 0 ? this.text.length : end;
          this.text.insert(at, '\n');
          this.placeAt(at + 1);
          this.typed = 0;
          this.phase = 'typing';
        }
        return;
      case 'typing': {
        const at = this.here();
        if (at === null) return this.reset();
        this.text.insert(at, line[this.typed] as string);
        this.typed++;
        this.placeAt(at + 1);
        if (this.typed >= line.length) {
          this.phase = 'pause';
          this.wait = 30;
        }
        return;
      }
      case 'pause':
        if (--this.wait <= 0) this.phase = 'erasing';
        return;
      case 'erasing': {
        const at = this.here();
        if (at === null || at === 0) return this.reset();
        // The typed characters, then the newline that was added before them.
        this.text.delete(at - 1, 1);
        this.placeAt(at - 1, -1);
        if (this.typed-- <= 0) this.reset();
        return;
      }
    }
  }

  leave(): void {
    if (this.gone) return;
    this.awareness.setLocalState(null);
    this.gone = true;
    this.options.host.close(this.key);
    this.awareness.destroy();
    this.doc.destroy();
  }

  private reset(): void {
    this.phase = 'rest';
    this.wait = 20;
    this.typed = 0;
  }

  private here(): number | null {
    if (!this.cursor) return null;
    const abs = Y.createAbsolutePositionFromRelativePosition(this.cursor, this.doc);
    return abs && abs.type === this.text ? abs.index : null;
  }

  private placeAt(index: number, assoc = -1): void {
    this.cursor = Y.createRelativePositionFromTypeIndex(this.text, index, assoc);
    this.select(index, index);
  }

  /** The awareness field y-monaco reads: relative positions of the selection's anchor and head. */
  private select(anchor: number, head: number): void {
    this.awareness.setLocalStateField('selection', {
      anchor: Y.createRelativePositionFromTypeIndex(this.text, anchor),
      head: Y.createRelativePositionFromTypeIndex(this.text, head),
    });
  }
}
