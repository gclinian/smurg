// Which coding agent a session runs (DESIGN.md section 7b): Claude Code, Codex or Antigravity. A session's `kind` is
// `claude` for every agent session; `agent` says which, and is left out for Claude Code (and by older daemons).
import type { AgentKind, SessionInfo, StatusResult } from './generated/index.ts';
import { API_AGENTS } from './generated/limits.ts';

/** Every agent, in the daemon's order (`AgentKind::ALL`). */
export const AGENTS: readonly AgentKind[] = ['claude', 'codex', 'antigravity'];

/** The name people know an agent by (a product name: the same in every language). */
export const AGENT_NAME: Record<AgentKind, string> = { claude: 'Claude Code', codex: 'Codex', antigravity: 'Antigravity' };

/** Its command, also the short tag of its sessions (`agy` for Antigravity, as the daemon's name prefix). */
export const AGENT_COMMAND: Record<AgentKind, string> = { claude: 'claude', codex: 'codex', antigravity: 'agy' };

/** The agent of a session; null for a shell. */
export function sessionAgent(info: Pick<SessionInfo, 'kind' | 'agent'>): AgentKind | null {
  return info.kind === 'shell' ? null : (info.agent ?? 'claude');
}

/** The daemon runs other agents than Claude Code (`agent` in `session.start`, `agents` and `default_agent`). */
export function hasAgents(status: Pick<StatusResult, 'api'> | null): boolean {
  return status !== null && (status.api ?? 0) >= API_AGENTS;
}

/**
 * The agents a computer can start, by its status: the ones its daemon found (`agents`), or only Claude Code from a
 * daemon without them (and when it found none: the daemon then says why it cannot start one).
 */
export function agentsOf(status: Pick<StatusResult, 'api' | 'agents'> | null): readonly AgentKind[] {
  if (!hasAgents(status)) return ['claude'];
  const found = AGENTS.filter((a) => status?.agents?.includes(a));
  return found.length > 0 ? found : ['claude'];
}

/** The agent a computer starts when none is asked for: its setting, else the first one found. */
export function defaultAgentOf(status: Pick<StatusResult, 'api' | 'agents' | 'default_agent'> | null): AgentKind {
  const offered = agentsOf(status);
  const set = hasAgents(status) ? status?.default_agent : undefined;
  return set && offered.includes(set) ? set : (offered[0] as AgentKind);
}
