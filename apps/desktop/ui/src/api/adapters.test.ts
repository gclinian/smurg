import { describe, expect, it } from 'vitest';
import { canType, closeAccess, conversationAccess, inviteFromDeepLink, isInviteLink, mayPrompt, roleOn, thisMachineName } from './adapters.ts';
import { API_AGENTS, API_REMOVE, API_SHARED, API_TRANSCRIPT } from './generated/limits.ts';
import { M, members, sessions } from './mock/fixtures.ts';

const LINK = 'https://relay.smurg.ai/join/ws_Q2hlY2tvdXRBcHBEZW1vMQ#k=abc&s=def';

describe('invite links', () => {
  it('accepts the https form and a local http relay', () => {
    expect(isInviteLink(LINK)).toBe(true);
    expect(isInviteLink(` ${LINK} `)).toBe(true);
    expect(isInviteLink('http://127.0.0.1:8787/join/ws_Q2hlY2tvdXRBcHBEZW1vMQ#k=a&s=b')).toBe(true);
    expect(isInviteLink('http://relay.smurg.ai/join/ws_Q2hlY2tvdXRBcHBEZW1vMQ#k=a&s=b')).toBe(false);
    expect(isInviteLink('https://relay.smurg.ai/join/ws_short#k=a&s=b')).toBe(false);
    expect(isInviteLink('https://relay.smurg.ai/join/ws_Q2hlY2tvdXRBcHBEZW1vMQ#k=a')).toBe(false);
    expect(isInviteLink('javascript:alert(1)')).toBe(false);
  });

  it('reads both smurg:// forms', () => {
    expect(inviteFromDeepLink(`smurg://join?link=${encodeURIComponent(LINK)}`)).toBe(LINK);
    expect(inviteFromDeepLink(LINK.replace('https://', 'smurg://'))).toBe(LINK);
    expect(inviteFromDeepLink('smurg://join?link=https%3A%2F%2Fevil.example%2F')).toBeNull();
    expect(inviteFromDeepLink(LINK)).toBeNull();
    expect(inviteFromDeepLink('not a url')).toBeNull();
  });
});

describe('what this person may do on a machine', () => {
  const roster = members();
  const all = sessions();
  it('everything here, the hello’s role elsewhere, agent on own machines', () => {
    expect(roleOn(roster, M.ianLaptop, M.ianLaptop)).toBe('agent');
    expect(roleOn(roster, M.ianLaptop, M.ianDesktop)).toBe('agent');
    expect(roleOn(roster, M.ianLaptop, M.mei)).toBe('agent');
    expect(roleOn(roster, M.ianLaptop, M.ravi)).toBe('viewer');
    expect(roleOn(roster, M.ianLaptop, M.sofia)).toBe('viewer');
    expect(roleOn(roster, M.ianLaptop, 'ffffffffffffffffffffffffffffffff')).toBe('viewer');
  });

  it('types only with the agent role, never into an ended session', () => {
    const ravi = all[M.ravi] ?? [];
    expect(canType(roster, M.ianLaptop, (all[M.mei] ?? [])[0]!)).toBe(true);
    expect(canType(roster, M.ianLaptop, ravi[0]!)).toBe(false);
    expect(canType(roster, M.ianLaptop, { ...(all[M.ianLaptop] ?? [])[0]!, status: 'exited' })).toBe(false);
  });
});

describe('what this computer is called', () => {
  it('its name in the workspace, which teammates see, not the daemon’s own name', () => {
    expect(thisMachineName(members(), 'some-host-name')).toBe('ian-laptop');
    const renamed = members().map((m) => ({ ...m, machines: m.machines.map((x) => (x.this_machine ? { ...x, name: 'bo-desktop' } : x)) }));
    expect(thisMachineName(renamed, 'some-host-name')).toBe('bo-desktop');
  });

  it('the daemon’s own name where no workspace lists this computer', () => {
    expect(thisMachineName([], 'some-host-name')).toBe('some-host-name');
    const others = members().map((m) => ({ ...m, machines: m.machines.filter((x) => !x.this_machine) }));
    expect(thisMachineName(others, 'some-host-name')).toBe('some-host-name');
  });
});

describe('the conversation of a registered session', () => {
  const view = (conversations: boolean | undefined) => ({ machine: M.mei, grant: { role: 'viewer' as const, mail: 'allow' as const }, own: false, ...(conversations === undefined ? {} : { conversations }) });
  it('is shown here from api 3, elsewhere from api 5 where the other computer serves it', () => {
    expect(conversationAccess({ local: true, daemonApi: API_TRANSCRIPT, view: null, mine: true })).toBe('shown');
    expect(conversationAccess({ local: true, daemonApi: 2, view: null, mine: true })).toBe('update_here');
    expect(conversationAccess({ local: false, daemonApi: API_SHARED, view: view(true), mine: false })).toBe('shown');
    expect(conversationAccess({ local: false, daemonApi: API_SHARED, view: view(false), mine: false })).toBe('not_shared');
    expect(conversationAccess({ local: false, daemonApi: API_SHARED, view: view(undefined), mine: false })).toBe('update_there');
    expect(conversationAccess({ local: false, daemonApi: API_SHARED, view: view(undefined), mine: true })).toBe('open_computer');
    expect(conversationAccess({ local: false, daemonApi: API_AGENTS, view: view(true), mine: false })).toBe('update_here');
    expect(conversationAccess({ local: false, daemonApi: API_AGENTS, view: view(true), mine: true })).toBe('open_computer');
  });
  it('takes prompts from the agent role there, or on this person’s own computers', () => {
    const roster = members();
    expect(mayPrompt(roster, M.ianLaptop, M.ianLaptop)).toBe(true);
    expect(mayPrompt(roster, M.ianLaptop, M.ianDesktop)).toBe(true);
    expect(mayPrompt(roster, M.ianLaptop, M.mei)).toBe(true);
    expect(mayPrompt(roster, M.ianLaptop, M.ravi)).toBe(false);
  });
});

describe('who may end or remove a session', () => {
  const all = sessions();
  const of = (machine: string, name: string) => all[machine]!.find((s) => s.name === name)!;
  const access = (session: ReturnType<typeof of>, daemonApi = API_REMOVE, roster = members()) => closeAccess({ members: roster, thisMachine: M.ianLaptop, daemonApi, session });

  it('this computer always ends its own; removing an ended one needs a smurg that can', () => {
    expect(access(of(M.ianLaptop, 'api'))).toBe('ok');
    expect(access(of(M.ianLaptop, 'api'), API_SHARED)).toBe('ok');
    const ended = { ...of(M.ianLaptop, 'api'), status: 'exited' as const };
    expect(access(ended)).toBe('ok');
    expect(access(ended, API_SHARED)).toBe('update_here');
  });

  it('elsewhere: the agent role there, a smurg there that can, the computer online', () => {
    expect(access(of(M.mei, 'checkout'))).toBe('ok');
    expect(access(of(M.mei, 'checkout'), API_SHARED)).toBe('update_here');
    expect(access(of(M.ravi, 'infra'))).toBe('no_role');
    expect(access(of(M.ravi, 'old-migration'))).toBe('no_role');
    const older = members().map((m) => ({ ...m, machines: m.machines.map((x) => ({ ...x, features: x.machine_id === M.mei ? ['task_to_agent', 'agents', 'transcript'] : x.features })) }));
    expect(access(of(M.mei, 'checkout'), API_REMOVE, older)).toBe('update_there');
    const offline = members().map((m) => ({ ...m, machines: m.machines.map((x) => ({ ...x, online: x.machine_id === M.mei ? false : x.online })) }));
    expect(access(of(M.mei, 'checkout'), API_REMOVE, offline)).toBe('offline');
  });
});
