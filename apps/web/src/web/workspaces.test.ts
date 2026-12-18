// The home page's list: a workspace once, however many computers of the account are in it, and the way it opens.
import { describe, expect, it } from 'vitest';
import type { ComputerView, StatusResult, WorkspaceInfo } from '../api/generated/index.ts';
import { homeWorkspaces } from './workspaces.ts';

const SERVER = 'b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0';
const STUDIO = 'e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0';
const INFRA = { id: 'ws_infra', name: 'infra', folder: '/srv/infra' };
const SHOP = { id: 'ws_shop', name: 'shop', folder: '/srv/shop' };

const computer = (machine_id: string, name: string, more: Partial<ComputerView> = {}): ComputerView => ({
  machine_id,
  name,
  online: true,
  access: 'allowed',
  lets_you: 'allowed',
  fingerprint: (machine_id.slice(0, 16).match(/.{4}/g) ?? []).join('-'),
  first_seen: 1,
  last_seen: 2,
  workspaces: [],
  ...more,
});

const joined = (id: string, name: string, online = true): WorkspaceInfo => ({ id, name, folder: '', owner: false, roster_version: 1, online }) as WorkspaceInfo;

const status = (computers: ComputerView[], workspaces: WorkspaceInfo[] = []): StatusResult =>
  ({ version: '0.11.0', protocol: 8, machine_id: 'f'.repeat(32), machine_name: 'browser', workspaces, pid: 1, api: 6, own_computers: 'allow', computers, computers_online: true }) as unknown as StatusResult;

describe('the workspaces of the home page', () => {
  it('lists a workspace once with every computer of the account that is in it, by name', () => {
    const list = homeWorkspaces(status([computer(SERVER, 'ian-server', { workspaces: [SHOP, INFRA] }), computer(STUDIO, 'ian-studio', { workspaces: [INFRA] })]));
    expect(list.map((w) => [w.name, w.routes.map((r) => r.computer?.name)])).toEqual([
      ['infra', ['ian-server', 'ian-studio']],
      ['shop', ['ian-server']],
    ]);
    expect(list[0]?.best?.machine).toBe(SERVER);
  });

  it('opens through the first computer that lets the page in, else as this browser, else not at all', () => {
    const waits = computer(SERVER, 'ian-server', { lets_you: 'waiting', workspaces: [INFRA] });
    const open = computer(STUDIO, 'ian-studio', { workspaces: [INFRA] });
    expect(homeWorkspaces(status([waits, open]))[0]?.best?.machine).toBe(STUDIO);
    // This browser joined it with a code too: the computer's way first, the browser's when no computer is open.
    expect(homeWorkspaces(status([open], [joined(INFRA.id, 'infra')]))[0]?.best?.machine).toBe(STUDIO);
    const own = homeWorkspaces(status([waits], [joined(INFRA.id, 'infra')]))[0];
    expect(own?.routes.map((r) => r.machine)).toEqual([SERVER, null]);
    expect(own?.best?.machine).toBeNull();
    const closed = homeWorkspaces(status([waits]))[0];
    expect(closed?.best).toBeNull();
    expect(closed?.routes[0]?.closed).toBe('computers.reasonWaiting');
  });

  it('a workspace only this browser is in is listed too, and nothing before the first status', () => {
    expect(homeWorkspaces(null)).toEqual([]);
    const list = homeWorkspaces(status([], [joined('ws_team', 'team', false)]));
    expect(list.map((w) => [w.name, w.best?.machine, w.best?.online])).toEqual([['team', null, false]]);
  });
});
