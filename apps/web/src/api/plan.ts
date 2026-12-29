// The account's plan at the relay (docs/SECURITY-MODEL.md, "The plan"): what shared workspaces cost, asked and changed
// with the browser's login. Only the hosted page has it; a payment itself happens on the payment service's own page.
import type { PageResponse, PlaceResponse, PlanResponse, WorkspaceId } from './generated/index.ts';

export interface PlanApi {
  get(): Promise<PlanResponse>;
  /** The relay asks the payment service first: somebody is back from paying. */
  refresh(): Promise<PlanResponse>;
  /** The address of the page to pay on. */
  checkout(): Promise<string>;
  /** Pays for `places` shared workspaces: more at once (charged now), fewer from the next period on. `from` is how many
   * the page shows as paid for: when it is another number by now, nothing changes (409). */
  places(places: number, from: number): Promise<PlanResponse>;
  sharing(workspace: WorkspaceId, on: boolean): Promise<PlaceResponse>;
  cancel(cancel: boolean): Promise<PlanResponse>;
  /** The address of the page with the bills and the card. */
  portal(): Promise<string>;
  /** Where to log in again and come back to the plan. */
  loginAddress(): string;
}

/** What went wrong, by the relay's HTTP status; 0 when it could not be reached. */
export class PlanError extends Error {
  readonly status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

export class RelayPlan implements PlanApi {
  private readonly relay: string;
  constructor(relay: string) {
    this.relay = relay;
  }

  get(): Promise<PlanResponse> {
    return this.ask('/api/plan');
  }
  refresh(): Promise<PlanResponse> {
    return this.ask('/api/plan/refresh', {});
  }
  async checkout(): Promise<string> {
    return (await this.ask<PageResponse>('/api/plan/checkout', {})).url;
  }
  places(places: number, from: number): Promise<PlanResponse> {
    return this.ask('/api/plan/places', { places, from });
  }
  sharing(workspace: WorkspaceId, on: boolean): Promise<PlaceResponse> {
    return this.ask('/api/plan/sharing', { workspace_id: workspace, on });
  }
  cancel(cancel: boolean): Promise<PlanResponse> {
    return this.ask('/api/plan/cancel', { cancel });
  }
  async portal(): Promise<string> {
    return (await this.ask<PageResponse>('/api/plan/portal', {})).url;
  }

  loginAddress(): string {
    return `${this.relay}/auth/web?return_to=${encodeURIComponent(`${window.location.origin}/?plan`)}`;
  }

  private async ask<T>(path: string, body?: object): Promise<T> {
    let response: Response;
    try {
      response = await fetch(this.relay + path, {
        credentials: 'include',
        cache: 'no-store',
        ...(body ? { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) } : {}),
      });
    } catch {
      throw new PlanError(0, 'the relay did not answer');
    }
    if (!response.ok) {
      const said = (await response.json().catch(() => null)) as { message?: string } | null;
      throw new PlanError(response.status, said?.message ?? `HTTP ${response.status}`);
    }
    return (await response.json()) as T;
  }
}
