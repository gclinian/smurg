// The one action that takes a session away, on any machine where this person may (`session.close`, DESIGN.md
// section 7): a session smurg started that runs is ended; a registered one (its person's own agent) is taken off the
// list and keeps running in its terminal; an ended one is removed from the list. Each asks first and says what
// happens. Where it cannot be done the button stays, disabled, and its title says why.
import { addressOf, closeAccess, findMachine, type CloseAccess } from '../api/adapters.ts';
import { AGENT_NAME, sessionAgent } from '../api/agents.ts';
import type { SessionInfo } from '../api/generated/index.ts';
import { toTransportError } from '../api/transport.ts';
import { useApp } from '../app/context.tsx';
import { useT } from '../i18n/i18n.ts';
import { notify } from '../state/notices.ts';
import { useStore } from '../state/store.ts';
import { confirmAction } from '../ui/confirm.tsx';
import { Button, IconButton } from '../ui/kit.tsx';

export type CloseKind = 'end' | 'leave' | 'remove';

export function closeKind(session: SessionInfo): CloseKind {
  if (session.status === 'exited') return 'remove';
  return session.external ? 'leave' : 'end';
}

/** `pane`: a labelled button in a pane's head; `row`: an icon button on a sidebar row. */
export function SessionCloseButton({ session, look }: { session: SessionInfo; look: 'pane' | 'row' }) {
  const { model } = useApp();
  const t = useT();
  const members = useStore(model.roster, (r) => r.members);
  const thisMachine = useStore(model.status, (s) => s?.machine_id ?? null);
  const daemonApi = useStore(model.status, (s) => s?.api ?? 0);
  const local = session.machine === thisMachine;
  const found = findMachine(members, session.machine);
  const machine = local ? t('close.thisComputer') : (found?.machine.name ?? session.machine.slice(0, 8));
  const name = addressOf(members, session);
  const kind = closeKind(session);
  const access = closeAccess({ members, thisMachine, daemonApi, session });
  const agent = AGENT_NAME[sessionAgent(session) ?? 'claude'];

  const label = kind === 'end' ? t('terminal.endSession') : kind === 'leave' ? t('close.leave') : t('close.remove');
  const hint = kind === 'end' ? t('terminal.endSessionHint', { name }) : kind === 'leave' ? t('close.leaveHint', { name }) : t('close.removeHint', { name });
  const why = access === 'ok' ? null : reason(t, access, { machine, owner: found?.member.name ?? '' });

  const run = async (): Promise<void> => {
    const yes = await confirmAction(
      kind === 'end'
        ? { title: t('terminal.endConfirm', { name }), body: local ? t('terminal.endConfirmBody') : t('close.endConfirmBodyRemote', { machine }), confirm: t('terminal.endSession'), danger: true }
        : kind === 'leave'
          ? { title: t('close.leaveConfirm', { name }), body: t('close.leaveConfirmBody', { agent, machine }), confirm: t('close.leave'), danger: true }
          : { title: t('close.removeConfirm', { name }), body: t('close.removeConfirmBody'), confirm: t('close.remove'), danger: true },
    );
    if (!yes) return;
    try {
      await model.closeSession(session.machine, session.id);
    } catch (error) {
      notify(t('close.failed', { message: toTransportError(error).message }), 'error');
    }
  };

  if (look === 'row') {
    return (
      <IconButton
        icon={kind === 'remove' ? 'trash' : 'power'}
        className="tree-close danger-hover"
        label={hint}
        title={why ?? hint}
        disabled={why !== null}
        data-close={kind}
        onClick={() => void run()}
        tabIndex={-1}
      />
    );
  }
  return (
    <Button
      variant="ghost"
      size="sm"
      icon={kind === 'remove' ? 'trash' : 'power'}
      className="pane-end danger-hover"
      aria-label={label}
      title={why ?? hint}
      disabled={why !== null}
      data-close={kind}
      onClick={() => void run()}
    >
      {label}
    </Button>
  );
}

function reason(t: ReturnType<typeof useT>, access: Exclude<CloseAccess, 'ok'>, where: { machine: string; owner: string }): string {
  switch (access) {
    case 'no_role':
      return t('close.noRole', where);
    case 'update_there':
      return t('close.updateThere', where);
    case 'offline':
      return t('close.offline', where);
    case 'update_here':
      return t('close.updateHere');
  }
}
