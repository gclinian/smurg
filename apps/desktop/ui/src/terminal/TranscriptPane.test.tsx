// A registered session in a pane: on its own computer the conversation and a field for the next prompt (no terminal),
// elsewhere a line that says what to do.
import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { MachineId, SessionInfo } from '../api/generated/index.ts';
import { PROMPT_MAX_BYTES } from '../api/generated/limits.ts';
import { AGY_SESSION, M, OWN_SESSION } from '../api/mock/fixtures.ts';
import { MockTransport } from '../api/mock/mock-transport.ts';
import { notices } from '../state/notices.ts';
import { withApp } from '../testing/render.tsx';
import { TerminalPane } from './TerminalPane.tsx';
import { shellWord } from './TranscriptPane.tsx';

afterEach(() => {
  vi.unstubAllGlobals();
});

/** The pane of a session, alone on screen and focused. */
async function openPane(mock: MockTransport, machine: MachineId, session: string) {
  const app = await withApp(mock);
  if (machine !== M.ianLaptop) await app.services.model.refreshSessions(machine);
  app.renderApp(<TerminalPane pane={{ machine, session }} index={0} focused count={1} onFocus={() => {}} onClose={() => {}} />);
  return app;
}

const transcriptRequests = (mock: MockTransport) => mock.log.filter((l) => l.op === 'session.transcript').map((l) => (l.params as { after?: unknown }).after ?? null);
const field = (): HTMLTextAreaElement => screen.getByRole('textbox', { name: /Next prompt for/ }) as HTMLTextAreaElement;
const own = (mock: MockTransport): SessionInfo => mock.sessions[M.ianLaptop]?.find((s) => s.id === OWN_SESSION) as SessionInfo;

describe('a registered session on this computer', () => {
  it('shows its conversation instead of a terminal, and says what this view is', async () => {
    const mock = new MockTransport();
    await openPane(mock, M.ianLaptop, OWN_SESSION);
    const feed = screen.getByRole('log', { name: /Conversation of ian-laptop\/flaky-test/ });
    await within(feed).findByText(/The cart test fails about one run in five/);
    expect(within(feed).getByText('Bash')).toBeTruthy();
    // A tool's result is folded away; an error is marked.
    expect(within(feed).getAllByText('Error')[0]?.closest('details')?.open).toBe(false);
    expect(within(feed).getAllByText('…cut').length).toBeGreaterThan(0);
    expect(screen.getByText(/read from its conversation record/)).toBeTruthy();
    expect(document.querySelector('.xterm')).toBeNull();
    expect(mock.log.some((l) => l.op === 'session.attach')).toBe(false);
  });

  it('asks again with the cursor of its last answer (here when the status changes)', async () => {
    const mock = new MockTransport();
    await openPane(mock, M.ianLaptop, OWN_SESSION);
    await waitFor(() => expect(transcriptRequests(mock)).toEqual([null]));
    await screen.findByText(/Ten runs in a row pass now/);
    act(() => mock.setStatus(own(mock), 'working'));
    await waitFor(() => expect(transcriptRequests(mock)).toEqual([null, { conversation: 'c_1', offset: 10 }]));
  });

  it('says when smurg does not know the conversation file yet', async () => {
    const mock = new MockTransport();
    mock.conversationOf(OWN_SESSION).lines = null;
    await openPane(mock, M.ianLaptop, OWN_SESSION);
    expect(await screen.findByText(/smurg learns where this conversation is kept/)).toBeTruthy();
  });

  it('Enter sends the prompt and shows it from the app at once; Shift+Enter makes a new line', async () => {
    const user = userEvent.setup();
    const mock = new MockTransport();
    await openPane(mock, M.ianLaptop, OWN_SESSION);
    await screen.findByText(/Ten runs in a row pass now/);
    await user.click(field());
    await user.keyboard('Run it once more{Shift>}{Enter}{/Shift}and push');
    expect(field().value).toBe('Run it once more\nand push');
    expect(mock.log.some((l) => l.op === 'session.prompt')).toBe(false);
    await user.keyboard('{Enter}');
    await waitFor(() => expect(mock.log.filter((l) => l.op === 'session.prompt').map((l) => l.params)).toEqual([{ session: OWN_SESSION, text: 'Run it once more\nand push' }]));
    await waitFor(() => expect(field().value).toBe(''));
    const card = (await screen.findByText('From the smurg app')).closest('.tr-app') as HTMLElement;
    expect(within(card).getByText(/Run it once more/)).toBeTruthy();
    expect(within(card).getByText('Waits to be handed over')).toBeTruthy();
  });

  it('sends nothing while an input method composes', async () => {
    const mock = new MockTransport();
    await openPane(mock, M.ianLaptop, OWN_SESSION);
    fireEvent.change(field(), { target: { value: '測試' } });
    fireEvent.keyDown(field(), { key: 'Enter', isComposing: true });
    fireEvent.keyDown(field(), { key: 'Enter', keyCode: 229 });
    await new Promise((r) => setTimeout(r, 10));
    expect(mock.log.some((l) => l.op === 'session.prompt')).toBe(false);
    expect(field().value).toBe('測試');
  });

  it('refuses a prompt over the byte limit with a short message', async () => {
    const mock = new MockTransport();
    await openPane(mock, M.ianLaptop, OWN_SESSION);
    fireEvent.change(field(), { target: { value: '測'.repeat(Math.floor(PROMPT_MAX_BYTES / 3) + 1) } });
    expect(screen.getByRole('alert').textContent).toMatch(/^Too long: /);
    expect((screen.getByRole('button', { name: 'Send' }) as HTMLButtonElement).disabled).toBe(true);
    fireEvent.keyDown(field(), { key: 'Enter' });
    await new Promise((r) => setTimeout(r, 10));
    expect(mock.log.some((l) => l.op === 'session.prompt')).toBe(false);
  });

  it('keeps the text and says why when the prompt is refused', async () => {
    const user = userEvent.setup();
    const mock = new MockTransport();
    const c = mock.conversationOf(OWN_SESSION);
    for (let i = 0; i < 8; i++) c.prompts.push({ id: c.nextPrompt++, text: `p${i}`, at_ms: Date.now() });
    await openPane(mock, M.ianLaptop, OWN_SESSION);
    await user.click(field());
    await user.keyboard('one more{Enter}');
    await waitFor(() => expect(notices.get().map((n) => [n.tone, n.text])).toEqual([['error', expect.stringMatching(/^The prompt was not sent: 8 prompts wait/)]]));
    expect(field().value).toBe('one more');
  });

  it('takes back a prompt that waits; one handed over shows when', async () => {
    const user = userEvent.setup();
    const mock = new MockTransport();
    const c = mock.conversationOf(OWN_SESSION);
    c.prompts.push({ id: c.nextPrompt++, text: 'first', at_ms: Date.now() }, { id: c.nextPrompt++, text: 'second', at_ms: Date.now() + 1 });
    await openPane(mock, M.ianLaptop, OWN_SESSION);
    const second = (await screen.findByText('second')).closest('.tr-app') as HTMLElement;
    await user.click(within(second).getByRole('button', { name: 'Take back' }));
    await waitFor(() => expect(screen.queryByText('second')).toBeNull());
    expect(mock.log.filter((l) => l.op === 'session.prompt.drop').map((l) => l.params)).toEqual([{ session: OWN_SESSION, id: 2 }]);
    mock.deliverPrompts(OWN_SESSION);
    act(() => mock.setStatus(own(mock), 'working'));
    const first = (await screen.findByText('first')).closest('.tr-app') as HTMLElement;
    await waitFor(() => expect(within(first).getByText(/^Handed over /)).toBeTruthy());
    expect(within(first).queryByRole('button', { name: 'Take back' })).toBeNull();
    expect(await screen.findByText(/\(mock\) On it: first/)).toBeTruthy();
  });

  it('says why a waiting prompt is not taken yet: it works, it waits in its terminal, no hook listens', async () => {
    const mock = new MockTransport();
    const c = mock.conversationOf(OWN_SESSION);
    c.prompts.push({ id: c.nextPrompt++, text: 'later', at_ms: Date.now() });
    c.listens = false;
    await openPane(mock, M.ianLaptop, OWN_SESSION);
    expect(await screen.findByText(/No smurg hook of this Claude Code is waiting/)).toBeTruthy();
    act(() => mock.setStatus(own(mock), 'working'));
    expect(await screen.findByText(/it gets your prompt when its turn ends/)).toBeTruthy();
    act(() => mock.setStatus(own(mock), 'waiting'));
    expect(await screen.findByText(/waits for an answer in its own terminal first/)).toBeTruthy();
  });

  it('a registered Antigravity: names its agent, and says that it takes a prompt only when its next turn ends', async () => {
    const user = userEvent.setup();
    const mock = new MockTransport();
    const agy = mock.sessions[M.ianLaptop]?.find((s) => s.id === AGY_SESSION) as SessionInfo;
    await openPane(mock, M.ianLaptop, AGY_SESSION);
    const feed = screen.getByRole('log', { name: /Conversation of ian-laptop\/release-notes/ });
    await within(feed).findByText(/Drafted docs\/release-notes.md/);
    expect(within(feed).getAllByText('Antigravity').length).toBeGreaterThan(0);
    expect(screen.getByText(/^What this Antigravity says and does/)).toBeTruthy();
    await user.type(field(), 'mention the receipt email first{Enter}');
    // No hook of it waits (`listens` false), as for any registered Antigravity: that is not a missing plugin.
    expect(await screen.findByText(/Antigravity cannot be woken while it is idle: it gets your prompt when its next turn ends/)).toBeTruthy();
    expect(screen.queryByText(/No smurg hook/)).toBeNull();
    act(() => mock.setStatus(agy, 'working'));
    expect(await screen.findByText(/it gets your prompt when its turn ends/)).toBeTruthy();
    expect(screen.queryByText(/cannot be woken/)).toBeNull();
  });

  it('a registered Codex whose hook does not listen: the note names Codex', async () => {
    const mock = new MockTransport();
    const codex = { ...own(mock), id: 's_1a0000000000000c', name: 'own-codex', agent: 'codex' as const };
    mock.sessions[M.ianLaptop]?.push(codex);
    const c = mock.conversationOf(codex.id);
    c.prompts.push({ id: c.nextPrompt++, text: 'later', at_ms: Date.now() });
    c.listens = false;
    await openPane(mock, M.ianLaptop, codex.id);
    expect(await screen.findByText(/No smurg hook of this Codex is waiting/)).toBeTruthy();
  });

  it('cannot send to one that has ended', async () => {
    const mock = new MockTransport();
    own(mock).status = 'exited';
    await openPane(mock, M.ianLaptop, OWN_SESSION);
    expect(field().disabled).toBe(true);
    expect(screen.getByText(/This Claude Code has ended/)).toBeTruthy();
  });
});

/** A registered session of `machine`, with a short conversation, and that machine's view of this person. */
function remoteSession(mock: MockTransport, machine: MachineId, id: string, view?: { conversations?: boolean | undefined; role?: 'viewer' | 'editor' | 'agent' }): string {
  mock.sessions[machine] = [{ ...own(mock), id, machine, name: 'own-run' }];
  const c = mock.conversationOf(id);
  c.lines = [{ kind: 'user', text: 'Look at the login form' }, { kind: 'assistant', text: 'The form posts twice.' }];
  const entry = mock.roster.flatMap((m) => m.machines).find((x) => x.machine_id === machine);
  if (entry?.grants_for_you && view) {
    if ('conversations' in view) entry.grants_for_you.conversations = view.conversations;
    if (view.role) entry.grants_for_you.grant = { ...entry.grants_for_you.grant, role: view.role };
  }
  return id;
}

describe('a registered session on another computer that serves its conversation', () => {
  it('a teammate with the agent role there: reads it and writes prompts, asked through that computer', async () => {
    const user = userEvent.setup();
    const mock = new MockTransport();
    const id = remoteSession(mock, M.mei, 's_2b00000000000009');
    await openPane(mock, M.mei, id);
    const feed = screen.getByRole('log', { name: /Conversation of mei-mbp\/own-run/ });
    await within(feed).findByText('The form posts twice.');
    expect(mock.log.find((l) => l.op === 'session.transcript')?.params).toMatchObject({ session: id, machine: M.mei, workspace: expect.any(String) });
    expect(screen.getByText(/What this Claude Code of Mei says and does, read from its conversation record on mei-mbp/)).toBeTruthy();
    expect(field().disabled).toBe(false);
    await user.click(field());
    await user.keyboard('Check the submit handler{Enter}');
    await waitFor(() => expect(mock.log.filter((l) => l.op === 'session.prompt').map((l) => l.params)).toEqual([{ session: id, text: 'Check the submit handler', machine: M.mei, workspace: expect.any(String) }]));
    // Written by this person: no name on it, and they can take it back.
    const card = (await screen.findByText('Check the submit handler')).closest('.tr-app') as HTMLElement;
    expect(within(card).getByText('From the smurg app')).toBeTruthy();
    expect((within(card).getByRole('button', { name: 'Take back' }) as HTMLButtonElement).disabled).toBe(false);
  });

  it('names who wrote a prompt when it was not this person; only the writer or the owner takes one back', async () => {
    const mock = new MockTransport();
    const id = remoteSession(mock, M.mei, 's_2b0000000000000a');
    const c = mock.conversationOf(id);
    c.prompts.push({ id: c.nextPrompt++, text: 'from the owner', at_ms: Date.now() }, { id: c.nextPrompt++, text: 'from Ravi', at_ms: Date.now() + 1, from: { user_id: 'u_ravi', name: 'Ravi' } });
    await openPane(mock, M.mei, id);
    const owner = (await screen.findByText('from the owner')).closest('.tr-app') as HTMLElement;
    expect(within(owner).getByText('Mei, in the smurg app')).toBeTruthy();
    expect((within(owner).getByRole('button', { name: 'Take back' }) as HTMLButtonElement).disabled).toBe(true);
    const ravi = screen.getByText('from Ravi').closest('.tr-app') as HTMLElement;
    expect(within(ravi).getByText('Ravi, in the smurg app')).toBeTruthy();
    expect((within(ravi).getByRole('button', { name: 'Take back' }) as HTMLButtonElement).disabled).toBe(true);
  });

  it('on this computer, a member’s prompt carries their name and the owner can take it back', async () => {
    const mock = new MockTransport();
    const c = mock.conversationOf(OWN_SESSION);
    c.prompts.push({ id: c.nextPrompt++, text: 'from Mei', at_ms: Date.now(), from: { user_id: 'u_mei', name: 'Mei' } });
    await openPane(mock, M.ianLaptop, OWN_SESSION);
    const card = (await screen.findByText('from Mei')).closest('.tr-app') as HTMLElement;
    expect(within(card).getByText('Mei, in the smurg app')).toBeTruthy();
    expect((within(card).getByRole('button', { name: 'Take back' }) as HTMLButtonElement).disabled).toBe(false);
  });

  it('a viewer there reads it; the field is off and says who can allow it and how', async () => {
    const mock = new MockTransport();
    const id = remoteSession(mock, M.ravi, 's_3c00000000000001');
    await openPane(mock, M.ravi, id);
    await screen.findByText('The form posts twice.');
    expect(field().disabled).toBe(true);
    expect(screen.getByText('Only members with the agent role on ravi-linux can write to it. Ravi can allow it with: smurg grant Ian --role agent')).toBeTruthy();
  });

  it('another computer of this person: reads and writes like here', async () => {
    const mock = new MockTransport();
    mock.setMachineOnline(M.ianDesktop, true);
    const id = remoteSession(mock, M.ianDesktop, 's_4d00000000000001');
    await openPane(mock, M.ianDesktop, id);
    await screen.findByText('The form posts twice.');
    expect(field().disabled).toBe(false);
    expect(screen.getByText(/read from its conversation record\. What you write here is handed to it as your next prompt/)).toBeTruthy();
  });
});

describe('where its conversation cannot be shown', () => {
  // xterm.js asks for matchMedia (device pixel ratio), which jsdom lacks.
  const stubMatchMedia = (): void => {
    vi.stubGlobal('matchMedia', (query: string) => ({ matches: false, media: query, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} }));
  };

  it('on this computer with an older smurg: says to update smurg here', async () => {
    stubMatchMedia();
    const mock = new MockTransport({ api2: true });
    await openPane(mock, M.ianLaptop, OWN_SESSION);
    const note = await screen.findByText(/started this Claude Code in a terminal of their own/);
    expect(note.textContent).toMatch(/Update smurg on this computer to read and write to it here\.$/);
    expect(screen.queryByRole('log')).toBeNull();
    expect(mock.log.some((l) => l.op === 'session.transcript')).toBe(false);
  });

  it('on another computer of the same person with an older smurg: says to open that computer', async () => {
    stubMatchMedia();
    const mock = new MockTransport();
    mock.setMachineOnline(M.ianDesktop, true);
    const id = remoteSession(mock, M.ianDesktop, 's_4d00000000000001', { conversations: undefined });
    await openPane(mock, M.ianDesktop, id);
    expect(await screen.findByText(/runs on ian-desktop, another computer of yours.*open ian-desktop in the computer picker/)).toBeTruthy();
    expect(screen.queryByRole('log')).toBeNull();
  });

  it('a teammate’s computer with an older smurg: says that smurg must be updated there, and asks nothing', async () => {
    stubMatchMedia();
    const mock = new MockTransport();
    const id = remoteSession(mock, M.mei, 's_2b00000000000009', { conversations: undefined });
    await openPane(mock, M.mei, id);
    const note = await screen.findByText(/^Mei started this Claude Code in a terminal of their own/);
    expect(note.textContent).toMatch(/mei-mbp runs an older smurg .* smurg must be updated there\.$/);
    expect(mock.log.some((l) => l.op === 'session.transcript')).toBe(false);
  });

  it('a teammate who does not share conversations: names the setting, and asks nothing', async () => {
    stubMatchMedia();
    const mock = new MockTransport();
    const id = remoteSession(mock, M.mei, 's_2b00000000000009', { conversations: false });
    await openPane(mock, M.mei, id);
    const note = await screen.findByText(/^Mei started this Claude Code in a terminal of their own/);
    expect(note.textContent).toMatch(/the setting share_conversations is off there/);
    expect(mock.log.some((l) => l.op === 'session.transcript')).toBe(false);
  });

  it('a teammate’s, while this computer runs smurg 0.9.2: says to update smurg here', async () => {
    stubMatchMedia();
    const mock = new MockTransport({ api4: true });
    const id = remoteSession(mock, M.mei, 's_2b00000000000009');
    await openPane(mock, M.mei, id);
    const note = await screen.findByText(/^Mei started this Claude Code in a terminal of their own/);
    expect(note.textContent).toMatch(/Update smurg on this computer/);
  });
});

describe('a member name in a suggested command', () => {
  it('goes in only as one harmless word', () => {
    expect(shellWord('Bo')).toBe('Bo');
    expect(shellWord('王小明')).toBe('王小明');
    expect(shellWord('Bo Lee')).toBe('"Bo Lee"');
    for (const bad of ['Bo; rm -rf ~', '$(id)', 'Bo"x', 'a`b`', '-reset', 'Bo\tLee', '', '  ', 'a|b', 'a&b', 'a>b']) {
      expect(shellWord(bad), bad).toBe('<member>');
    }
  });
});
