// The inbox (DESIGN.md section 10): held mail and tasks from members without the grant, mail addressed to this
// person, sessions that wait for them, results whose session has ended.
import { useState } from 'react';
import { addressOf, findMachine } from '../api/adapters.ts';
import type { InboxAnswer, InboxItem, Mail } from '../api/generated/index.ts';
import { toTransportError } from '../api/transport.ts';
import { useApp } from '../app/context.tsx';
import { useT } from '../i18n/i18n.ts';
import { notify } from '../state/notices.ts';
import { useStore } from '../state/store.ts';
import { openSession } from '../state/ui.ts';
import { formatAgo } from '../ui/format.ts';
import { Badge, Button, Empty, TextArea } from '../ui/kit.tsx';

export function InboxPanel() {
  const { model } = useApp();
  const t = useT();
  const items = useStore(model.inbox);
  return (
    <div className="panel" aria-labelledby="inbox-title">
      <header className="panel-head">
        <h2 id="inbox-title">{t('inbox.title')}</h2>
        {items.length > 0 && <Badge tone="accent">{items.length}</Badge>}
      </header>
      {items.length === 0 ? (
        <Empty icon="inbox" title={t('inbox.emptyTitle')}>
          <p>{t('inbox.emptyBody')}</p>
        </Empty>
      ) : (
        <ol className="inbox-list">
          {[...items].reverse().map((item) => (
            <li key={item.id}>
              <InboxCard item={item} />
            </li>
          ))}
        </ol>
      )}
    </div>
  );
}

export function InboxCard({ item }: { item: InboxItem }) {
  const { model, ui } = useApp();
  const t = useT();
  const members = useStore(model.roster, (r) => r.members);
  const [busy, setBusy] = useState(false);

  const answer = async (value: InboxAnswer): Promise<void> => {
    setBusy(true);
    try {
      await model.answerInbox(item.id, value);
    } catch (error) {
      notify(t('inbox.answerFailed', { message: toTransportError(error).message }), 'error');
    } finally {
      setBusy(false);
    }
  };

  const when = <time className="card-time">{formatAgo(item.created_at)}</time>;
  const k = item.item;
  switch (k.kind) {
    case 'held_mail':
      return (
        <article className="card card-attn" aria-label={t('inbox.heldMailTitle', { member: k.from_member })}>
          <header className="card-head">
            <Badge tone="warn">{t('inbox.kindHeldMail')}</Badge>
            {when}
          </header>
          <p className="card-lead">{t('inbox.heldMailLead', { member: k.from_member, from: k.mail.from, to: k.mail.to })}</p>
          <MailBody mail={k.mail} />
          <div className="card-actions">
            <Button variant="primary" size="sm" disabled={busy} onClick={() => void answer('allow')}>
              {t('inbox.allowOnce')}
            </Button>
            <Button size="sm" disabled={busy} onClick={() => void answer('always')} title={t('inbox.alwaysHint', { member: k.from_member })}>
              {t('inbox.alwaysAllow')}
            </Button>
            <Button variant="danger" size="sm" disabled={busy} onClick={() => void answer('deny')}>
              {t('inbox.deny')}
            </Button>
          </div>
          <p className="card-note">{t('inbox.alwaysHint', { member: k.from_member })}</p>
        </article>
      );
    case 'held_task':
      return (
        <article className="card card-attn" aria-label={t('inbox.heldTaskTitle', { member: k.from_member })}>
          <header className="card-head">
            <Badge tone="warn">{t('inbox.kindHeldTask')}</Badge>
            {when}
          </header>
          <p className="card-lead">{t('inbox.heldTaskLead', { member: k.from_member, from: k.task.from })}</p>
          <h3 className="card-title">{k.task.title}</h3>
          <pre className="card-text">{k.task.spec}</pre>
          <p className="card-meta">{k.task.worktree === 'current' ? t('inbox.taskWhereCurrent') : t('inbox.taskWhereNew', { name: k.task.worktree.replace(/^new:/, '') })}</p>
          <div className="card-actions">
            <Button variant="primary" size="sm" disabled={busy} onClick={() => void answer('allow')}>
              {t('inbox.runTask')}
            </Button>
            <Button variant="danger" size="sm" disabled={busy} onClick={() => void answer('deny')}>
              {t('inbox.deny')}
            </Button>
          </div>
          <p className="card-note">{t('inbox.taskAlwaysNote', { member: k.from_member })}</p>
        </article>
      );
    case 'person_mail':
      return <PersonMailCard item={item} mail={k.mail} fromMember={k.from_member} onDismiss={() => void answer('dismiss')} busy={busy} />;
    case 'waiting_session': {
      const found = findMachine(members, k.session.machine);
      return (
        <article className="card card-attn" aria-label={t('inbox.waitingTitle')}>
          <header className="card-head">
            <Badge tone="warn">{k.session.status === 'starting' ? t('inbox.kindStarting') : t('inbox.kindWaiting')}</Badge>
            {when}
          </header>
          <p className="card-lead">
            {k.session.status === 'starting'
              ? t('inbox.startingLead', { address: addressOf(members, k.session) })
              : t('inbox.waitingLead', { address: addressOf(members, k.session) })}
          </p>
          {k.session.title && <p className="card-meta">{k.session.title}</p>}
          <div className="card-actions">
            <Button
              variant="primary"
              size="sm"
              icon="terminal"
              onClick={() => ui.set((s) => openSession(s, { machine: k.session.machine, session: k.session.id }))}
              disabled={!found}
            >
              {t('inbox.openTerminal')}
            </Button>
            <Button variant="ghost" size="sm" disabled={busy} onClick={() => void answer('dismiss')}>
              {t('inbox.dismiss')}
            </Button>
          </div>
        </article>
      );
    }
    case 'orphan_result':
      return (
        <article className="card" aria-label={t('inbox.orphanTitle')}>
          <header className="card-head">
            <Badge>{k.mail.kind === 'escalation' ? t('inbox.kindEscalation') : t('inbox.kindResult')}</Badge>
            {when}
          </header>
          <p className="card-lead">{t('inbox.orphanLead', { to: k.mail.to })}</p>
          <MailBody mail={k.mail} />
          <div className="card-actions">
            <Button variant="ghost" size="sm" disabled={busy} onClick={() => void answer('dismiss')}>
              {t('inbox.dismiss')}
            </Button>
          </div>
        </article>
      );
    default:
      return null;
  }
}

function MailBody({ mail }: { mail: Mail }) {
  return (
    <>
      {mail.subject && <h3 className="card-title">{mail.subject}</h3>}
      <pre className="card-text">{mail.body}</pre>
    </>
  );
}

function PersonMailCard({ item, mail, fromMember, onDismiss, busy }: { item: InboxItem; mail: Mail; fromMember: string; onDismiss: () => void; busy: boolean }) {
  const { model } = useApp();
  const t = useT();
  const [replying, setReplying] = useState(false);
  const [text, setText] = useState('');
  const [sending, setSending] = useState(false);
  const send = async (): Promise<void> => {
    if (!text.trim()) return;
    setSending(true);
    try {
      await model.replyMail(mail.id, text);
      notify(t('mail.replySent'));
      // The daemon clears the item itself when the person replies (its `inbox` event follows); drop it here at once.
      model.inbox.set((all) => all.filter((i) => i.id !== item.id));
    } catch (error) {
      notify(t('mail.replyFailed', { message: toTransportError(error).message }), 'error');
    } finally {
      setSending(false);
    }
  };
  return (
    <article className="card card-person" aria-label={t('inbox.personTitle', { member: fromMember })}>
      <header className="card-head">
        <Badge tone="accent">{t('inbox.kindPerson')}</Badge>
        <time className="card-time">{formatAgo(item.created_at)}</time>
      </header>
      <p className="card-lead">{t('inbox.personLead', { member: fromMember, from: mail.from })}</p>
      <MailBody mail={mail} />
      {replying ? (
        <div className="reply">
          <TextArea aria-label={t('mail.replyLabel', { to: mail.from })} value={text} onChange={(e) => setText(e.target.value)} rows={4} autoFocus />
          <div className="card-actions">
            <Button variant="primary" size="sm" icon="reply" disabled={sending || !text.trim()} onClick={() => void send()}>
              {t('mail.send')}
            </Button>
            <Button variant="ghost" size="sm" onClick={() => setReplying(false)}>
              {t('common.cancel')}
            </Button>
          </div>
        </div>
      ) : (
        <div className="card-actions">
          <Button variant="primary" size="sm" icon="reply" onClick={() => setReplying(true)}>
            {t('mail.reply')}
          </Button>
          <Button variant="ghost" size="sm" disabled={busy} onClick={onDismiss}>
            {t('inbox.dismiss')}
          </Button>
        </div>
      )}
    </article>
  );
}
