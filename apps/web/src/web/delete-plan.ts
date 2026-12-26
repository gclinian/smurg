// Deleting a workspace from the hosted page. Only the computer that holds the workspace key can end it, and the page
// lists a workspace through any computer of the account that is in it: so the page asks each of them what it is there
// (their own `status`, over `via`), ends it on the one with the key, then takes it off the others and off this
// browser, so that it is gone from the home. No computer's folder or files are touched (`workspace.remove`).
import type { MachineId, OpName, WorkspaceId, WorkspaceInfo } from '../api/generated/index.ts';
import { API_CODE, API_REMOVE } from '../api/generated/limits.ts';
import { TransportError, type Params, type Result } from '../api/transport.ts';
import { shownName } from '../app/Computers.tsx';
import { computersOf, type ComputerViews } from '../state/computers.ts';
import type { HomeWorkspace } from './workspaces.ts';

/**
 * `delete`: it ends for everyone. `leave`: it is another person's. `away`: it is this person's, but the computer
 * with the key does not answer now. `clear`: it ended, or this person was removed: only the entry is left.
 * `unreachable`: nothing that is in it answers.
 */
export type DeleteKind = 'delete' | 'leave' | 'away' | 'clear' | 'unreachable';

/** A computer of the account that is in the workspace, or this browser (`machine` null). */
export interface DeletePlace {
  readonly machine: MachineId | null;
  readonly name: string;
  readonly api: number;
  readonly version: string;
  /** Its process and its log, to tell a smurg that was left behind (`Leftover`). */
  readonly pid: number;
  readonly log: string | null;
  readonly info: WorkspaceInfo;
  /** Sessions smurg started that run there: they end. */
  readonly ends: readonly string[];
  /** Agents their person started there: they keep running, outside the workspace. */
  readonly keeps: readonly string[];
}

/**
 * An old smurg that still runs on a computer beside the one its person uses now: the state folder was deleted while it
 * ran, and a new smurg was set up there with a new key. The account sees two computers of one name; the workspace is in
 * the old one, which no command on that computer reaches any more. Only ending its process helps.
 */
export interface Leftover {
  readonly name: string;
  readonly version: string;
  readonly pid: number;
  /** The version of the smurg that is used there now. */
  readonly newer: string;
}

export interface DeletePlan {
  readonly id: WorkspaceId;
  readonly name: string;
  readonly kind: DeleteKind;
  /** The one that holds the key first. */
  readonly places: readonly DeletePlace[];
  readonly members: number;
  /** The owner's name, when it is another person's. */
  readonly owner: string;
  /** The account's computers that are in it and did not answer: they keep it. */
  readonly away: readonly string[];
  /** Computers whose smurg cannot remove a workspace yet, with the version that runs there. */
  readonly older: readonly { readonly name: string; readonly version: string }[];
  readonly leftover: Leftover | null;
  /** `unreachable`: the computers that are not online, when the list can forget all that are in it. */
  readonly forget: readonly MachineId[];
}

function ask<O extends OpName>(views: ComputerViews, machine: MachineId | null, op: O, params: Params<O>): Promise<Result<O>> {
  return views.local.transport.request(op, params, machine === null ? {} : { via: machine });
}

/** Closes the link the question opened to a computer, unless the window shows that computer. */
function done(views: ComputerViews, machine: MachineId | null): void {
  if (machine === null || views.current.get().machine === machine) return;
  void ask(views, null, 'computer.leave', { machine }).catch(() => {});
}

async function placeOf(views: ComputerViews, id: WorkspaceId, machine: MachineId | null, name: string): Promise<DeletePlace | null> {
  const status = await ask(views, machine, 'status', {});
  // Whoever ran the request must be the computer that was asked: this deletes.
  if (machine !== null && status.machine_id !== machine) throw new TransportError('wrong_machine', 'another computer answered');
  const info = status.workspaces.find((w) => w.id === id);
  if (!info) return null;
  let ends: string[] = [];
  let keeps: string[] = [];
  if (machine !== null && !info.damaged) {
    const live = (await ask(views, machine, 'session.list', { workspace: id })).sessions.filter((s) => s.status !== 'exited');
    ends = live.filter((s) => !s.external).map((s) => s.name).sort();
    keeps = live.filter((s) => s.external).map((s) => s.name).sort();
  }
  return { machine, name, api: status.api ?? 0, version: status.version, pid: status.pid, log: status.log ?? null, info, ends, keeps };
}

/**
 * The line for a terminal that ends the smurg left behind. It looks at the process first: a number says nothing on
 * another computer or after a restart. KILL, because a smurg that ends in order removes the socket of the new one.
 */
export function endCommand(pid: number): string {
  return `ps -p ${pid} -o args= | grep -q 'smurg.* daemon' && kill -9 ${pid}`;
}

/** Whether one of `places` is a smurg left behind: another computer of its name writes the same log. */
async function leftoverOf(views: ComputerViews, places: readonly DeletePlace[]): Promise<Leftover | null> {
  const computers = computersOf(views.local.status.get());
  for (const p of places) {
    const self = computers.find((c) => c.machine_id === p.machine);
    if (!self || p.log === null || !Number.isSafeInteger(p.pid)) continue;
    for (const c of computers) {
      if (c === self || c.name !== self.name || !c.online || c.lets_you !== 'allowed') continue;
      const other = await ask(views, c.machine_id, 'status', {}).catch(() => null);
      done(views, c.machine_id);
      if (other?.machine_id === c.machine_id && other.log === p.log && (other.api ?? 0) > p.api) return { name: self.name, version: p.version, pid: p.pid, newer: other.version };
    }
  }
  return null;
}

/** What deleting `workspace` would do now. Changes nothing. */
export async function planDelete(views: ComputerViews, workspace: HomeWorkspace, browserName: string): Promise<DeletePlan> {
  const { id } = workspace;
  const all = computersOf(views.local.status.get());
  const local = views.local.status.get()?.machine_name ?? '';
  const away: string[] = [];
  const silent = new Set<MachineId>();
  const asked = await Promise.all(
    workspace.routes.map(async (route) => {
      const now = all.find((c) => c.machine_id === route.machine) ?? route.computer;
      const name = now ? shownName(now, all, local) : browserName;
      if (route.closed === null) {
        try {
          return await placeOf(views, id, route.machine, name);
        } catch {
          // it went, or refuses: it keeps the workspace
        }
      }
      away.push(name);
      if (route.machine !== null) silent.add(route.machine);
      return null;
    }),
  );
  const found = asked.filter((p) => p !== null);
  const holds = (p: DeletePlace): boolean => p.info.owner && !p.info.gone && !p.info.damaged;
  const places = [...found.filter(holds), ...found.filter((p) => !holds(p))];
  const inside = places.filter((p) => !p.info.gone && !p.info.damaged);
  let kind: DeleteKind = 'clear';
  let owner = '';
  if (places.length === 0) kind = 'unreachable';
  else if (places.some(holds)) kind = 'delete';
  else if (inside[0]) {
    const { members } = await ask(views, inside[0].machine, 'members', { workspace: id });
    const of = members.find((m) => m.role === 'owner');
    kind = of?.you ? 'away' : 'leave';
    owner = of?.name ?? '';
    if (of?.you) {
      // An offline computer lists no workspaces, so the home does not know that it is in this one: the roster does.
      const here = new Set(places.map((p) => p.machine));
      for (const m of of.machines) if (!m.browser && !here.has(m.machine_id) && !silent.has(m.machine_id)) away.push(m.name);
    }
  }
  const older = places.filter((p) => p.api < API_REMOVE);
  const leftover = await leftoverOf(views, older);
  for (const p of places) done(views, p.machine);
  // One that is online would be on the list again at once.
  const online = new Set(computersOf(views.local.status.get()).filter((c) => c.online).map((c) => c.machine_id));
  const forget = kind === 'unreachable' && ![...silent].some((m) => online.has(m)) ? [...silent] : [];
  return {
    id,
    name: workspace.name,
    kind,
    places,
    members: Math.max(1, ...places.map((p) => p.info.members ?? 1)),
    owner,
    away,
    older: older.map((p) => ({ name: p.name, version: p.version })),
    leftover,
    forget,
  };
}

export interface DeleteResult {
  /** Places that still have it, with what they said. The workspace itself ended all the same. */
  readonly kept: readonly { readonly name: string; readonly error: unknown }[];
}

/**
 * Does what the plan said. Throws when the first step fails (nothing changed then: with `delete` that is the computer
 * with the key); a later place that fails is named in the result.
 */
export async function runDelete(views: ComputerViews, plan: DeletePlan): Promise<DeleteResult> {
  const kept: { name: string; error: unknown }[] = [];
  for (const machine of plan.forget) await ask(views, null, 'computer.forget', { machine });
  for (const [i, place] of plan.places.entries()) {
    const { machine } = place;
    try {
      if (i === 0 && plan.kind === 'delete' && place.api >= API_CODE) {
        // The relay keeps a code until it is told: without this a person who types it would wait for nobody.
        await ask(views, machine, 'code.off', { workspace: plan.id }).catch(() => {});
      }
      // `force` only for the sessions the person was shown: others refuse, and are named.
      const force = place.ends.length > 0;
      const shown = views.current.get();
      if (shown.machine === machine) await shown.model.removeWorkspace(plan.id, force);
      else await ask(views, machine, 'workspace.remove', { workspace: plan.id, ...(force ? { force } : {}) });
    } catch (error) {
      if (i === 0) throw error;
      kept.push({ name: place.name, error });
    } finally {
      done(views, machine);
    }
  }
  await views.local.refreshStatus();
  return { kept };
}
