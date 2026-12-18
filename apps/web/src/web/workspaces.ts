// The workspaces of the hosted page's home: each workspace once, however many computers of the account are in it, with
// the ways this page reaches it: through one of those computers, or as this browser itself (it joined with a code).
import type { ComputerView, MachineId, StatusResult, WorkspaceId } from '../api/generated/index.ts';
import type { Key } from '../i18n/i18n.ts';
import { closedReason, computersOf } from '../state/computers.ts';

export interface WorkspaceRoute {
  /** The computer of the account the workspace is reached through; null: this browser is in it itself. */
  readonly machine: MachineId | null;
  /** That computer, as the account lists it; null for this browser. */
  readonly computer: ComputerView | null;
  readonly online: boolean;
  /** Why the workspace cannot be opened this way now; null when it can. */
  readonly closed: Key | null;
}

export interface HomeWorkspace {
  readonly id: WorkspaceId;
  readonly name: string;
  /** The account's computers that are in it, in the order the account lists them; this browser last. */
  readonly routes: readonly WorkspaceRoute[];
  /** The way a press on the workspace takes: null when none is open now. */
  readonly best: WorkspaceRoute | null;
}

/**
 * The way a workspace opens: through the first computer of the account that lets this page in (the page is that
 * computer's owner there: its inbox, mail and tasks, and sessions it may start), else as this browser.
 */
function bestOf(routes: readonly WorkspaceRoute[]): WorkspaceRoute | null {
  return routes.find((r) => r.machine !== null && r.closed === null) ?? routes.find((r) => r.machine === null) ?? null;
}

/** By name, so that a computer that comes or goes moves no workspace on the page. */
export function homeWorkspaces(status: StatusResult | null): readonly HomeWorkspace[] {
  if (status === null) return [];
  const all = new Map<WorkspaceId, { name: string; routes: WorkspaceRoute[] }>();
  const at = (id: WorkspaceId, name: string): WorkspaceRoute[] => {
    const known = all.get(id);
    if (known) return known.routes;
    const routes: WorkspaceRoute[] = [];
    all.set(id, { name, routes });
    return routes;
  };
  for (const computer of computersOf(status)) {
    for (const w of computer.workspaces ?? []) at(w.id, w.name).push({ machine: computer.machine_id, computer, online: computer.online, closed: closedReason(computer) });
  }
  for (const w of status.workspaces) at(w.id, w.name).push({ machine: null, computer: null, online: w.online, closed: null });
  return [...all]
    .map(([id, w]) => ({ id, name: w.name, routes: w.routes, best: bestOf(w.routes) }))
    .sort((a, b) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id));
}
