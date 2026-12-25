// The parts of the Workers runtime that this Worker uses.

export interface AnalyticsSql {
  query(request: { query: string; params?: Record<string, string | number | boolean | null> }): Promise<{ data: Record<string, unknown>[] }>;
}

export interface Kv {
  get(key: string, type: 'json'): Promise<unknown>;
  put(key: string, value: string): Promise<void>;
}

export interface Env {
  ANALYTICS: AnalyticsSql;
  HISTORY: Kv;
}

export interface Ctx {
  /** Set by Cloudflare when Access let the request through, and by nothing else. */
  access?: { aud: string };
  waitUntil(work: Promise<unknown>): void;
}
