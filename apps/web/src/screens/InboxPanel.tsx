// The inbox (DESIGN.md section 10): held mail and tasks from members without the grant, mail addressed to this
// person, sessions that wait for them, mail whose session has ended (results, and mail it never read), a machine of an
// existing member that asks to join (owner's machine), problems smurg could not solve by itself. The list and the
// `inbox` event carry a preview (bodies and specs cut to 2 KiB, `truncated`); "Show all" fetches the whole item
// with `inbox.show`.
import { useState, type ReactNode } from 'react';
import { addressOf, findMachine } from '../api/adapters.ts';
import type { InboxAnswer, InboxItem, Mail } from '../api/generated/index.ts';
import { explainError } from '../api/refusals.ts';
import { toTransportError } from '../api/transport.ts';
import { useApp } from '../app/context.tsx';
import { useT } from '../i18n/i18n.ts';
import { PlaceNeeded } from '../web/plan/PlaceNeeded.tsx';
import { plan, refreshPlanSoon, roomFor } from '../state/plan.ts';
import { olderDaemon } from '../state/model.ts';
import { notify } from '../state/notices.ts';
import { useStore } from '../state/store.ts';
import { openSession } from '../state/ui.ts';
import { formatAgo } from '../ui/format.ts';
import { smurgNoticeMachine } from './MailPanel.tsx';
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

export function InboxCard({ item: preview }: { item: InboxItem }) {
  const { model, ui } = useApp();
  const t = useT();
  const members = useStore(model.roster, (r) => r.members);
  const me = useStore(model.status, (s) => s?.account?.user_id ?? null);
  const here = useStore(model.status, (s) => s?.machine_id ?? null);
  const sessionsHere = useStore(model.sessions, (all) => (here ? all[here] : undefined));
  // A daemon of an older smurg cannot "always" allow a held task (it refuses it): the button is not offered.
  const older = useStore(model.status, olderDaemon);
  const workspace = useStore(model.workspaceId);
  const owned = useStore(model.status, (s) => s?.workspaces.find((w) => w.id === workspace)?.owner ?? false);
  const place = useStore(plan, (p) => (owned ? roomFor(p, workspace) : 'free'));
  const [busy, setBusy] = useState(false);
  const [whole, setWhole] = useState<InboxItem | null>(null);
  const [loadingWhole, setLoadingWhole] = useState(false);
  // The whole item once fetched; a newer preview of another item never shows an old whole one.
  const item = whole && whole.id === preview.id ? whole : preview;

  const showAll = async (): Promise<void> => {
    setLoadingWhole(true);
    try {
      const ws = model.workspaceId.get();
      const r = await model.transport.request('inbox.show', { ...(ws ? { workspace: ws } : {}), item: preview.id });
      setWhole(r.item);
    } catch (error) {
      notify(t('inbox.showFailed', { message: toTransportError(error).message }), 'error');
    } finally {
      setLoadingWhole(false);
    }
  };
  const more = item.truncated ? (
    <p className="card-note card-truncated">
      {t('inbox.truncated')}{' '}
      <Button variant="ghost" size="sm" disabled={loadingWhole} onClick={() => void showAll()}>
        {t('inbox.showAll')}
      </Button>
    </p>
  ) : null;

  /** Answers the item; false when the answer failed (a notice says why). */
  const answer = async (value: InboxAnswer): Promise<boolean> => {
    setBusy(true);
    try {
      await model.answerInbox(item.id, value);
      if (item.item.kind === 'machine_join' && value === 'allow') refreshPlanSoon();
      return true;
    } catch (error) {
      notify(t('inbox.answerFailed', { message: explainError(error) }), 'error');
      return false;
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
          {more}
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
    case 'held_task': {
      // A task for a running agent of this machine whose session has ended: allowing it fails the task (the
      // daemon cannot give it to an agent that is gone), so the card says so and denying is the plain answer.
      const target = k.task.to_agent;
      const gone = target !== null && target !== undefined && sessionsHere !== undefined && !sessionsHere.some((s) => s.id === target.session && s.status !== 'exited');
      const answerTask = async (value: InboxAnswer): Promise<void> => {
        if (!(await answer(value)) || !target || value === 'deny') return;
        const after = model.tasks.get().find((x) => x.id === k.task.id);
        if (gone || after?.state === 'failed') notify(t('inbox.taskToAgentFailed', { agent: target.name }), 'error');
      };
      return (
        <article className="card card-attn" aria-label={t('inbox.heldTaskTitle', { member: k.from_member })}>
          <header className="card-head">
            <Badge tone="warn">{t('inbox.kindHeldTask')}</Badge>
            {when}
          </header>
          <p className="card-lead">
            {target
              ? t(gone ? 'inbox.heldTaskToGoneAgentLead' : 'inbox.heldTaskToAgentLead', { member: k.from_member, agent: target.name })
              : t('inbox.heldTaskLead', { member: k.from_member, from: k.task.from })}
          </p>
          <h3 className="card-title">{k.task.title}</h3>
          <pre className="card-text">{k.task.spec}</pre>
          {more}
          {/* A running agent works where it is: the lead names it, and no folder is said. */}
          {!k.task.to_agent && (
            <p className="card-meta">{k.task.worktree === 'current' ? t('inbox.taskWhereCurrent') : t('inbox.taskWhereNew', { name: k.task.worktree.replace(/^new:/, '') })}</p>
          )}
          <div className="card-actions">
            {gone && (
              <Button variant="primary" size="sm" disabled={busy} onClick={() => void answerTask('deny')}>
                {t('inbox.deny')}
              </Button>
            )}
            <Button variant={gone ? 'secondary' : 'primary'} size="sm" disabled={busy} onClick={() => void answerTask('allow')}>
              {t('inbox.runTask')}
            </Button>
            {!older && (
              <Button size="sm" disabled={busy} onClick={() => void answerTask('always')} title={t('inbox.taskAlwaysNote', { member: k.from_member })}>
                {t('inbox.alwaysAllow')}
              </Button>
            )}
            {!gone && (
              <Button variant="danger" size="sm" disabled={busy} onClick={() => void answerTask('deny')}>
                {t('inbox.deny')}
              </Button>
            )}
          </div>
          <p className="card-note">{older ? t('settings.olderDaemon') : t('inbox.taskAlwaysNote', { member: k.from_member })}</p>
        </article>
      );
    }
    case 'person_mail':
      return <PersonMailCard item={item} mail={k.mail} fromMember={k.from_member} onDismiss={() => void answer('dismiss')} busy={busy} more={more} />;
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
    case 'unanswered_question': {
      // An agent of this machine read a question from another member's agent and ended its turn without a reply: it
      // may be asking its person in its terminal. Informational; it goes when the agent replies or ends.
      const found = findMachine(members, k.session.machine);
      const address = addressOf(members, k.session);
      return (
        <article className="card card-attn" aria-label={t('inbox.unansweredTitle', { address, member: k.from_member })}>
          <header className="card-head">
            <Badge tone="warn">{t('inbox.kindUnanswered')}</Badge>
            {when}
          </header>
          <p className="card-lead">{t('inbox.unansweredLead', { from: k.mail.from, member: k.from_member, address })}</p>
          <MailBody mail={k.mail} />
          {more}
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
    case 'orphan_result': {
      // A result or an escalation for a requester that has ended, or mail its agent never read before it exited.
      const answerMail = k.mail.kind === 'result' || k.mail.kind === 'escalation';
      return (
        <article className="card" aria-label={t('inbox.orphanTitle')}>
          <header className="card-head">
            <Badge>{k.mail.kind === 'escalation' ? t('inbox.kindEscalation') : k.mail.kind === 'result' ? t('inbox.kindResult') : t('inbox.kindUnread')}</Badge>
            {when}
          </header>
          <p className="card-lead">{answerMail ? t('inbox.orphanLead', { to: k.mail.to }) : t('inbox.orphanUnreadLead', { to: k.mail.to })}</p>
          <p className="card-meta">
            {smurgNoticeMachine(k.mail) ? t('mail.fromSmurg', { machine: k.mail.from }) : <span className="mono">{k.mail.from}</span>}
          </p>
          <MailBody mail={k.mail} />
          {more}
          <div className="card-actions">
            <Button variant="ghost" size="sm" disabled={busy} onClick={() => void answer('dismiss')}>
              {t('inbox.dismiss')}
            </Button>
          </div>
        </article>
      );
    }
    case 'machine_join': {
      const vars = { name: k.name, email: k.email, machine: k.machine_name };
      const person = k.new_member === true;
      return (
        <article className="card card-attn" aria-label={person ? t('inbox.personJoinTitle', vars) : t('inbox.machineJoinTitle', vars)}>
          <header className="card-head">
            <Badge tone="warn">{person ? t('inbox.kindPersonJoin') : t('inbox.kindMachineJoin')}</Badge>
            {when}
          </header>
          <p className="card-lead">{person ? t('inbox.personJoinLead', vars) : k.user_id === me ? t('inbox.machineJoinYou', vars) : t('inbox.machineJoinLead', vars)}</p>
          <dl className="facts card-facts">
            <dt>{t('inbox.machineJoinKey')}</dt>
            <dd>
              <code className="mono card-fingerprint">{k.key_fingerprint}</code>
            </dd>
          </dl>
          {!person && <p className="card-meta">{t('inbox.machineJoinKeyHint')}</p>}
          <p className="card-meta">{t('inbox.machineJoinVia', { via: k.via === "the workspace's code" ? t('inbox.viaCode') : k.via === 'an invite link' ? t('inbox.viaInvite') : k.via })}</p>
          <p className="card-text-plain">{person ? t('inbox.personJoinMeaning', vars) : t('inbox.machineJoinMeaning', vars)}</p>
          {person && place !== 'free' ? (
            <PlaceNeeded room={place} name={k.name} busy={busy} onAllow={() => answer('allow')} onDeny={() => void answer('deny')} />
          ) : (
            <>
              <div className="card-actions">
                <Button variant="primary" size="sm" disabled={busy} onClick={() => void answer('allow')}>
                  {person ? t('computers.allow') : t('inbox.allowOnce')}
                </Button>
                <Button variant="danger" size="sm" disabled={busy} onClick={() => void answer('deny')}>
                  {t('inbox.deny')}
                </Button>
              </div>
              <p className="card-note">{person ? t('inbox.personJoinDenyNote', vars) : t('inbox.machineJoinDenyNote', vars)}</p>
            </>
          )}
        </article>
      );
    }
    case 'problem':
      return (
        <article className="card card-attn" aria-label={t('inbox.problemTitle')}>
          <header className="card-head">
            <Badge tone="warn">{t('inbox.kindProblem')}</Badge>
            {when}
          </header>
          <p className="card-lead">{t('inbox.problemLead')}</p>
          <pre className="card-text">{k.message}</pre>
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

function PersonMailCard({ item, mail, fromMember, onDismiss, busy, more }: { item: InboxItem; mail: Mail; fromMember: string; onDismiss: () => void; busy: boolean; more: ReactNode }) {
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
      notify(t('mail.replyFailed', { message: explainError(error) }), 'error');
    } finally {
      setSending(false);
    }
  };
  // Written by an agent of this account that works for another member: that member's text, not the person's own.
  const forMember = mail.for_member === true;
  return (
    <article className="card card-person" aria-label={forMember ? t('inbox.personForMemberTitle') : t('inbox.personTitle', { member: fromMember })}>
      <header className="card-head">
        <Badge tone="accent">{t('inbox.kindPerson')}</Badge>
        <time className="card-time">{formatAgo(item.created_at)}</time>
      </header>
      <p className="card-lead">{forMember ? t('inbox.personForMemberLead', { from: mail.from }) : t('inbox.personLead', { member: fromMember, from: mail.from })}</p>
      <MailBody mail={mail} />
      {more}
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
