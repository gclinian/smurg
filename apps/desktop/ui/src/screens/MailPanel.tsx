// The mail of the selected agent: its threads (sent and received), one thread at a time. Read-only: agents write
// their own mail with `smurg send`; a person answers only mail addressed to them (@name).
import { useEffect, useMemo, useState } from 'react';
import { addressOf } from '../api/adapters.ts';
import { sessionAgent } from '../api/agents.ts';
import type { MailId, MailKind, MailView, MemberView, SessionInfo } from '../api/generated/index.ts';
import { explainError, mailNotice } from '../api/refusals.ts';
import { toTransportError } from '../api/transport.ts';
import { useApp } from '../app/context.tsx';
import { useT, type Key } from '../i18n/i18n.ts';
import { notify } from '../state/notices.ts';
import { useStore } from '../state/store.ts';
import { formatTime } from '../ui/format.ts';
import { Badge, Button, Empty, IconButton, TextArea, cx } from '../ui/kit.tsx';

const KIND: Record<MailKind, Key> = {
  status: 'mailKind.status',
  question: 'mailKind.question',
  reply: 'mailKind.reply',
  task: 'mailKind.task',
  result: 'mailKind.result',
  escalation: 'mailKind.escalation',
};

export interface Thread {
  readonly id: MailId;
  readonly subject: string;
  readonly messages: readonly MailView[];
  readonly last: number;
  /** A mail to this agent that it has not read (`read` is the recipient's: a sent mail says nothing about it). */
  readonly unread: boolean;
  /** A mail this agent sent waits for the recipient's person to allow it. */
  readonly heldSent: boolean;
  /** A mail to this agent waits for this person's allow (in the inbox). */
  readonly heldReceived: boolean;
}

/**
 * A notice smurg wrote itself (not delivered, not allowed, not answered yet …): an `escalation` whose sender is a
 * machine (no `/name`, no `@person`). Shown as written by smurg on that machine, not as mail from a person or agent.
 */
export function smurgNoticeMachine(mail: { kind: string; from: string }): string | null {
  return mail.kind === 'escalation' && !mail.from.includes('/') && !mail.from.startsWith('@') ? mail.from : null;
}

const SESSION_ID = /^s_[0-9A-Za-z]+$/;

/** An address as a person reads it: a raw session id (`s_…`) as its session's address when the session is known. */
export function readableAddress(address: string, members: readonly MemberView[], sessions: Readonly<Record<string, readonly SessionInfo[]>>): string {
  if (!SESSION_ID.test(address)) return address;
  for (const list of Object.values(sessions)) {
    const found = list.find((x) => x.id === address);
    if (found) return addressOf(members, found);
  }
  return address;
}

/** Did this agent (its address, or its session id for mail made on this machine) send this mail? */
export const sentBy = (view: MailView, mine: readonly string[]): boolean => mine.includes(view.mail.from);

/**
 * Threads by `thread` (or the mail's own id when it starts one), newest activity first. `mine`: the agent's address
 * and session id, to tell its own mail from mail to it.
 */
export function threadsOf(messages: readonly MailView[], mine: readonly string[] = []): Thread[] {
  const byThread = new Map<MailId, MailView[]>();
  for (const view of messages) {
    const key = view.mail.thread ?? view.mail.id;
    const list = byThread.get(key) ?? [];
    list.push(view);
    byThread.set(key, list);
  }
  return [...byThread]
    .map(([id, list]) => {
      const sorted = [...list].sort((a, b) => a.mail.created_at - b.mail.created_at);
      const first = sorted[0] as MailView;
      return {
        id,
        subject: first.mail.subject,
        messages: sorted,
        last: (sorted.at(-1) as MailView).mail.created_at,
        unread: sorted.some((m) => !m.read && !sentBy(m, mine)),
        heldSent: sorted.some((m) => m.held && sentBy(m, mine)),
        heldReceived: sorted.some((m) => m.held && !sentBy(m, mine)),
      };
    })
    .sort((a, b) => b.last - a.last);
}

export function MailPanel() {
  const { model, ui } = useApp();
  const t = useT();
  const selected = useStore(ui, (s) => s.selected);
  const session = useStore(model.sessions, (all) => (selected ? (all[selected.machine]?.find((s) => s.id === selected.session) ?? null) : null));
  return (
    <div className="panel" aria-labelledby="mail-title">
      <header className="panel-head">
        <h2 id="mail-title">{t('mail.title')}</h2>
      </header>
      {session && sessionAgent(session) !== null ? (
        <AgentMail key={session.id} session={session} />
      ) : (
        <Empty icon="mail" title={session ? t('mail.shellTitle') : t('mail.noAgentTitle')}>
          <p>{session ? t('mail.shellBody') : t('mail.noAgentBody')}</p>
        </Empty>
      )}
    </div>
  );
}

function AgentMail({ session }: { session: SessionInfo }) {
  const { model } = useApp();
  const t = useT();
  const members = useStore(model.roster, (r) => r.members);
  const live = useStore(model.mail);
  const me = useStore(model.status, (s) => s?.account?.name ?? null);
  const seen = useStore(model.seenSessions);
  const address = addressOf(members, session);
  const [loaded, setLoaded] = useState<readonly MailView[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState<MailId | null>(null);

  useEffect(() => {
    let current = true;
    model.transport
      .request('mail.list', { ...(model.workspaceId.get() ? { workspace: model.workspaceId.get() as string } : {}), session: session.id })
      .then((r) => current && setLoaded(r.messages))
      .catch((e: unknown) => current && setError(toTransportError(e).message));
    return () => {
      current = false;
    };
  }, [model, session.id]);

  // What mail.list gave, plus what arrived since (the `mail` events kept in the store).
  const messages = useMemo(() => {
    const byId = new Map<MailId, MailView>();
    for (const m of loaded ?? []) byId.set(m.mail.id, m);
    for (const m of live) if (m.mail.from === address || m.mail.to === address || m.mail.from === session.id || m.mail.to === session.id) byId.set(m.mail.id, m);
    return [...byId.values()];
  }, [loaded, live, address, session.id]);
  const threads = useMemo(() => threadsOf(messages, [address, session.id]), [messages, address, session.id]);
  const thread = threads.find((th) => th.id === open) ?? null;

  if (error) return <p className="panel-error">{t('mail.loadFailed', { message: error })}</p>;
  if (!loaded) return <p className="panel-note">{t('common.loading')}</p>;
  return (
    <div className="mail">
      <p className="panel-sub">
        <span className="mono">{address}</span>
      </p>
      {thread ? (
        <ThreadView thread={thread} me={me} mine={[address, session.id]} onBack={() => setOpen(null)} />
      ) : threads.length === 0 ? (
        <Empty icon="mail" title={t('mail.emptyTitle')}>
          <p>{t('mail.emptyBody')}</p>
        </Empty>
      ) : (
        <ul className="thread-list">
          {threads.map((th) => {
            const lastMail = th.messages.at(-1) as MailView;
            return (
              <li key={th.id}>
                <button type="button" className={cx('thread-row', th.unread && 'thread-unread')} onClick={() => setOpen(th.id)}>
                  <span className="thread-top">
                    <span className="thread-subject">{th.subject || t('mail.noSubject')}</span>
                    <time className="thread-time">{formatTime(th.last)}</time>
                  </span>
                  <span className="thread-bottom">
                    <span className="thread-who">
                      {sentBy(lastMail, [address, session.id])
                        ? t('mail.toWho', { who: readableAddress(lastMail.mail.to, members, seen) })
                        : smurgNoticeMachine(lastMail.mail)
                          ? t('mail.fromSmurg', { machine: smurgNoticeMachine(lastMail.mail) ?? '' })
                          : t('mail.fromWho', { who: lastMail.mail.from })}
                    </span>
                    {th.messages.length > 1 && <span className="muted">{t('mail.count', { n: th.messages.length })}</span>}
                    {th.heldSent && <Badge tone="warn">{t('mail.heldSent', { who: ownerOf(members, (th.messages.find((m) => m.held && sentBy(m, [address, session.id])) as MailView).mail.to) })}</Badge>}
                    {th.heldReceived && <Badge tone="warn">{t('mail.heldReceived')}</Badge>}
                    {th.unread && <span className="sr-only">{t('mail.unread')}</span>}
                  </span>
                </button>
              </li>
            );
          })}
        </ul>
      )}
      <p className="panel-note">{t('mail.readOnlyNote')}</p>
    </div>
  );
}

function ThreadView({ thread, me, mine, onBack }: { thread: Thread; me: string | null; mine: readonly string[]; onBack: () => void }) {
  const { model } = useApp();
  const t = useT();
  const members = useStore(model.roster, (r) => r.members);
  const seen = useStore(model.seenSessions);
  const person = me ? `@${me}` : null;
  const answerable = [...thread.messages].reverse().find((m) => person !== null && m.mail.to === person) ?? null;
  return (
    <div className="thread">
      <div className="thread-head">
        <IconButton icon="chevronRight" className="flip" label={t('mail.back')} onClick={onBack} />
        <h3>{thread.subject || t('mail.noSubject')}</h3>
      </div>
      <ol className="thread-messages">
        {thread.messages.map((view) => {
          // smurg's own notice (not delivered, not allowed, not answered yet or at all): said plainly too.
          const notice = mailNotice(view.mail);
          const sent = sentBy(view, mine);
          const byMachine = smurgNoticeMachine(view.mail);
          return (
            <li key={view.mail.id} className="message">
              <header className="message-head">
                {byMachine ? (
                  <span className="message-from">{t('mail.fromSmurg', { machine: byMachine })}</span>
                ) : (
                  <span className="message-from">
                    <span className="mono">{view.mail.from}</span>
                    {/* Written by an agent of this account that works for another member: that member's text, not
                        the person's own (the daemon keeps the mark only on mail from this account). */}
                    {view.mail.for_member ? (
                      <span className="muted"> · {t('mail.fromForMember')}</span>
                    ) : (
                      <span className="muted">
                        {' '}
                        · {view.from_member}
                        {view.from_email && <span className="message-email"> &lt;{view.from_email}&gt;</span>}
                      </span>
                    )}
                  </span>
                )}
                <Badge>{t(KIND[view.mail.kind])}</Badge>
                {notice && <Badge tone="warn">{t(notice.badge)}</Badge>}
                {view.held && <Badge tone="warn">{sent ? t('mail.heldSent', { who: ownerOf(members, view.mail.to) }) : t('mail.heldReceived')}</Badge>}
                <time className="message-time">{formatTime(view.mail.created_at)}</time>
              </header>
              <p className="message-to">{t('mail.toWho', { who: readableAddress(view.mail.to, members, seen) })}</p>
              {notice?.text && (
                <p className="message-notice" role="note">
                  {notice.text}
                </p>
              )}
              {view.held && (
                <p className="message-notice" role="note">
                  {sent ? t('mail.heldSentNote', { to: readableAddress(view.mail.to, members, seen) }) : t('mail.heldReceivedNote', { to: readableAddress(view.mail.to, members, seen) })}
                </p>
              )}
              <pre className="message-body">{view.mail.body}</pre>
            </li>
          );
        })}
      </ol>
      {answerable && <ReplyBox mailId={answerable.mail.id} to={answerable.mail.from} />}
    </div>
  );
}

/** The member whose computer an agent address (`machine/name`) is on, else the address itself. */
function ownerOf(members: readonly MemberView[], address: string): string {
  const machine = address.split('/')[0] ?? '';
  return members.find((m) => m.machines.some((x) => x.name === machine))?.name ?? address;
}

function ReplyBox({ mailId, to }: { mailId: MailId; to: string }) {
  const { model } = useApp();
  const t = useT();
  const [text, setText] = useState('');
  const [busy, setBusy] = useState(false);
  return (
    <form
      className="reply"
      onSubmit={(e) => {
        e.preventDefault();
        if (!text.trim()) return;
        setBusy(true);
        model
          .replyMail(mailId, text)
          .then(() => {
            setText('');
            notify(t('mail.replySent'));
          })
          .catch((error: unknown) => notify(t('mail.replyFailed', { message: explainError(error) }), 'error'))
          .finally(() => setBusy(false));
      }}
    >
      <TextArea aria-label={t('mail.replyLabel', { to })} value={text} onChange={(e) => setText(e.target.value)} rows={3} />
      <Button variant="primary" size="sm" icon="reply" type="submit" disabled={busy || !text.trim()}>
        {t('mail.send')}
      </Button>
    </form>
  );
}
