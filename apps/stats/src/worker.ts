import * as page from '../dist/page.ts';
import { handle, hourly } from './app.ts';
import type { Ctx, Env } from './runtime.ts';

export default {
  fetch: (request: Request, env: Env, ctx: Ctx): Promise<Response> => handle(request, env, ctx, page),
  scheduled: (event: { scheduledTime: number }, env: Env): Promise<void> => hourly(env, event.scheduledTime),
};
