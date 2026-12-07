import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it } from 'vitest';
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
});
