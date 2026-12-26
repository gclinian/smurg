// The button that takes a computer that is gone off the list of the account's computers (`computer.forget`): one whose
// smurg was removed or set up anew stays there, offline, with the workspaces it had.
import { useState } from 'react';
import type { ComputerView } from '../api/generated/index.ts';
import { explainError } from '../api/refusals.ts';
import { useT } from '../i18n/i18n.ts';
import { notify } from '../state/notices.ts';
import { confirmAction } from '../ui/confirm.tsx';
import { Button } from '../ui/kit.tsx';
import { useApp } from './context.tsx';

export function ForgetComputer({ computer, name }: { computer: ComputerView; name: string }) {
  const { local } = useApp();
  const t = useT();
  const [busy, setBusy] = useState(false);
  const forget = async (): Promise<void> => {
    if (!(await confirmAction({ title: t('computers.forgetConfirm', { name }), body: t('computers.forgetConfirmBody'), confirm: t('computers.forget'), danger: true }))) return;
    setBusy(true);
    try {
      await local.forgetComputer(computer.machine_id);
    } catch (error) {
      notify(t('computers.actionFailed', { message: explainError(error) }), 'error');
      setBusy(false);
    }
  };
  return (
    <Button size="sm" variant="ghost" disabled={busy} aria-label={t('computers.forgetLabel', { name })} onClick={() => void forget()}>
      {t('computers.forget')}
    </Button>
  );
}
