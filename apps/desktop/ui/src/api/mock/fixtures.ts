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
  RemovedMachineView,
  SessionInfo,
  Task,
  TranscriptItem,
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

/** The peer features a machine of smurg 0.9.5 names in its hello (`smurg_proto::peer::FEATURES`). */
export const PEER_FEATURES = ['task_to_agent', 'agents', 'transcript', 'close_session', 'leave'] as const;

const viewerAsk: Grant = { role: 'viewer', mail: 'ask' };
/** The machine's built-in default grant for members without a grant of their own (`Grant::MEMBER_DEFAULT`). */
export const MEMBER_DEFAULT: Grant = { role: 'agent', mail: 'allow' };
/** The machine's default grant after a damaged `grants.json` was set aside (`Grant::CLOSED`). */
export const CLOSED: Grant = { role: 'viewer', mail: 'ask' };

/** A computer the owner removed before the app started: the signed roster still refuses its key. */
export function removedMachines(): RemovedMachineView[] {
  return [{ machine_id: 'ffffffffffffffffffffffffffffffff', name: 'old-box', user_id: 'u_tomas', member_name: 'Tomás', email: 'tomas@example.com', removed_at: min(3 * 24 * 60) }];
}

export function members(): MemberView[] {
  return [
    {
      user_id: 'u_ian',
      name: 'Ian',
      email: 'ian@example.com',
      role: 'owner',
      you: true,
      grant: null,
      grant_is_default: false,
      machines: [
        { machine_id: M.ianLaptop, name: 'ian-laptop', online: true, this_machine: true, grants_for_you: null },
        {
          machine_id: M.ianDesktop,
          name: 'ian-desktop',
          online: false,
          this_machine: false,
          grants_for_you: { machine: M.ianDesktop, grant: { role: 'agent', mail: 'allow' }, own: true, conversations: true },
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
      grant_is_default: false,
      machines: [
        {
          machine_id: M.mei,
          name: 'mei-mbp',
          online: true,
          this_machine: false,
          grants_for_you: { machine: M.mei, grant: { role: 'agent', mail: 'allow' }, own: false, conversations: true },
          features: [...PEER_FEATURES],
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
      grant_is_default: false,
      machines: [
        {
          machine_id: M.ravi,
          name: 'ravi-linux',
          online: true,
          this_machine: false,
          grants_for_you: { machine: M.ravi, grant: viewerAsk, own: false, conversations: true },
          features: [...PEER_FEATURES],
        },
      ],
    },
    {
      user_id: 'u_sofia',
      name: 'Sofia',
      email: 'sofia@example.com',
      role: 'member',
      you: false,
      grant: MEMBER_DEFAULT,
      grant_is_default: true,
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

/** The demo's registered session on this machine (see `ownConversation`). */
export const OWN_SESSION = 's_1a00000000000004';
/** The demo's registered Antigravity on this machine (see `agyConversation`): it cannot be woken while idle. */
export const AGY_SESSION = 's_1a00000000000006';

const iso = (minutesAgo: number): string => new Date(min(minutesAgo)).toISOString();

/** What the registered session said and did so far (its conversation file, as `session.transcript` reads it). */
export function ownConversation(): TranscriptItem[] {
  return [
    { kind: 'user', text: 'The cart test fails about one run in five. Find out why and fix it.', time: iso(17) },
    { kind: 'assistant', text: 'I will run the test a few times and look at what differs between the runs.', time: iso(17) },
    { kind: 'tool_use', tool: 'Bash', text: 'for i in 1 2 3 4 5; do pnpm test cart -- --run; done', time: iso(16) },
    {
      kind: 'tool_result',
      text: '✓ adds an item (4 ms)\n✓ removes an item (2 ms)\n✗ totals in JPY (11 ms)\n  Expected: "¥1,200"\n  Received: "¥1,200.00"',
      error: true,
      time: iso(16),
    },
    { kind: 'tool_use', tool: 'Read', text: 'src/cart/total.ts', time: iso(15) },
    { kind: 'tool_result', text: "export function total(items: Item[], currency: string): string {\n  const sum = items.reduce((n, i) => n + i.price, 0);\n  return format(sum, currency);\n}", time: iso(15), cut: true },
    {
      kind: 'assistant',
      text: 'The failing runs share one thing: the currency comes from a cache that another test fills.\n\nWhen that test runs first, the cart is formatted with the cached EUR settings, so JPY gets two decimals. I will give the cart test its own currency settings.',
      time: iso(14),
    },
    { kind: 'tool_use', tool: 'Edit', text: 'src/cart/total.test.ts', time: iso(13) },
    { kind: 'tool_result', text: 'Updated src/cart/total.test.ts with 6 additions and 1 removal', time: iso(13) },
    { kind: 'assistant', text: 'Fixed: the test resets the currency cache before it runs. Ten runs in a row pass now.', time: iso(12) },
  ];
}

/** What the registered Antigravity said and did so far. */
export function agyConversation(): TranscriptItem[] {
  return [
    { kind: 'user', text: 'Draft the release notes for the refund flow from the merged pull requests.', time: iso(9) },
    { kind: 'tool_use', tool: 'run_command', text: 'git log --oneline main~12..main', time: iso(9) },
    { kind: 'tool_result', text: 'a1b2c3d Refunds: partial refunds\nd4e5f6a Refunds: email the receipt\n0a1b2c3 Cart: JPY without decimals', time: iso(9) },
    { kind: 'assistant', text: 'Drafted docs/release-notes.md with three entries. Tell me if the receipt email should be mentioned first.', time: iso(8) },
  ];
}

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
      // A Claude Code Ian started in a terminal of his own; it registered itself (no terminal in smurg).
      session(OWN_SESSION, M.ianLaptop, 'flaky-test', { external: true, title: 'Fix the flaky cart test', created_at: min(18), cols: 0, rows: 0 }),
      // A Codex smurg started, and an Antigravity Ian started himself (registered: no terminal in smurg).
      session('s_1a00000000000005', M.ianLaptop, 'codex-1', { agent: 'codex', title: 'Speed up the product search', created_at: min(12) }),
      session(AGY_SESSION, M.ianLaptop, 'release-notes', { agent: 'antigravity', external: true, created_at: min(10), cols: 0, rows: 0 }),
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

const EMAILS: Record<string, string> = { Ian: 'ian@example.com', Mei: 'mei@example.com', Ravi: 'ravi@example.com', Sofia: 'sofia@example.com' };

const view = (mail: MailView['mail'], from_member: string, extra: Partial<MailView> = {}): MailView => ({
  mail,
  from_member,
  from_email: EMAILS[from_member] ?? '',
  from_own: from_member === ME.name,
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
    view(
      {
        id: 'm_0000000000000007',
        workspace: ws,
        from: 'ravi-linux/infra',
        from_user: 'u_ravi',
        to: 'ian-laptop/api',
        kind: 'question',
        subject: 'Connection pool settings for the API',
        body: LONG_BODY,
        reply_to: null,
        thread: null,
        task: null,
        created_at: min(4),
      },
      'Ravi',
      { held: true, read: false },
    ),
    view(
      {
        id: 'm_0000000000000008',
        workspace: ws,
        from: 'ian-laptop',
        from_user: 'u_ian',
        to: 'ian-laptop/api',
        kind: 'escalation',
        subject: 'Not delivered: Retry budget for the webhook worker',
        body: 'smurg could not deliver your mail m_00000000000000c1 to sofia-air/webhooks on sofia-air: the owner of sofia-air has not answered your earlier held messages and tasks yet (16 waiting, at most 16 and 1 MiB): this one was refused, wait until they answer. It will not be sent again.',
        reply_to: null,
        thread: null,
        task: null,
        created_at: min(12),
      },
      'Ian',
      { read: false },
    ),
    view(
      {
        // Sent from here to a teammate whose person has not allowed it yet: held in Mei's inbox.
        id: 'm_000000000000000b',
        workspace: ws,
        from: 'ian-laptop/api',
        from_user: 'u_ian',
        to: 'mei-mbp/docs',
        kind: 'question',
        subject: 'Where do the refund docs go?',
        body: 'Should the refund flow get its own page in docs/, or a section in the README?',
        reply_to: null,
        thread: null,
        task: null,
        created_at: min(3),
      },
      'Ian',
      { held: true, read: false },
    ),
  ];
}

/** A body longer than the inbox preview (2 KiB): the item says `truncated`, and `inbox.show` gives it whole. */
export const LONG_BODY = [
  'Before the load test on Thursday I would like to agree on the pool settings. What I measured on staging:',
  ...Array.from({ length: 40 }, (_, i) => `- run ${i + 1}: ${20 + (i % 7) * 5} connections, p95 ${110 + ((i * 37) % 90)} ms, ${i % 9 === 0 ? 'two timeouts' : 'no errors'}`),
  'My proposal: max 40 connections, idle timeout 30 s, and a statement timeout of 5 s for the checkout queries. Does the API agree?',
].join('\n');

/** The inbox preview cut: at most 2 KiB of a body or spec (DESIGN.md section 11). */
export function preview(text: string): { text: string; cut: boolean } {
  const bytes = new TextEncoder().encode(text);
  if (bytes.length <= 2048) return { text, cut: false };
  return { text: new TextDecoder().decode(bytes.slice(0, 2048)).replace(/\uFFFD+$/, ''), cut: true };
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
          depth: 1,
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
    {
      id: 'i_0000000000000006',
      workspace: ws,
      created_at: min(1),
      item: {
        kind: 'machine_join',
        user_id: 'u_mei',
        name: 'Mei',
        email: 'mei@example.com',
        machine_id: '7d3a91c04be25f68a0c1d2e3f4a5b6c7',
        machine_name: 'mei-desktop',
        key_fingerprint: '7d3a91c04be25f68',
        via: 'invite 3f9c2a71…',
      },
    },
    {
      id: 'i_0000000000000007',
      workspace: ws,
      created_at: min(30),
      item: { kind: 'problem', message: 'The relay refused to register this workspace: 403 the account has claimed 50 workspace ids. Teammates cannot reach this computer until it is registered.' },
    },
    { id: 'i_0000000000000008', workspace: ws, created_at: min(4), item: { kind: 'held_mail', mail: byId('m_0000000000000007').mail, from_member: 'Ravi' } },
    {
      id: 'i_0000000000000009',
      workspace: ws,
      created_at: min(15),
      item: {
        kind: 'orphan_result',
        mail: {
          id: 'm_0000000000000009',
          workspace: ws,
          from: 'mei-mbp/checkout',
          from_user: 'u_mei',
          to: 'ian-laptop/api-old',
          kind: 'question',
          subject: 'Which branch has the refund fix?',
          body: 'I want to test the refund flow against your fix. Is it on smurg/refunds or already on main?',
          reply_to: null,
          thread: null,
          task: null,
          created_at: min(16),
        },
      },
    },
    {
      // review read Mei's question and ended its turn without a reply (it may be asking Ian in its terminal).
      id: 'i_000000000000000a',
      workspace: ws,
      created_at: min(6),
      item: {
        kind: 'unanswered_question',
        session: waiting,
        from_member: 'Mei',
        mail: {
          id: 'm_000000000000000a',
          workspace: ws,
          from: 'mei-mbp/checkout',
          from_user: 'u_mei',
          to: 'ian-laptop/review',
          kind: 'question',
          subject: 'Is the refund flow ready for my tests?',
          body: 'I would like to run the currency tests against your refund changes. Can I start now?',
          reply_to: null,
          thread: null,
          task: null,
          created_at: min(7),
        },
      },
    },
  ];
}

/** An item as `inbox.list` shows it: bodies and specs cut to the preview, `truncated` when anything was cut. */
export function previewItem(item: InboxItem): InboxItem {
  const k = item.item;
  if (k.kind === 'held_mail' || k.kind === 'person_mail' || k.kind === 'orphan_result' || k.kind === 'unanswered_question') {
    const p = preview(k.mail.body);
    return p.cut ? { ...item, truncated: true, item: { ...k, mail: { ...k.mail, body: p.text } } } : item;
  }
  if (k.kind === 'held_task') {
    const p = preview(k.task.spec);
    return p.cut ? { ...item, truncated: true, item: { ...k, task: { ...k.task, spec: p.text } } } : item;
  }
  return item;
}

/** A second workspace whose roster file is damaged (dev:mock): listed, never usable, nothing deleted. */
export const DAMAGED_WORKSPACE: WorkspaceInfo = {
  id: 'ws_T2xkUHJvdG90eXBlRGVtbzE',
  name: 'old-prototype',
  folder: '/home/ian/src/old-prototype',
  owner: true,
  roster_version: 3,
  online: false,
  damaged: 'roster.bin: the signature does not verify against the workspace key',
  problems: [],
};

/** What the demo's workspace reports (dev:mock): a damaged file that was set aside. */
export const DEMO_PROBLEMS: string[] = [
  'grants.json was damaged and set aside as grants.json.damaged-1764460800000: every member is viewer with mail: ask on this machine until you open it again (smurg grant --default --mail allow); the grants you had set for single members are in the set-aside file and are not applied, so after opening it, set again those that should ask (smurg grant <member> --mail ask)',
];

/** What the daemon reports for the machine while a damaged `grants.json` keeps its default closed. */
export const DEMO_MACHINE_PROBLEMS: string[] = [
  'a grants.json was damaged: every member without a grant of their own is viewer with mail: ask on this machine until you open it again (smurg grant --default --mail allow)',
];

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
