// The app's own confirmation question. The native window.confirm/alert/prompt show nothing in the desktop app's
// webview (WKWebView without a UI delegate for them answers false at once), so a button that asked with them did
// nothing. confirmAction() asks with a dialog of the app (ui/kit.tsx), answers asynchronously, and is answered with
// the buttons, Enter (the focused button) or Escape (no). For a destructive action the focus starts on the safe
// choice. One question at a time: a new one answers an earlier one that is still open with "no".
import { createStore, useStore } from '../state/store.ts';
import { useT } from '../i18n/i18n.ts';
import { Button, Dialog } from './kit.tsx';

export interface ConfirmRequest {
  /** The question, short. */
  readonly title: string;
  /** What happens, when the title does not say it all. Paragraphs are separated by an empty line. */
  readonly body?: string;
  /** The words on the button that does it (a verb: "End session", "Remove"). */
  readonly confirm: string;
  /** Destructive: the button is red and the focus starts on Cancel. */
  readonly danger?: boolean;
}

interface Pending {
  readonly request: ConfirmRequest;
  readonly resolve: (yes: boolean) => void;
}

/** The open question (one at a time); exported for tests. */
export const pendingConfirm = createStore<Pending | null>(null);

export function confirmAction(request: ConfirmRequest): Promise<boolean> {
  return new Promise((resolve) => {
    pendingConfirm.get()?.resolve(false);
    pendingConfirm.set({ request, resolve });
  });
}

/** Mounted once, inside the AppProvider (app/context.tsx). */
export function ConfirmHost() {
  const t = useT();
  const pending = useStore(pendingConfirm);
  if (!pending) return null;
  const { request } = pending;
  const answer = (yes: boolean): void => {
    if (pendingConfirm.get() === pending) pendingConfirm.set(null);
    pending.resolve(yes);
  };
  const danger = request.danger ?? false;
  return (
    <Dialog
      open
      title={request.title}
      onClose={() => answer(false)}
      footer={
        <>
          <Button variant="ghost" onClick={() => answer(false)} data-autofocus={danger ? '' : undefined}>
            {t('common.cancel')}
          </Button>
          <Button variant={danger ? 'danger' : 'primary'} onClick={() => answer(true)} data-autofocus={danger ? undefined : ''}>
            {request.confirm}
          </Button>
        </>
      }
    >
      {request.body &&
        request.body.split(/\n\s*\n/).map((paragraph, i) => (
          <p key={i} className="confirm-text">
            {paragraph}
          </p>
        ))}
    </Dialog>
  );
}
