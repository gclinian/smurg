// @vitest-environment node
import { afterEach, describe, expect, it } from 'vitest';
import { setLocale } from '../i18n/i18n.ts';
import { explainError, explainText, refusalKey } from './refusals.ts';
import { TransportError } from './transport.ts';

afterEach(() => setLocale('en'));

describe('refusals in plain words', () => {
  it('knows the refusals the daemon gives, by code and message', () => {
    expect(refusalKey('too_large', 'the owner of a has not answered your earlier held messages and tasks yet (16 waiting, at most 16 and 1 MiB): this one was refused, wait until they answer')).toBe('refusal.heldCap');
    expect(refusalKey('unavailable', 'too many mails and tasks at once: slow down')).toBe('refusal.rateLimit');
    expect(refusalKey('forbidden', 'this path holds tool configuration: only the owner or a member with the agent role can change it')).toBe('refusal.toolConfig');
    expect(refusalKey('forbidden', 'this file is not shared with other machines (secrets: .env files, keys, tokens and credential files, the .ssh, .aws, .gnupg, .docker, .kube and .smurg folders)')).toBe('refusal.secret');
    expect(refusalKey('invalid_invite', 'the owner removed this machine; it joins again only after `smurg machine forgive`')).toBe('refusal.removedMachine');
    expect(refusalKey('conflict', 'the agent ian/api has exited')).toBe('refusal.agentGone');
    // a code that does not match is not explained
    expect(refusalKey('forbidden', 'too many mails and tasks at once: slow down')).toBeNull();
    expect(refusalKey('forbidden', 'typing there needs the agent role')).toBeNull();
  });

  it('shows the plain sentence, or the daemon message when it knows none', () => {
    expect(explainError(new TransportError('forbidden', 'this path holds tool configuration: x'))).toContain('only the owner or a member with the agent role can change it');
    expect(explainError(new TransportError('not_found', 'no such member'))).toBe('no such member');
    setLocale('zh-TW');
    expect(explainError(new TransportError('too_large', 'has not answered your earlier held messages'))).toContain('同一個人最多 16 件');
  });

  it('explains the notices smurg writes into mail', () => {
    expect(explainText('smurg could not deliver your mail m_1 to b/x on b: the owner of b has not answered your earlier held messages and tasks yet')).toContain('at most 16');
    expect(explainText('The owner of b did not allow this message: your mail m_1 to b/x ("q") was not delivered and will not be.')).toContain('did not allow this message');
    expect(explainText('The agent b/x on b exited before it read your question m_1 ("q").')).toContain('ended before it read it');
    expect(explainText('Done. All tests pass.')).toBeNull();
  });
});
