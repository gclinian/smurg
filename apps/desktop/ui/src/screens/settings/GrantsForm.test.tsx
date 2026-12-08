import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it } from 'vitest';
import { MockTransport } from '../../api/mock/mock-transport.ts';
import { setLocale } from '../../i18n/i18n.ts';
import { notices } from '../../state/notices.ts';
import { withApp } from '../../testing/render.tsx';
import { GrantsForm, grantChange } from './GrantsForm.tsx';

describe('grantChange', () => {
  it('sends only what changed', () => {
    expect(grantChange({ role: 'viewer', mail: 'ask' }, { role: 'viewer', mail: 'ask' })).toBeNull();
    expect(grantChange({ role: 'viewer', mail: 'ask' }, { role: 'agent', mail: 'ask' })).toEqual({ role: 'agent' });
    expect(grantChange({ role: 'viewer', mail: 'ask' }, { role: 'viewer', mail: 'allow' })).toEqual({ mail: 'allow' });
  });
});

describe('the grants form', () => {
  it('explains each choice in plain words and saves only the changed field', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    const ravi = services.model.roster.get().members.find((m) => m.name === 'Ravi')!;
    renderApp(<GrantsForm member={ravi} machineName="ian-laptop" />);
    const form = screen.getByRole('form', { name: 'Grant of Ravi on ian-laptop' });
    const roles = within(form).getByRole('group', { name: 'What Ravi may do here' });
    expect(within(roles).getByRole('radio', { name: /Viewer/ })).toHaveProperty('checked', true);
    expect(within(roles).getByText(/Ravi can see your sessions, watch your terminals/)).toBeTruthy();
    expect(within(roles).getByText(/Ravi can type into your terminals/)).toBeTruthy();
    const save = within(form).getByRole('button', { name: 'Save' });
    expect(save).toHaveProperty('disabled', true);

    await user.click(within(roles).getByRole('radio', { name: /Agent/ }));
    expect(within(form).getByText(/mail and tasks from Ravi are always delivered/)).toBeTruthy();
    expect(save).toHaveProperty('disabled', false);
    await user.click(save);
    await waitFor(() => expect(mock.log.some((l) => l.op === 'grant.set')).toBe(true));
    expect(mock.log.find((l) => l.op === 'grant.set')?.params).toEqual({ workspace: expect.any(String), member: 'u_ravi', role: 'agent' });
    expect(services.model.roster.get().members.find((m) => m.name === 'Ravi')?.grant).toEqual({ role: 'agent', mail: 'ask' });
  });

  it('changes the mail policy alone, and Undo puts the draft back', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    const ravi = services.model.roster.get().members.find((m) => m.name === 'Ravi')!;
    renderApp(<GrantsForm member={ravi} machineName="ian-laptop" />);
    const mail = screen.getByRole('group', { name: 'Mail from Ravi and their agents' });
    await user.click(within(mail).getByRole('radio', { name: /Let it through/ }));
    await user.click(screen.getByRole('button', { name: 'Undo changes' }));
    expect(within(mail).getByRole('radio', { name: /Ask me/ })).toHaveProperty('checked', true);
    await user.click(within(mail).getByRole('radio', { name: /Let it through/ }));
    await user.click(screen.getByRole('button', { name: 'Save' }));
    await waitFor(() => expect(mock.log.find((l) => l.op === 'grant.set')?.params).toEqual({ workspace: expect.any(String), member: 'u_ravi', mail: 'allow' }));
  });

  it('a member without a grant of their own shows the machine’s default, and saving makes it their own', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    const sofia = services.model.roster.get().members.find((m) => m.name === 'Sofia')!;
    renderApp(<GrantsForm member={sofia} machineName="ian-laptop" />);
    const mail = screen.getByRole('group', { name: 'Mail from Sofia and their agents' });
    expect(within(mail).getByRole('radio', { name: /Let it through/ })).toHaveProperty('checked', true);
    expect(within(mail).getByText('Mail and tasks from Sofia’s agents reach your agents directly and wake them.')).toBeTruthy();
    await user.click(screen.getByRole('radio', { name: /Editor/ }));
    await user.click(screen.getByRole('button', { name: 'Save' }));
    await waitFor(() => expect(mock.log.find((l) => l.op === 'grant.set')?.params).toEqual({ workspace: expect.any(String), member: 'u_sofia', role: 'editor' }));
    expect(services.model.roster.get().members.find((m) => m.name === 'Sofia')).toMatchObject({ grant: { role: 'editor', mail: 'allow' }, grant_is_default: false });
  });

  it('a member with a grant of their own can follow the default again', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    const ravi = services.model.roster.get().members.find((m) => m.name === 'Ravi')!;
    renderApp(<GrantsForm member={ravi} machineName="ian-laptop" />);
    expect(screen.queryByText(/Saving gives Ravi a grant of their own/)).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Follow the default' }));
    await waitFor(() => expect(mock.log.find((l) => l.op === 'grant.set')?.params).toEqual({ workspace: expect.any(String), member: 'u_ravi', reset: true }));
    await waitFor(() => expect(services.model.roster.get().members.find((m) => m.name === 'Ravi')).toMatchObject({ grant: { role: 'viewer', mail: 'allow' }, grant_is_default: true }));
    expect(notices.get().map((n) => n.text)).toContain('Ravi follows the default on ian-laptop again.');
  });

  it('a member who follows the default is told that saving gives them a grant of their own', async () => {
    const { renderApp, services } = await withApp();
    const sofia = services.model.roster.get().members.find((m) => m.name === 'Sofia')!;
    renderApp(<GrantsForm member={sofia} machineName="ian-laptop" />);
    expect(screen.getByText('Sofia follows the default of ian-laptop. Saving gives Sofia a grant of their own, which later changes of the default no longer reach.')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Follow the default' })).toBeNull();
  });

  it('says the same in Traditional Chinese', async () => {
    setLocale('zh-TW');
    try {
      const { renderApp, services } = await withApp();
      const members = services.model.roster.get().members;
      renderApp(
        <>
          <GrantsForm member={members.find((m) => m.name === 'Sofia')!} machineName="ian-laptop" />
          <GrantsForm member={members.find((m) => m.name === 'Ravi')!} machineName="ian-laptop" />
        </>,
      );
      expect(screen.getByText(/^Sofia ?目前套用 ian-laptop 的預設。儲存後 ?Sofia ?會有自己的權限，之後預設的變更就不會再套用到 ?Sofia。$/)).toBeTruthy();
      expect(screen.getByRole('button', { name: '改回套用預設' })).toBeTruthy();
    } finally {
      setLocale('en');
    }
  });

  it('a daemon of an older smurg has no default to follow', async () => {
    const { renderApp, services } = await withApp(new MockTransport({ older: true }));
    const ravi = services.model.roster.get().members.find((m) => m.name === 'Ravi')!;
    renderApp(<GrantsForm member={ravi} machineName="ian-laptop" older />);
    expect(screen.getByRole('form', { name: 'Grant of Ravi on ian-laptop' })).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Follow the default' })).toBeNull();
    expect(screen.queryByText(/follows the default/)).toBeNull();
  });
});
