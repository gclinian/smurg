// Which computer the window shows: this one (the local model), or another computer of the owner's account reached
// through this computer's daemon (an AppModel on a ViaTransport, DESIGN.md section 6a). A switch makes a new model
// and a fresh `ui` store, stops the old remote model and closes its transport; the window remounts its contents.
// The choice is remembered, and on start the window goes back to it only once this computer's daemon says it can.
import type { ComputerView, MachineId, StatusResult, WorkspaceId } from '../api/generated/index.ts';
import type { HostTransport } from '../api/transport.ts';
import { ViaTransport } from '../api/via-transport.ts';
import type { Key } from '../i18n/i18n.ts';
import { AppModel, hasComputers, remoteWorkspaceKey } from './model.ts';
import { createStore, type Store } from './store.ts';
import { createUiStore, toggleView, type UiState } from './ui.ts';

const VIEWED_KEY = 'smurg.computer';

export interface ComputerViewState {
  /** The computer shown; null for this one. */
  readonly machine: MachineId | null;
  readonly model: AppModel;
  readonly ui: Store<UiState>;
}

/** The other computers of the account as this computer's daemon lists them (none for an older daemon). */
export function computersOf(status: StatusResult | null): readonly ComputerView[] {
  return status && hasComputers(status) ? (status.computers ?? []) : [];
}

/** Why a computer cannot be opened from here now, in words; null when it can. */
export function closedReason(computer: ComputerView): Key | null {
  if (computer.lets_you === 'waiting') return 'computers.reasonWaiting';
  if (computer.lets_you === 'blocked') return 'computers.reasonBlocked';
  if (computer.lets_you === 'off') return 'computers.reasonOff';
  if (!computer.online) return 'computers.reasonOffline';
  if (computer.lets_you !== 'allowed') return 'computers.reasonUnknown';
  return null;
}

/** This computer's daemon can open that computer now: it knows `via`, and the computer is online and lets it in. */
export function canOpen(status: StatusResult | null, machine: MachineId): boolean {
  const computer = computersOf(status).find((c) => c.machine_id === machine);
  return computer !== undefined && closedReason(computer) === null;
}

/** The first 16 hex characters of a machine id in groups of four (`a1b2-c3d4-e5f6-0718`), as the daemon writes a fingerprint. */
export function fingerprint(machine: MachineId): string {
  return (machine.slice(0, 16).match(/.{1,4}/g) ?? []).join('-');
}

function readViewed(): MachineId | null {
  try {
    const value = globalThis.localStorage?.getItem(VIEWED_KEY) ?? null;
    return value && /^[0-9a-f]{32}$/.test(value) ? value : null;
  } catch {
    return null;
  }
}

function writeViewed(machine: MachineId | null): void {
  try {
    if (machine === null) globalThis.localStorage?.removeItem(VIEWED_KEY);
    else globalThis.localStorage?.setItem(VIEWED_KEY, machine);
  } catch {
    // storage unavailable: the choice lasts for this run
  }
}

export interface ComputerViewsOptions {
  /** The hosted page: its computers come in after the first status, so it waits for the remembered one. */
  readonly patient?: boolean;
  /** Makes the transport of another computer (tests shorten its waits). */
  readonly via?: (host: HostTransport, machine: MachineId) => ViaTransport;
}

export class ComputerViews {
  /** This computer's own daemon, always. */
  readonly local: AppModel;
  readonly current: Store<ComputerViewState>;
  private readonly host: HostTransport | null;
  private readonly patient: boolean;
  private readonly makeVia: (host: HostTransport, machine: MachineId) => ViaTransport;
  /** The computer the window showed when the app was last closed, until it is opened or given up. */
  private remembered: MachineId | null;
  private unwatch: (() => void) | null = null;

  /** `host` is the local model's transport when it can carry requests for other computers; null otherwise. */
  constructor(local: AppModel, host: HostTransport | null, options: ComputerViewsOptions = {}) {
    this.local = local;
    this.host = host;
    this.patient = options.patient ?? false;
    this.makeVia = options.via ?? ((h, machine) => new ViaTransport(h, machine));
    this.current = createStore<ComputerViewState>({ machine: null, model: local, ui: createUiStore() });
    this.remembered = readViewed();
  }

  /**
   * Goes back to the computer shown when the app was last closed, once this computer's daemon has answered: only
   * when it knows `via` and lists that computer as online and letting this one in; otherwise the window stays here.
   */
  restore(): void {
    if (this.remembered === null || this.host === null) {
      this.remembered = null;
      return;
    }
    const decide = (): void => {
      const status = this.local.status.get();
      if (status === null || this.remembered === null) return;
      const machine = this.remembered;
      if (this.patient && !canOpen(status, machine)) return;
      this.remembered = null;
      this.unwatch?.();
      this.unwatch = null;
      if (machine !== status.machine_id && canOpen(status, machine) && this.current.get().machine === null) {
        // Settings that were opened meanwhile (the page came back from paying) stay open.
        const settings = this.current.get().ui.get().view === 'settings';
        this.open(machine);
        if (settings) this.current.get().ui.set((v) => toggleView(v, 'settings'));
      } else writeViewed(null);
    };
    this.unwatch = this.local.status.subscribe(decide);
    decide();
  }

  /** Shows a computer (null: this one), and in it a workspace when one is named. */
  open(machine: MachineId | null, workspace?: WorkspaceId): void {
    const here = machine === null || machine === this.local.thisMachine();
    const now = this.current.get();
    if ((here && now.machine === null) || (!here && now.machine === machine)) {
      if (workspace) void now.model.selectWorkspace(workspace);
      return;
    }
    this.remembered = null;
    let next: ComputerViewState;
    if (here || this.host === null) {
      next = { machine: null, model: this.local, ui: createUiStore() };
      if (workspace) void this.local.selectWorkspace(workspace);
    } else {
      const model = new AppModel(this.makeVia(this.host, machine), { workspaceKey: remoteWorkspaceKey(machine), workspace: workspace ?? null });
      model.start();
      next = { machine, model, ui: createUiStore() };
    }
    this.current.set(next);
    writeViewed(next.machine);
    if (now.machine !== null) {
      now.model.dispose();
      now.model.transport.close();
    }
  }

  /** Back to this computer. */
  back(): void {
    this.open(null);
  }

  /** The app closes (tests): the remote view's link is closed. */
  dispose(): void {
    this.unwatch?.();
    const now = this.current.get();
    if (now.machine !== null) {
      now.model.dispose();
      now.model.transport.close();
    }
  }
}
