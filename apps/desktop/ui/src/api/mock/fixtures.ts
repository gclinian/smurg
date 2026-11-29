// The demo world of the mock daemon: one workspace, four members, five machines, sessions in every status, mail,
// tasks, inbox items of every kind, worktrees and a small file tree. Names and texts are made up.
import type {
  Account,
  FileEntry,
  Grant,
  InboxItem,
  MachineId,
  MailView,
  MemberView,
  SessionInfo,
  Task,
  WorkspaceInfo,
  WorktreeInfo,
} from '../generated/index.ts';

/** The demo's "now": times are relative to when the mock started. */
export const NOW = Date.now();
const min = (n: number): number => NOW - n * 60_000;

export const M = {
  ianLaptop: 'a1b2c3d4e5f60718293a4b5c6d7e8f90',
  ianDesktop: 'a1b2c3d4e5f60718293a4b5c6d7e8f91',
  mei: '0f1e2d3c4b5a69788796a5b4c3d2e1f0',
  ravi: 'c0ffee00c0ffee00c0ffee00c0ffee00',
  sofia: 'deadbeef00112233445566778899aabb',
} as const satisfies Record<string, MachineId>;

export const ME: Account = { user_id: 'u_ian', name: 'Ian', email: 'ian@example.com', relay: 'https://relay.smurg.ai' };

export const WORKSPACE: WorkspaceInfo = {
  id: 'ws_Q2hlY2tvdXRBcHBEZW1vMQ',
  name: 'checkout-app',
  folder: '/home/ian/src/checkout-app',
  owner: true,
  roster_version: 7,
  online: true,
};

const viewerAsk: Grant = { role: 'viewer', mail: 'ask' };

export function members(): MemberView[] {
  return [
    {
      user_id: 'u_ian',
      name: 'Ian',
      email: 'ian@example.com',
      role: 'owner',
      you: true,
      grant: null,
      machines: [
        { machine_id: M.ianLaptop, name: 'ian-laptop', online: true, this_machine: true, grants_for_you: null },
        {
          machine_id: M.ianDesktop,
          name: 'ian-desktop',
          online: false,
          this_machine: false,
          grants_for_you: { machine: M.ianDesktop, grant: { role: 'agent', mail: 'allow' }, own: true },
        },
      ],
    },
    {
      user_id: 'u_mei',
      name: 'Mei',
      email: 'mei@example.com',
      role: 'member',
      you: false,
      grant: { role: 'editor', mail: 'allow' },
      machines: [
        {
          machine_id: M.mei,
          name: 'mei-mbp',
          online: true,
          this_machine: false,
          grants_for_you: { machine: M.mei, grant: { role: 'agent', mail: 'allow' }, own: false },
        },
      ],
    },
    {
      user_id: 'u_ravi',
      name: 'Ravi',
      email: 'ravi@example.com',
      role: 'member',
      you: false,
      grant: viewerAsk,
      machines: [
        {
          machine_id: M.ravi,
          name: 'ravi-linux',
          online: true,
          this_machine: false,
          grants_for_you: { machine: M.ravi, grant: viewerAsk, own: false },
        },
      ],
    },
    {
      user_id: 'u_sofia',
      name: 'Sofia',
      email: 'sofia@example.com',
      role: 'member',
      you: false,
      grant: viewerAsk,
      machines: [{ machine_id: M.sofia, name: 'sofia-air', online: false, this_machine: false, grants_for_you: null }],
    },
  ];
}

const session = (id: string, machine: MachineId, name: string, rest: Partial<SessionInfo>): SessionInfo => ({
  id,
  name,
  machine,
  kind: 'claude',
  status: 'idle',
  title: null,
  folder: 'checkout-app',
  branch: 'main',
  created_at: min(90),
  cols: 80,
  rows: 24,
  ...rest,
});

export function sessions(): Record<MachineId, SessionInfo[]> {
  return {
    [M.ianLaptop]: [
      session('s_1a00000000000001', M.ianLaptop, 'api', { title: 'Payments API' }),
      session('s_1a00000000000002', M.ianLaptop, 'review', {
        status: 'waiting',
        folder: 'feature-pay',
        branch: 'smurg/feature-pay',
        title: 'Review the refund flow',
        created_at: min(40),
      }),
      session('s_1a00000000000003', M.ianLaptop, 'shell-1', { kind: 'shell', created_at: min(30) }),
    ],
    [M.mei]: [
      session('s_2b00000000000001', M.mei, 'checkout', { status: 'working', title: 'Currency tests', created_at: min(25) }),
      session('s_2b00000000000002', M.mei, 'docs', { created_at: min(70) }),
    ],
    [M.ravi]: [
      session('s_3c00000000000001', M.ravi, 'infra', { status: 'starting', created_at: min(1) }),
      session('s_3c00000000000002', M.ravi, 'old-migration', { status: 'exited', created_at: min(300) }),
    ],
  };
}

const view = (mail: MailView['mail'], from_member: string, extra: Partial<MailView> = {}): MailView => ({
  mail,
  from_member,
  read: true,
  held: false,
  reply_command: `smurg reply --id ${mail.id} --body-file <file>`,
  ...extra,
});

export function mail(): MailView[] {
  const ws = WORKSPACE.id;
  return [
    view(
      {
        id: 'm_0000000000000001',
        workspace: ws,
        from: 'mei-mbp/checkout',
        from_user: 'u_mei',
        to: 'ian-laptop/api',
        kind: 'question',
        subject: 'Currency format for JPY',
        body: 'The cart shows ¥1,200.00 for yen. Should amounts in JPY drop the decimals everywhere, or only on the receipt?',
        reply_to: null,
        thread: null,
        task: 't_00000000000000a1',
        created_at: min(22),
      },
      'Mei',
    ),
    view(
      {
        id: 'm_0000000000000002',
        workspace: ws,
        from: 'ian-laptop/api',
        from_user: 'u_ian',
        to: 'mei-mbp/checkout',
        kind: 'reply',
        subject: 'Re: Currency format for JPY',
        body: 'Everywhere. Use Intl.NumberFormat with the currency; it knows JPY has no minor unit. The API already sends integer yen.',
        reply_to: 'm_0000000000000001',
        thread: 'm_0000000000000001',
        task: 't_00000000000000a1',
        created_at: min(20),
      },
      'Ian',
    ),
    view(
      {
        id: 'm_0000000000000003',
        workspace: ws,
        from: 'ravi-linux/infra',
        from_user: 'u_ravi',
        to: 'ian-laptop/api',
        kind: 'status',
        subject: 'Staging database restarts at 11:00',
        body: 'Heads up: staging Postgres restarts at 11:00 for the minor upgrade. Expect two minutes of connection errors.',
        reply_to: null,
        thread: null,
        task: null,
        created_at: min(8),
      },
      'Ravi',
      { held: true, read: false },
    ),
    view(
      {
        id: 'm_0000000000000004',
        workspace: ws,
        from: 'mei-mbp/checkout',
        from_user: 'u_mei',
        to: '@Ian',
        kind: 'question',
        subject: 'OK to bump the payments SDK?',
        body: 'The currency tests need the 14.2 SDK (it fixes zero-decimal rounding). It changes the lockfile. OK to bump it in the feature-pay worktree?',
        reply_to: null,
        thread: null,
        task: null,
        created_at: min(5),
      },
      'Mei',
      { read: false },
    ),
    view(
      {
        id: 'm_0000000000000005',
        workspace: ws,
        from: 'ian-laptop/docs-old',
        from_user: 'u_ian',
        to: 'mei-mbp/docs',
        kind: 'result',
        subject: 'Result: Update the README',
        body: 'Done. The README now explains the refund flow and links to docs/notes.md.',
        reply_to: null,
        thread: null,
        task: 't_00000000000000a2',
        created_at: min(45),
      },
      'Ian',
    ),
  ];
}

export function tasks(): Task[] {
  const ws = WORKSPACE.id;
  return [
    {
      id: 't_00000000000000a1',
      workspace: ws,
      from: 'ian-laptop/api',
      from_user: 'u_ian',
      on_machine: M.mei,
      spec: 'Write tests for currency formatting in the cart (USD, EUR, JPY). Run them and report what fails.',
      worktree: 'current',
      title: 'Currency tests',
      state: 'running',
      session: 'mei-mbp/checkout',
      result: null,
      created_at: min(25),
      updated_at: min(24),
    },
    {
      id: 't_00000000000000a2',
      workspace: ws,
      from: 'mei-mbp/docs',
      from_user: 'u_mei',
      on_machine: M.ianLaptop,
      spec: 'Update the README so it explains the refund flow.',
      worktree: 'current',
      title: 'Update the README',
      state: 'done',
      session: 'ian-laptop/docs-old',
      result: { outcome: 'succeeded', body: 'Done. The README now explains the refund flow.', mail: 'm_0000000000000005' },
      created_at: min(80),
      updated_at: min(45),
    },
    {
      id: 't_00000000000000a3',
      workspace: ws,
      from: 'ravi-linux/infra',
      from_user: 'u_ravi',
      on_machine: M.ianLaptop,
      spec: 'Rotate the staging API keys in .env.staging and restart the API.',
      worktree: 'new:rotate-keys',
      title: 'Rotate staging keys',
      state: 'held',
      session: null,
      result: null,
      created_at: min(3),
      updated_at: min(3),
    },
    {
      id: 't_00000000000000a4',
      workspace: ws,
      from: 'ian-laptop/api',
      from_user: 'u_ian',
      on_machine: M.ravi,
      spec: 'Check why the nightly build of the worker takes 14 minutes.',
      worktree: 'current',
      title: 'Slow nightly build',
      state: 'lost',
      session: 'ravi-linux/old-migration',
      result: null,
      created_at: min(400),
      updated_at: min(300),
    },
  ];
}

export function inbox(all: MailView[], allTasks: Task[], allSessions: Record<MachineId, SessionInfo[]>): InboxItem[] {
  const ws = WORKSPACE.id;
  const byId = (id: string): MailView => all.find((m) => m.mail.id === id) as MailView;
  const held = allTasks.find((t) => t.id === 't_00000000000000a3') as Task;
  const waiting = (allSessions[M.ianLaptop] ?? []).find((s) => s.status === 'waiting') as SessionInfo;
  return [
    { id: 'i_0000000000000001', workspace: ws, created_at: min(8), item: { kind: 'held_mail', mail: byId('m_0000000000000003').mail, from_member: 'Ravi' } },
    {
      id: 'i_0000000000000002',
      workspace: ws,
      created_at: min(3),
      item: {
        kind: 'held_task',
        from_member: 'Ravi',
        task: {
          id: held.id,
          workspace: ws,
          from: held.from,
          from_user: held.from_user,
          title: held.title,
          spec: held.spec,
          worktree: held.worktree,
          created_at: held.created_at,
        },
      },
    },
    { id: 'i_0000000000000003', workspace: ws, created_at: min(5), item: { kind: 'person_mail', mail: byId('m_0000000000000004').mail, from_member: 'Mei' } },
    { id: 'i_0000000000000004', workspace: ws, created_at: min(2), item: { kind: 'waiting_session', session: waiting } },
    {
      id: 'i_0000000000000005',
      workspace: ws,
      created_at: min(300),
      item: {
        kind: 'orphan_result',
        mail: {
          id: 'm_0000000000000006',
          workspace: ws,
          from: 'ravi-linux/old-migration',
          from_user: 'u_ravi',
          to: 'ian-laptop/api-old',
          kind: 'escalation',
          subject: 'Task lost: Slow nightly build',
          body: 'The session working on this task ended without `smurg task done`.',
          reply_to: null,
          thread: null,
          task: 't_00000000000000a4',
          created_at: min(300),
        },
      },
    },
  ];
}

export function worktrees(): WorktreeInfo[] {
  return [
    { name: 'checkout-app', branch: 'main', dirty: false, main: true },
    { name: 'feature-pay', branch: 'smurg/feature-pay', dirty: true, main: false },
    { name: 'fix-rounding', branch: 'smurg/fix-rounding', dirty: false, main: false },
  ];
}

const FILE_TEXT: Record<string, string> = {
  'README.md': '# checkout-app\n\nThe cart, the checkout and the refund flow.\n\n## Refunds\n\nA refund is created from the order page and confirmed by the payments API.\nSee docs/notes.md.\n',
  'package.json': '{\n  "name": "checkout-app",\n  "private": true,\n  "scripts": {\n    "test": "vitest run"\n  }\n}\n',
  'src/index.ts': "export { formatAmount } from './currency';\nexport { Cart } from './components/Cart';\n",
  'src/currency.ts':
    "export function formatAmount(amount: number, currency: string, locale = 'en-US'): string {\n  return new Intl.NumberFormat(locale, { style: 'currency', currency }).format(amount);\n}\n",
  'src/components/Cart.tsx':
    "import { formatAmount } from '../currency';\n\nexport function Cart({ total, currency }: { total: number; currency: string }) {\n  return <p className=\"cart-total\">{formatAmount(total, currency)}</p>;\n}\n",
  'docs/notes.md': '# Notes\n\n- JPY has no minor unit.\n- Refunds over 500 EUR need a second approval.\n',
};

export function fileText(): Record<string, string> {
  return { ...FILE_TEXT };
}

/** Files that are not text (or too large for the editor): their bytes. */
export function fileBytes(): Record<string, Uint8Array> {
  return {
    'assets/logo.png': new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52]),
    'logs/build.log': new TextEncoder().encode('build ok\n'.repeat(140_000)),
  };
}

export function fileEntries(text: Record<string, string>, bytes: Record<string, Uint8Array> = {}, extraDirs: Iterable<string> = []): FileEntry[] {
  const dirs = new Set<string>(extraDirs);
  const entries: FileEntry[] = [];
  const add = (path: string, size: number): void => {
    const parts = path.split('/');
    for (let i = 1; i < parts.length; i++) dirs.add(parts.slice(0, i).join('/'));
    entries.push({ path, kind: 'file', size, modified: min(60) });
  };
  for (const [path, body] of Object.entries(text)) add(path, new TextEncoder().encode(body).length);
  for (const [path, data] of Object.entries(bytes)) add(path, data.length);
  for (const dir of [...dirs]) {
    const parts = dir.split('/');
    for (let i = 1; i < parts.length; i++) dirs.add(parts.slice(0, i).join('/'));
  }
  for (const dir of dirs) entries.push({ path: dir, kind: 'dir', size: 0, modified: min(60) });
  return entries.sort((a, b) => a.path.localeCompare(b.path));
}
