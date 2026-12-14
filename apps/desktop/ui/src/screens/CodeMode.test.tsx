// Code mode with the shared editor over the mock daemon (Monaco replaced by a textarea stand-in): editing on this
// machine, read-only for a viewer, offline and back, binary and too-large files, tabs, and the file tree's actions.
import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { DAMAGED_WORKSPACE, M } from '../api/mock/fixtures.ts';
import { MockTransport } from '../api/mock/mock-transport.ts';
import { withApp } from '../testing/render.tsx';
import { CodeMode } from './CodeMode.tsx';

vi.mock('../editor/monaco-setup.ts', async () => ({ engine: (await import('../testing/fake-engine.ts')).fakeEngine }));

async function codeMode(machine: string | null = null, mock = new MockTransport()) {
  const app = await withApp(mock);
  if (machine) app.services.ui.set((s) => ({ ...s, codeMachine: machine }));
  app.renderApp(<CodeMode />);
  return app;
}

const tree = () => screen.getByRole('tree');

async function openFile(user: ReturnType<typeof userEvent.setup>, ...path: string[]): Promise<HTMLTextAreaElement> {
  for (const dir of path.slice(0, -1)) await user.click(await within(tree()).findByRole('button', { name: dir }));
  await user.click(await within(tree()).findByRole('button', { name: path.at(-1) as string }));
  const name = `Shared editor: ${path.join('/')}`;
  return (await screen.findByRole('textbox', { name })) as HTMLTextAreaElement;
}

describe('the shared editor in code mode', () => {
  it('edits a file of this machine: the change reaches the machine, the tab is dirty, then saved', async () => {
    const user = userEvent.setup();
    const { mock } = await codeMode();
    const editor = await openFile(user, 'src', 'currency.ts');
    await waitFor(() => expect(editor.readOnly).toBe(false));
    expect(editor.value).toBe(mock.files['src/currency.ts']);
    expect(editor.dataset['language']).toBe('typescript');
    fireEvent.input(editor, { target: { value: `// hi\n${editor.value}` } });
    await waitFor(() => expect(mock.docs.get(`${M.ianLaptop}|src/currency.ts`)?.host.text().startsWith('// hi\n')).toBe(true));
    expect(screen.getByRole('img', { name: 'Unsaved changes' })).toBeTruthy();
    expect(screen.getByRole('status').textContent).toBe('Saving…');
    // The machine writes the file a second after the last change.
    await waitFor(() => expect(mock.files['src/currency.ts']?.startsWith('// hi\n')).toBe(true), { timeout: 3000 });
    await waitFor(() => expect(screen.getByRole('status').textContent).toBe('Saved'), { timeout: 3000 });
    expect(screen.queryByRole('img', { name: 'Unsaved changes' })).toBeNull();
  });

  it('opens the files of a computer that has more than one workspace', async () => {
    const user = userEvent.setup();
    // The daemon refuses a request that names no workspace as soon as it has two (a damaged one counts).
    const two = new MockTransport();
    two.workspaces.push({ ...DAMAGED_WORKSPACE });
    const { mock } = await codeMode(null, two);
    const editor = await openFile(user, 'src', 'currency.ts');
    await waitFor(() => expect(editor.readOnly).toBe(false));
    expect(editor.value).toBe(mock.files['src/currency.ts']);
    const asked = mock.log.filter((l) => /^(files|worktree|doc)\./.test(l.op));
    expect(asked.length).toBeGreaterThan(2);
    expect(asked.filter((l) => (l.params as { workspace?: string }).workspace !== mock.workspaces[0]?.id)).toEqual([]);
  });

  it('is read-only for a viewer, and says whom to ask', async () => {
    const user = userEvent.setup();
    const { mock } = await codeMode(M.ravi);
    const editor = await openFile(user, 'README.md');
    await screen.findByText('You can read; ask Ravi for the editor role to edit.');
    // The editor gets the sentence after the page shows it (an effect later): wait for it.
    await waitFor(() => expect(editor.dataset['message']).toBe('You can read; ask Ravi for the editor role to edit.'));
    expect(editor.readOnly).toBe(true);
    expect(editor.value).toBe(mock.files['README.md']);
    // No file actions with the viewer role.
    expect(screen.queryByRole('button', { name: 'New file' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Rename README.md' })).toBeNull();
    expect(mock.log.map((l) => l.op)).not.toContain('doc.update');
  });

  it('can edit with the agent role on another member’s machine', async () => {
    const user = userEvent.setup();
    await codeMode(M.mei);
    const editor = await openFile(user, 'docs', 'notes.md');
    await waitFor(() => expect(editor.readOnly).toBe(false));
    expect(screen.queryByRole('note')).toBeNull();
  });

  it('becomes read-only when the machine goes offline, and catches up when it is back', async () => {
    const user = userEvent.setup();
    const { mock } = await codeMode(M.mei);
    const editor = await openFile(user, 'README.md');
    await waitFor(() => expect(editor.readOnly).toBe(false));
    act(() => mock.setMachineOnline(M.mei, false));
    await screen.findByText('This computer is offline. The file is read-only until it is back; then it catches up.');
    expect(editor.readOnly).toBe(true);
    const opens = mock.log.filter((l) => l.op === 'doc.open').length;
    act(() => mock.setMachineOnline(M.mei, true));
    await waitFor(() => expect(editor.readOnly).toBe(false));
    expect(mock.log.filter((l) => l.op === 'doc.open').length).toBe(opens + 1);
    expect(screen.queryByRole('note')).toBeNull();
  });

  it('resyncs after the daemon restarts', async () => {
    const user = userEvent.setup();
    const { mock } = await codeMode();
    const editor = await openFile(user, 'README.md');
    await waitFor(() => expect(editor.readOnly).toBe(false));
    act(() => mock.simulateRestart(20));
    await screen.findByText('Not connected to smurg. The file is read-only until the connection is back.');
    await waitFor(() => expect(mock.log.filter((l) => l.op === 'doc.open')).toHaveLength(2));
    // The restarted daemon loaded the file again with new ids: a fresh document, the text not doubled.
    await waitFor(() => expect((screen.getByRole('textbox', { name: 'Shared editor: README.md' }) as HTMLTextAreaElement).readOnly).toBe(false));
    const again = screen.getByRole('textbox', { name: 'Shared editor: README.md' }) as HTMLTextAreaElement;
    expect(again).not.toBe(editor);
    expect(again.value).toBe(mock.files['README.md']);
  });

  it('shows no editor for a binary or a too large file', async () => {
    const user = userEvent.setup();
    const { mock } = await codeMode();
    await user.click(await within(tree()).findByRole('button', { name: 'assets' }));
    await user.click(await within(tree()).findByRole('button', { name: 'logo.png' }));
    await screen.findByText('Not a text file');
    await user.click(await within(tree()).findByRole('button', { name: 'logs' }));
    await user.click(await within(tree()).findByRole('button', { name: 'build.log' }));
    await screen.findByText('Too large to show');
    expect(screen.queryByRole('textbox', { name: /^Shared editor/ })).toBeNull();
    expect(mock.log.map((l) => l.op)).not.toContain('doc.open');
  });

  it('shows who else is in the file', async () => {
    const user = userEvent.setup();
    const { mock } = await codeMode();
    const editor = await openFile(user, 'src', 'currency.ts');
    await waitFor(() => expect(editor.readOnly).toBe(false));
    act(() => {
      mock.addTeammate(M.ianLaptop, 'src/currency.ts', { id: 'u_mei', name: 'Mei', writable: true, line: 'x' });
    });
    const people = await screen.findByLabelText('Also in this file');
    await waitFor(() => expect(within(people).getByText('Mei')).toBeTruthy());
    // Her cursor gets a stylesheet rule with her name.
    expect(document.querySelector('style')?.textContent).toContain('"Mei"');
  });

  it('keeps a few files in tabs, and closes the open one with the keyboard', async () => {
    const user = userEvent.setup();
    await codeMode();
    await openFile(user, 'README.md');
    await openFile(user, 'package.json');
    const tabs = screen.getByRole('tablist', { name: 'Open files' });
    expect(within(tabs).getAllByRole('tab').map((t) => t.textContent)).toEqual(['README.md', 'package.json']);
    expect(within(tabs).getByRole('tab', { name: 'package.json' }).getAttribute('aria-selected')).toBe('true');
    fireEvent.keyDown(window, { code: 'KeyW', ctrlKey: true, shiftKey: true });
    await waitFor(() => expect(within(tabs).getAllByRole('tab').map((t) => t.textContent)).toEqual(['README.md']));
    await user.click(within(tabs).getByRole('button', { name: /^Close README\.md/ }));
    await screen.findByText('No file open');
  });
});

describe('the file tree’s actions', () => {
  it('creates a file and a folder where the person is', async () => {
    const user = userEvent.setup();
    const { mock } = await codeMode();
    await user.click(await within(tree()).findByRole('button', { name: 'src' }));
    await user.click(screen.getByRole('button', { name: 'New file' }));
    const dialog = await screen.findByRole('dialog', { name: 'New file in src' });
    const name = within(dialog).getByRole('textbox', { name: 'Name' });
    await user.type(name, 'a/b');
    await user.click(within(dialog).getByRole('button', { name: 'Create' }));
    expect(within(dialog).getByText('A name cannot contain / or \\.')).toBeTruthy();
    await user.clear(name);
    await user.type(name, 'money.ts{Enter}');
    await waitFor(() => expect(mock.files['src/money.ts']).toBe(''));
    await within(tree()).findByRole('button', { name: 'money.ts' });
    // The new file opens.
    await screen.findByRole('textbox', { name: 'Shared editor: src/money.ts' });

    await user.click(screen.getByRole('button', { name: 'New folder' }));
    const folder = await screen.findByRole('dialog', { name: 'New folder in src' });
    await user.type(within(folder).getByRole('textbox', { name: 'Name' }), 'util{Enter}');
    await waitFor(() => expect(mock.dirs.has('src/util')).toBe(true));
    await within(tree()).findByRole('button', { name: 'util' });
  });

  it('renames a file and its open tab follows', async () => {
    const user = userEvent.setup();
    const { mock } = await codeMode();
    await openFile(user, 'docs', 'notes.md');
    await user.click(within(tree()).getByRole('button', { name: 'Rename notes.md' }));
    const dialog = await screen.findByRole('dialog', { name: 'Rename notes.md' });
    const name = within(dialog).getByRole('textbox', { name: 'Name' });
    await user.clear(name);
    await user.type(name, 'decisions.md{Enter}');
    await waitFor(() => expect(mock.files['docs/decisions.md']).toBeDefined());
    expect(mock.log.find((l) => l.op === 'files.rename')?.params).toEqual({ workspace: mock.workspaces[0]?.id, from: { worktree: null, path: 'docs/notes.md' }, to: 'docs/decisions.md' });
    await within(tree()).findByRole('button', { name: 'decisions.md' });
    await screen.findByRole('tab', { name: 'decisions.md' });
    await screen.findByRole('textbox', { name: 'Shared editor: docs/decisions.md' });
  });

  it('deletes only after a confirmation, and the tab of the deleted file closes', async () => {
    const user = userEvent.setup();
    const { mock } = await codeMode();
    await openFile(user, 'README.md');
    await user.click(within(tree()).getByRole('button', { name: 'Delete README.md' }));
    let ask = await screen.findByRole('dialog', { name: 'Delete README.md?' });
    expect(ask.textContent).toContain('This cannot be undone.');
    await user.click(within(ask).getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(mock.files['README.md']).toBeDefined();
    await user.click(within(tree()).getByRole('button', { name: 'Delete README.md' }));
    ask = await screen.findByRole('dialog', { name: 'Delete README.md?' });
    await user.click(within(ask).getByRole('button', { name: 'Delete' }));
    await waitFor(() => expect(mock.files['README.md']).toBeUndefined());
    await waitFor(() => expect(within(tree()).queryByRole('button', { name: 'README.md' })).toBeNull());
    await screen.findByText('No file open');
  });

  it('refreshes when a files event names a changed folder', async () => {
    const user = userEvent.setup();
    const { mock } = await codeMode();
    await within(tree()).findByRole('button', { name: 'README.md' });
    await user.click(within(tree()).getByRole('button', { name: 'src' }));
    await act(async () => {
      await mock.request('files.create', { file: { path: 'src/late.ts' } });
    });
    await within(tree()).findByRole('button', { name: 'late.ts' });
  });
});
