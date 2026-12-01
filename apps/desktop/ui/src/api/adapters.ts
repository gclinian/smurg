// Small local work-arounds where the generated contract does not (yet) say what the app needs. Each one is listed
// in the hand-off report so the contract can be fixed; when it is, the adapter goes.
import type { MachineId, MachineView, MemberView, Role, SessionInfo } from './generated/index.ts';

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

/** Every machine of the roster with its member. */
export function machinesOf(members: readonly MemberView[]): { member: MemberView; machine: MachineView }[] {
  return members.flatMap((member) => member.machines.map((machine) => ({ member, machine })));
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

/** The agent address of a session: `<machine name>/<session name>` (DESIGN.md section 8). */
export function addressOf(members: readonly MemberView[], session: SessionInfo): string {
  const found = findMachine(members, session.machine);
  return `${found?.machine.name ?? session.machine.slice(0, 8)}/${session.name}`;
}
