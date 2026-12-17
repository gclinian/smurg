// Small local work-arounds where the generated contract does not (yet) say what the app needs. Each one is listed
// in the hand-off report so the contract can be fixed; when it is, the adapter goes.
import type { GrantView, MachineId, MachineView, MemberView, Role, SessionInfo } from './generated/index.ts';
import { API_REMOVE, API_SHARED, API_TRANSCRIPT } from './generated/limits.ts';

/**
 * GAP: the contract does not define the `smurg://` link form. Accepted here:
 *  - `smurg://join?link=<the https invite link, URL-encoded>`
 *  - `smurg://<relay host>/join/<workspace id>#k=…&s=…` (the https link with its scheme replaced)
 * Returns the https invite link the `join` op takes, or null.
 */
export function inviteFromDeepLink(url: string): string | null {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return null;
  }
  if (parsed.protocol !== 'smurg:') return null;
  const inner = parsed.searchParams.get('link');
  if (inner) return isInviteLink(inner) ? inner : null;
  const rest = url.slice('smurg://'.length);
  const https = `https://${rest}`;
  return isInviteLink(https) ? https : null;
}

/** `https://<relay>/join/<ws_…>#k=<fingerprint>&s=<secret>` (DESIGN.md section 4); http only for a local relay. */
export function isInviteLink(text: string): boolean {
  let parsed: URL;
  try {
    parsed = new URL(text.trim());
  } catch {
    return false;
  }
  const local = parsed.hostname === '127.0.0.1' || parsed.hostname === 'localhost';
  if (parsed.protocol !== 'https:' && !(local && parsed.protocol === 'http:')) return false;
  if (!/^\/join\/ws_[A-Za-z0-9_-]{22}\/?$/.test(parsed.pathname)) return false;
  const fragment = new URLSearchParams(parsed.hash.replace(/^#/, ''));
  return !!fragment.get('k') && !!fragment.get('s');
}

/** Every computer of the roster with its member (not the browsers: nothing runs on those). */
export function machinesOf(members: readonly MemberView[]): { member: MemberView; machine: MachineView }[] {
  return members.flatMap((member) => member.machines.filter((machine) => !machine.browser).map((machine) => ({ member, machine })));
}

export function findMachine(members: readonly MemberView[], id: MachineId): { member: MemberView; machine: MachineView } | null {
  return machinesOf(members).find((entry) => entry.machine.machine_id === id) ?? null;
}

/**
 * What this person may do on a machine: on this machine everything; on their own other machines what the
 * machine's hello said (own machines count as `agent`); elsewhere the role the last hello gave (`viewer` when
 * none was received yet: the machine decides anyway, and refuses with `forbidden`).
 */
/**
 * What this computer is called in the workspace on screen: its name in the roster, which is the one its person
 * chose when joining and the one teammates see. The daemon's own name (the host name, unless configured) only
 * where no workspace lists this computer.
 */
export function thisMachineName(members: readonly MemberView[], daemonName: string): string {
  for (const member of members) for (const machine of member.machines) if (machine.this_machine) return machine.name;
  return daemonName;
}

export function roleOn(members: readonly MemberView[], thisMachine: MachineId | null, machine: MachineId): Role {
  if (machine === thisMachine) return 'agent';
  const found = findMachine(members, machine);
  if (!found) return 'viewer';
  const view = found.machine.grants_for_you;
  if (view?.own) return 'agent';
  if (view) return view.grant.role;
  // GAP: no hello received yet. Own machines are `agent` by rule (DESIGN.md section 3 rule 2).
  return found.member.you ? 'agent' : 'viewer';
}

export function canType(members: readonly MemberView[], thisMachine: MachineId | null, session: SessionInfo): boolean {
  // A Claude Code its person started and registered: smurg has no terminal of it to type into.
  if (session.external) return false;
  return session.status !== 'exited' && roleOn(members, thisMachine, session.machine) === 'agent';
}

/**
 * Whether a registered session's conversation (an agent started in its person's own terminal) can be shown here
 * (DESIGN.md section 7a), and if not, why:
 *  - `shown`: this computer's smurg reads it, or the computer it runs on serves it to this one (its grant view says
 *    `conversations`);
 *  - `update_here`: this computer's daemon is too old for it;
 *  - `update_there`: the other computer runs a smurg without the peer feature `transcript`;
 *  - `open_computer`: the same, on another computer of the person's own: it can be opened from the computer list;
 *  - `not_shared`: the other computer's owner turned `share_conversations` off.
 */
export type ConversationAccess = 'shown' | 'update_here' | 'update_there' | 'open_computer' | 'not_shared';

export function conversationAccess(where: { local: boolean; daemonApi: number; view: GrantView | null | undefined; mine: boolean }): ConversationAccess {
  if (where.local) return where.daemonApi >= API_TRANSCRIPT ? 'shown' : 'update_here';
  if (where.daemonApi < API_SHARED) return where.mine && where.daemonApi >= API_TRANSCRIPT ? 'open_computer' : 'update_here';
  const shares = where.view?.conversations;
  if (shares === true) return 'shown';
  if (shares === false) return 'not_shared';
  return where.mine ? 'open_computer' : 'update_there';
}

/**
 * Whether this person may write prompts to a registered session on a machine: on this machine always (the owner), on
 * another one with the agent role there, as for typing into a terminal (DESIGN.md section 7a).
 */
export function mayPrompt(members: readonly MemberView[], thisMachine: MachineId | null, machine: MachineId): boolean {
  return roleOn(members, thisMachine, machine) === 'agent';
}

/**
 * Whether this person may end a session, take a registered one off the list, or remove an ended one from it
 * (`session.close`), and if not, why:
 *  - `ok`;
 *  - `update_here`: this computer's smurg is older than the op for another machine (or for an ended session);
 *  - `offline`: the session's machine is not reachable now;
 *  - `update_there`: that machine runs a smurg without the peer feature `close_session`;
 *  - `no_role`: this person does not have the role `agent` there (the machine would refuse).
 */
export type CloseAccess = 'ok' | 'update_here' | 'offline' | 'update_there' | 'no_role';

export function closeAccess(where: { members: readonly MemberView[]; thisMachine: MachineId | null; daemonApi: number; session: SessionInfo }): CloseAccess {
  const { members, thisMachine, daemonApi, session } = where;
  const local = session.machine === thisMachine;
  // An older daemon ends a session of its own, and nothing else.
  if (local) return session.status !== 'exited' || daemonApi >= API_REMOVE ? 'ok' : 'update_here';
  if (daemonApi < API_REMOVE) return 'update_here';
  const found = findMachine(members, session.machine);
  if (!found?.machine.online) return 'offline';
  if (!(found.machine.features ?? []).includes('close_session')) return 'update_there';
  return roleOn(members, thisMachine, session.machine) === 'agent' ? 'ok' : 'no_role';
}

/** The agent address of a session: `<machine name>/<session name>` (DESIGN.md section 8). */
export function addressOf(members: readonly MemberView[], session: SessionInfo): string {
  const found = findMachine(members, session.machine);
  return `${found?.machine.name ?? session.machine.slice(0, 8)}/${session.name}`;
}
