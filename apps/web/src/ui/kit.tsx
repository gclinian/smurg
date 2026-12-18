// The small building blocks every screen uses. Styling lives in styles/components.css.
import {
  useEffect,
  useId,
  useRef,
  type ButtonHTMLAttributes,
  type InputHTMLAttributes,
  type ReactNode,
  type SelectHTMLAttributes,
  type TextareaHTMLAttributes,
} from 'react';
import type { SessionStatus } from '../api/generated/index.ts';
import { useT, type Key } from '../i18n/i18n.ts';
import { returnKeyboard } from '../terminal/keyboard.ts';
import { Icon, type IconName } from './icons.tsx';

export function cx(...parts: (string | false | null | undefined)[]): string {
  return parts.filter(Boolean).join(' ');
}

type Variant = 'primary' | 'secondary' | 'ghost' | 'danger';

export function Button({
  variant = 'secondary',
  size = 'md',
  icon,
  className,
  children,
  ...rest
}: ButtonHTMLAttributes<HTMLButtonElement> & { variant?: Variant; size?: 'sm' | 'md' | 'lg'; icon?: IconName }) {
  return (
    <button type="button" className={cx('btn', `btn-${variant}`, size === 'sm' && 'btn-sm', size === 'lg' && 'btn-lg', className)} {...rest}>
      {icon && <Icon name={icon} />}
      {children !== undefined && <span>{children}</span>}
    </button>
  );
}

/** A square icon-only button; `label` is its accessible name and tooltip. */
export function IconButton({
  icon,
  label,
  className,
  ...rest
}: ButtonHTMLAttributes<HTMLButtonElement> & { icon: IconName; label: string }) {
  return (
    <button type="button" className={cx('icon-btn', className)} aria-label={label} title={label} {...rest}>
      <Icon name={icon} />
    </button>
  );
}

export function Field({ label, hint, error, children }: { label: string; hint?: ReactNode; error?: string | null; children: (id: string, describedBy: string | undefined) => ReactNode }) {
  const id = useId();
  const hintId = `${id}-hint`;
  const errorId = `${id}-error`;
  const describedBy = [hint ? hintId : null, error ? errorId : null].filter(Boolean).join(' ') || undefined;
  return (
    <div className="field">
      <label htmlFor={id} className="field-label">
        {label}
      </label>
      {children(id, describedBy)}
      {hint && (
        <p id={hintId} className="field-hint">
          {hint}
        </p>
      )}
      {error && (
        <p id={errorId} className="field-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

export function TextInput(props: InputHTMLAttributes<HTMLInputElement>) {
  return <input type="text" spellCheck={false} autoComplete="off" {...props} className={cx('input', props.className)} />;
}

export function TextArea(props: TextareaHTMLAttributes<HTMLTextAreaElement>) {
  return <textarea {...props} className={cx('input', 'textarea', props.className)} />;
}

export function Select(props: SelectHTMLAttributes<HTMLSelectElement>) {
  return <select {...props} className={cx('input', 'select', props.className)} />;
}

/** A radio group drawn as a row of segments. */
export function Segmented<V extends string>({
  label,
  value,
  options,
  onChange,
  disabled,
}: {
  label: string;
  value: V;
  options: readonly { value: V; label: string }[];
  onChange: (value: V) => void;
  disabled?: boolean;
}) {
  const name = useId();
  return (
    <fieldset className="segmented" disabled={disabled}>
      <legend className="sr-only">{label}</legend>
      {options.map((option) => (
        <label key={option.value} className={cx('segment', option.value === value && 'segment-on')}>
          <input type="radio" name={name} value={option.value} checked={option.value === value} onChange={() => onChange(option.value)} />
          <span>{option.label}</span>
        </label>
      ))}
    </fieldset>
  );
}

const STATUS_LABEL: Record<SessionStatus, Key> = {
  starting: 'status.starting',
  idle: 'status.idle',
  working: 'status.working',
  waiting: 'status.waiting',
  exited: 'status.exited',
};

const STATUS_HINT: Record<SessionStatus, Key> = {
  starting: 'status.startingHint',
  idle: 'status.idleHint',
  working: 'status.workingHint',
  waiting: 'status.waitingHint',
  exited: 'status.exitedHint',
};

/**
 * A session's status as a shape (never colour alone): starting = dashed ring, idle = filled dot, working = arc that
 * turns (still when motion is reduced), waiting = diamond with a bar, exited = hollow square.
 */
export function StatusGlyph({ status, withLabel = false }: { status: SessionStatus; withLabel?: boolean }) {
  const t = useT();
  const label = t(STATUS_LABEL[status]);
  return (
    <span className={cx('status', `status-${status}`)} title={`${label}: ${t(STATUS_HINT[status])}`}>
      <svg className="status-glyph" width="12" height="12" viewBox="0 0 12 12" aria-hidden="true" focusable="false">
        {status === 'starting' && <circle cx="6" cy="6" r="4" fill="none" stroke="currentColor" strokeWidth="1.5" strokeDasharray="2 2" />}
        {status === 'idle' && <circle cx="6" cy="6" r="4" fill="currentColor" />}
        {status === 'working' && (
          <>
            <circle cx="6" cy="6" r="4" fill="none" stroke="currentColor" strokeOpacity="0.3" strokeWidth="1.75" />
            <path className="status-spin" d="M6 2a4 4 0 0 1 4 4" fill="none" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" />
          </>
        )}
        {status === 'waiting' && (
          <>
            <path d="M6 0.8L11.2 6 6 11.2 0.8 6z" fill="currentColor" />
            <path d="M6 3.4v3.2M6 8.2v.4" stroke="var(--status-on-waiting)" strokeWidth="1.4" strokeLinecap="round" />
          </>
        )}
        {status === 'exited' && <rect x="2.25" y="2.25" width="7.5" height="7.5" rx="1" fill="none" stroke="currentColor" strokeWidth="1.5" />}
      </svg>
      {withLabel ? <span className="status-text">{label}</span> : <span className="sr-only">{label}</span>}
    </span>
  );
}

export function statusLabelKey(status: SessionStatus): Key {
  return STATUS_LABEL[status];
}

/** Online or offline as a shape and a word for screen readers. */
export function OnlineGlyph({ online, withLabel = false }: { online: boolean; withLabel?: boolean }) {
  const t = useT();
  const label = online ? t('machine.online') : t('machine.offline');
  return (
    <span className={cx('online', online ? 'online-on' : 'online-off')} title={label}>
      <svg width="8" height="8" viewBox="0 0 8 8" aria-hidden="true" focusable="false">
        {online ? <circle cx="4" cy="4" r="3" fill="currentColor" /> : <circle cx="4" cy="4" r="2.5" fill="none" stroke="currentColor" strokeWidth="1.25" />}
      </svg>
      {withLabel ? <span>{label}</span> : <span className="sr-only">{label}</span>}
    </span>
  );
}

export function Badge({ tone = 'neutral', children }: { tone?: 'neutral' | 'accent' | 'warn' | 'ok' | 'bad'; children: ReactNode }) {
  return <span className={cx('badge', `badge-${tone}`)}>{children}</span>;
}

export function Kbd({ children }: { children: ReactNode }) {
  return <kbd className="kbd">{children}</kbd>;
}

export function Empty({ title, children, icon }: { title: string; children?: ReactNode; icon?: IconName }) {
  return (
    <div className="empty">
      {icon && (
        <span className="empty-icon">
          <Icon name={icon} size={20} />
        </span>
      )}
      <p className="empty-title">{title}</p>
      {children && <div className="empty-body">{children}</div>}
    </div>
  );
}

/** A modal dialog on the native <dialog>: focus moves in, Escape closes, focus returns where it was. */
export function Dialog({ open, title, onClose, children, footer, wide }: { open: boolean; title: string; onClose: () => void; children: ReactNode; footer?: ReactNode; wide?: boolean }) {
  const ref = useRef<HTMLDialogElement>(null);
  const t = useT();
  const titleId = useId();
  // When it closes (either answer, or it goes away), the keyboard goes back to the terminal (terminal/keyboard.ts).
  useEffect(() => {
    if (!open) return;
    return () => returnKeyboard();
  }, [open]);
  useEffect(() => {
    const dialog = ref.current;
    if (!dialog) return;
    if (open && !dialog.open) {
      if (typeof dialog.showModal === 'function') dialog.showModal();
      else dialog.setAttribute('open', '');
      // showModal() focuses the first focusable element, which is the header's close button: start where the person
      // acts instead (an element marked data-autofocus, else the first field of the body).
      initialFocus(dialog)?.focus();
    } else if (!open && dialog.open) {
      if (typeof dialog.close === 'function') dialog.close();
      else dialog.removeAttribute('open');
    }
  }, [open]);
  if (!open) return null;
  return (
    <dialog
      ref={ref}
      className={cx('dialog', wide && 'dialog-wide')}
      aria-labelledby={titleId}
      onCancel={(event) => {
        event.preventDefault();
        onClose();
      }}
      // Escape answers "close" itself as well: the native cancel event needs showModal() (not every engine or test
      // environment has it), and a handled keydown stops the native one, so it closes once.
      onKeyDown={(event) => {
        if (event.key !== 'Escape' || event.defaultPrevented || event.nativeEvent.isComposing) return;
        event.preventDefault();
        onClose();
      }}
    >
      <header className="dialog-head">
        <h2 id={titleId}>{title}</h2>
        <IconButton icon="close" label={t('common.close')} onClick={onClose} />
      </header>
      <div className="dialog-body">{children}</div>
      {footer && <footer className="dialog-foot">{footer}</footer>}
    </dialog>
  );
}

/** Where the focus starts in a dialog: the element marked data-autofocus, else the first field of its body. */
export function initialFocus(dialog: HTMLElement): HTMLElement | null {
  return (
    dialog.querySelector<HTMLElement>('[data-autofocus]') ??
    dialog.querySelector<HTMLElement>('.dialog-body input:not([type="hidden"]):not(:disabled), .dialog-body select:not(:disabled), .dialog-body textarea:not(:disabled)')
  );
}

export function useInterval(run: () => void, ms: number | null): void {
  const saved = useRef(run);
  saved.current = run;
  useEffect(() => {
    if (ms === null) return;
    const timer = setInterval(() => saved.current(), ms);
    return () => clearInterval(timer);
  }, [ms]);
}
