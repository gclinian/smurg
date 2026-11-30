// Plain words for the refusals a machine gives that a person should understand without reading the daemon's English:
// the held-mail cap (`too_large`), a peer's rate limit (`unavailable`), tool configuration an `editor` may not change
// and secret files no other machine is given (both `forbidden`), a join that waited for the owner's approval in vain
// (`timeout`). The daemon's codes are shared by many refusals, so its message decides which one it is. Pure: tested
// in refusals.test.ts.
import { t, type Key } from '../i18n/i18n.ts';
import { toTransportError } from './transport.ts';

/** The catalog key that explains this refusal, or null when it is none of the known ones. */
export function refusalKey(code: string, message: string): Key | null {
  const m = message.toLowerCase();
  if ((code === 'too_large' || code === '') && m.includes('earlier held messages')) return 'refusal.heldCap';
  if ((code === 'unavailable' || code === '') && (m.includes('too many mails and tasks') || m.includes('too many document messages'))) return 'refusal.rateLimit';
  if ((code === 'forbidden' || code === '') && m.includes('tool configuration')) return 'refusal.toolConfig';
  if ((code === 'forbidden' || code === '') && m.includes('not shared with other machines')) return 'refusal.secret';
  if ((code === 'timeout' || code === '') && m.includes("owner's approval")) return 'refusal.joinApproval';
  if ((code === 'invalid_invite' || code === '') && m.includes('machine forgive')) return 'refusal.removedMachine';
  if (code === '' && m.includes('did not allow this message')) return 'refusal.denied';
  if (code === '' && m.includes('exited before it read')) return 'refusal.agentExited';
  if ((code === 'conflict' || code === '') && /the agent \S+ has exited/.test(m)) return 'refusal.agentGone';
  return null;
}

/** What to show for a failed request: the plain sentence when the refusal is a known one, else the daemon's message. */
export function explainError(error: unknown): string {
  const e = toTransportError(error);
  const key = refusalKey(e.code, e.message);
  return key ? t(key) : e.message;
}

/** The plain sentence for a refusal quoted in a text smurg wrote (a "Not delivered" mail's body), or null. */
export function explainText(text: string): string | null {
  const key = refusalKey('', text);
  return key ? t(key) : null;
}

/**
 * What a notice smurg wrote to an agent says, by its kind and subject (never by its body alone): mail that was not
 * delivered or not allowed, a question that was read and not answered yet, or not answered at all. Null for any other
 * mail. `badge` is the word for it, `text` the plain sentence (null when there is none to add).
 */
export function mailNotice(mail: { kind: string; subject: string; body: string }): { badge: Key; text: string | null } | null {
  if (mail.kind !== 'escalation') return null;
  if (mail.subject.startsWith('Not answered yet: ')) return { badge: 'mail.notAnsweredYet', text: t('notice.notAnsweredYet') };
  // The agent exited before it read the question (the body says so), or read it and exited without a reply.
  if (mail.subject.startsWith('Not answered: ')) return { badge: 'mail.notAnswered', text: explainText(mail.body) ?? t('notice.exitedUnanswered') };
  const text = explainText(mail.body);
  return text ? { badge: 'mail.notDelivered', text } : null;
}
