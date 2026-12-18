// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { canWriteFiles, editorAccess, type AccessInput } from './rights.ts';

const base: AccessInput = { role: 'editor', isThisMachine: false, daemonWritable: true, online: true, phase: 'synced' };

describe('who may edit', () => {
  it('follows the role: viewer reads; editor and agent edit; the machine’s owner always can', () => {
    expect(canWriteFiles('viewer', false)).toBe(false);
    expect(canWriteFiles('editor', false)).toBe(true);
    expect(canWriteFiles('agent', false)).toBe(true);
    expect(canWriteFiles('viewer', true)).toBe(true);
    expect(editorAccess({ ...base, role: 'viewer' })).toEqual({ canEdit: false, reason: 'viewer' });
    expect(editorAccess({ ...base, role: 'editor' })).toEqual({ canEdit: true });
    expect(editorAccess({ ...base, role: 'agent' })).toEqual({ canEdit: true });
    expect(editorAccess({ ...base, role: 'viewer', isThisMachine: true })).toEqual({ canEdit: true });
  });

  it('obeys the machine when it says no, whatever the roster says', () => {
    expect(editorAccess({ ...base, daemonWritable: false })).toEqual({ canEdit: false, reason: 'viewer' });
  });

  it('is read-only while offline, closed, opening or failed; editing goes on during a resync', () => {
    expect(editorAccess({ ...base, online: false })).toEqual({ canEdit: false, reason: 'offline' });
    expect(editorAccess({ ...base, phase: 'offline' })).toEqual({ canEdit: false, reason: 'offline' });
    expect(editorAccess({ ...base, phase: 'closed', online: false })).toEqual({ canEdit: false, reason: 'closed' });
    expect(editorAccess({ ...base, phase: 'opening', daemonWritable: null })).toEqual({ canEdit: false, reason: 'syncing' });
    expect(editorAccess({ ...base, phase: 'failed' })).toEqual({ canEdit: false, reason: 'failed' });
    expect(editorAccess({ ...base, phase: 'resyncing' })).toEqual({ canEdit: true });
    // Dropped by the machine (`closed`): read-only until it is open again.
    expect(editorAccess({ ...base, phase: 'reopening' })).toEqual({ canEdit: false, reason: 'reopening' });
    // Offline beats the role: the note says why it is read-only now.
    expect(editorAccess({ ...base, role: 'viewer', online: false })).toEqual({ canEdit: false, reason: 'offline' });
  });
});
