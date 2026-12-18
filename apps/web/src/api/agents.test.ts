import { describe, expect, it } from 'vitest';
import { agentsOf, defaultAgentOf, hasAgents, sessionAgent } from './agents.ts';
import type { SessionInfo } from './generated/index.ts';
import { API_AGENTS, API_TRANSCRIPT } from './generated/limits.ts';

const info = (kind: SessionInfo['kind'], agent?: SessionInfo['agent']): Pick<SessionInfo, 'kind' | 'agent'> => (agent ? { kind, agent } : { kind });

describe('which agent a session runs', () => {
  it('reads `agent`, which is left out for Claude Code; a shell has none', () => {
    expect(sessionAgent(info('claude'))).toBe('claude');
    expect(sessionAgent(info('claude', 'claude'))).toBe('claude');
    expect(sessionAgent(info('claude', 'codex'))).toBe('codex');
    expect(sessionAgent(info('claude', 'antigravity'))).toBe('antigravity');
    expect(sessionAgent(info('shell'))).toBeNull();
  });
});

describe('the agents of a computer', () => {
  it('are the ones its daemon found, in the daemon’s order, from API_AGENTS on', () => {
    expect(hasAgents({ api: API_AGENTS })).toBe(true);
    expect(agentsOf({ api: API_AGENTS, agents: ['antigravity', 'codex'] })).toEqual(['codex', 'antigravity']);
  });

  it('are only Claude Code from an older daemon, or when it found none (it then says why it cannot start one)', () => {
    expect(hasAgents({ api: API_TRANSCRIPT })).toBe(false);
    expect(hasAgents(null)).toBe(false);
    expect(agentsOf({ api: API_TRANSCRIPT, agents: ['codex'] })).toEqual(['claude']);
    expect(agentsOf({ api: API_AGENTS, agents: [] })).toEqual(['claude']);
    expect(agentsOf(null)).toEqual(['claude']);
  });

  it('start with the default agent set there, else the first found', () => {
    expect(defaultAgentOf({ api: API_AGENTS, agents: ['claude', 'codex'], default_agent: 'codex' })).toBe('codex');
    expect(defaultAgentOf({ api: API_AGENTS, agents: ['codex', 'antigravity'] })).toBe('codex');
    // One that is not found there (any more) is not picked.
    expect(defaultAgentOf({ api: API_AGENTS, agents: ['claude'], default_agent: 'antigravity' })).toBe('claude');
    expect(defaultAgentOf({ api: API_TRANSCRIPT, agents: [], default_agent: 'codex' })).toBe('claude');
  });
});
