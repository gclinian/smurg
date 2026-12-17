// "Remove this workspace from this computer" (`workspace.remove`, DESIGN.md section 4): it never touches the folder,
// its files, its worktrees or the agents' own files; it takes away smurg's state of the workspace here. The
// question says exactly what happens in this workspace's case: the owner's computer ends it for every member, a
// member's computer leaves it, a computer that was removed (or whose workspace ended) only forgets it. When sessions
// smurg started still run, the daemon refuses and names them; a second question ends them.
import { useState } from 'react';
import type { WorkspaceInfo, WorkspaceRemoveResult } from '../../api/generated/index.ts';
import { API_REMOVE } from '../../api/generated/limits.ts';
import { explainError } from '../../api/refusals.ts';
import { toTransportError } from '../../api/transport.ts';
import { useApp, useWeb } from '../../app/context.tsx';
import { useT } from '../../i18n/i18n.ts';
import { notify } from '../../state/notices.ts';
import { useStore } from '../../state/store.ts';
import { confirmAction } from '../../ui/confirm.tsx';
import { Button } from '../../ui/kit.tsx';

/** Whether this computer's smurg can remove a workspace. */
export function useCanRemoveWorkspace(): boolean {
  const { model } = useApp();
  return useStore(model.status, (s) => (s?.api ?? 0) >= API_REMOVE);
}

export function RemoveWorkspaceButton({ workspace, size = 'sm' }: { workspace: WorkspaceInfo; size?: 'sm' | 'md' }) {
  const { model } = useApp();
  const t = useT();
  const [busy, setBusy] = useState(false);
  const can = useCanRemoveWorkspace();
  const { browser } = useWeb();
  if (!can) return null;
  const name = workspace.name;
  const action = browser ? t('removeWs.leave') : t('removeWs.button');
  const body = (): string => {
    if (browser) return workspace.gone ? t('removeWs.bodyGone') : t('removeWs.bodyBrowser');
    const what = workspace.damaged
      ? t('removeWs.bodyDamaged')
      : workspace.gone
        ? t('removeWs.bodyGone')
        : workspace.owner
          ? t('removeWs.bodyOwner', { n: workspace.members ?? 1 })
          : t('removeWs.bodyMember');
    return `${what}\n\n${t('removeWs.bodyKept', { folder: workspace.folder })}`;
  };
  const remove = async (): Promise<void> => {
    const yes = await confirmAction({ title: browser ? t('removeWs.leaveConfirm', { name }) : t('removeWs.confirm', { name }), body: body(), confirm: action, danger: true });
    if (!yes) return;
    setBusy(true);
    try {
      let result: WorkspaceRemoveResult;
      try {
        result = await model.removeWorkspace(workspace.id, false);
      } catch (error) {
        const e = toTransportError(error);
        if (e.code !== 'conflict') throw error;
        // Sessions smurg started still run: the daemon named them.
        const again = await confirmAction({ title: t('removeWs.runningConfirm', { name }), body: e.message, confirm: t('removeWs.runningButton'), danger: true });
        if (!again) return;
        result = await model.removeWorkspace(workspace.id, true);
      }
      notify(browser ? t('removeWs.left', { name: result.name }) : doneText(t, result));
    } catch (error) {
      notify(t('removeWs.failed', { message: explainError(error) }), 'error');
    } finally {
      setBusy(false);
    }
  };
  return (
    <Button variant="danger" size={size} icon="trash" disabled={busy} onClick={() => void remove()}>
      {action}
    </Button>
  );
}

function doneText(t: ReturnType<typeof useT>, r: WorkspaceRemoveResult): string {
  const done = t('removeWs.done', { name: r.name });
  switch (r.roster) {
    case 'left':
      return `${done} ${t('removeWs.doneLeft')}`;
    case 'owner_not_told':
      return `${done} ${t('removeWs.doneOwnerNotTold')}`;
    case 'ended':
      return `${done} ${t('removeWs.doneEnded', { told: r.told, notTold: r.not_told })}`;
    case 'was_out':
    case 'damaged':
      return done;
  }
}

/** The bottom of the grants page: the action, and what it does in one line. */
export function RemoveWorkspaceSection({ workspace }: { workspace: WorkspaceInfo }) {
  const t = useT();
  const can = useCanRemoveWorkspace();
  const { browser } = useWeb();
  if (!can) return null;
  return (
    <section className="remove-box" aria-labelledby="remove-ws-title">
      <h4 id="remove-ws-title" className="field-label">
        {browser ? t('removeWs.leave') : t('removeWs.title')}
      </h4>
      <p className="field-hint">{browser ? t('removeWs.bodyBrowser') : workspace.owner ? t('removeWs.hintOwner') : t('removeWs.hintMember')}</p>
      <RemoveWorkspaceButton workspace={workspace} />
    </section>
  );
}
