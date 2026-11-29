// Who may change files on a machine, and why the editor is read-only when it is (DESIGN.md section 3 rule 2:
// `viewer` reads files; `editor` and `agent` also edit them; the machine's owner always can). The machine decides
// anyway (it refuses with `forbidden`); this only keeps the screen honest. Pure: tested in rights.test.ts.
import type { Role } from '../api/generated/index.ts';

/** The role allows writing files there (the shared editor and the file tree's actions). */
export function canWriteFiles(role: Role, isThisMachine: boolean): boolean {
  return isThisMachine || role === 'editor' || role === 'agent';
}

/** `reopening`: the machine dropped this client from the document (`closed` event) and it is opened again. */
export type DocPhase = 'opening' | 'synced' | 'resyncing' | 'reopening' | 'offline' | 'closed' | 'failed';

export interface AccessInput {
  /** The role this person has on the machine (`agent` on this machine and on their own machines). */
  readonly role: Role;
  readonly isThisMachine: boolean;
  /** `doc.open` said the caller may edit; null before the first answer. */
  readonly daemonWritable: boolean | null;
  /** The machine is reachable and the app is connected to the daemon. */
  readonly online: boolean;
  readonly phase: DocPhase;
}

export type ReadOnlyReason = 'viewer' | 'offline' | 'reopening' | 'closed' | 'syncing' | 'failed';

export type Access = { readonly canEdit: true } | { readonly canEdit: false; readonly reason: ReadOnlyReason };

/**
 * Whether the editor takes typing now. Read-only until the first sync (typing into a document that has not received
 * the file's content would duplicate it), while the machine is offline (nothing could be sent; it resyncs when it is
 * back), while the document is opened again after the machine dropped this client, after the file is gone, and for a `viewer` (or when the machine itself says no).
 */
export function editorAccess(input: AccessInput): Access {
  if (input.phase === 'closed') return { canEdit: false, reason: 'closed' };
  if (!input.online || input.phase === 'offline') return { canEdit: false, reason: 'offline' };
  if (input.phase === 'reopening') return { canEdit: false, reason: 'reopening' };
  if (!canWriteFiles(input.role, input.isThisMachine) || input.daemonWritable === false) return { canEdit: false, reason: 'viewer' };
  if (input.phase === 'failed') return { canEdit: false, reason: 'failed' };
  // A resync after a lost update keeps the content: typing goes on and is sent once it is done.
  if (input.phase === 'opening' || input.daemonWritable === null) return { canEdit: false, reason: 'syncing' };
  return { canEdit: true };
}
