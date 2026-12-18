// What a person copies from the home page: a line for a terminal, or the prompt for their agent, with the button
// that copies it.
import { useT } from '../i18n/i18n.ts';
import { notify } from '../state/notices.ts';
import { cx } from '../ui/kit.tsx';
import type { PromptPart } from './create-steps.ts';

function useCopy(): (text: string) => void {
  const t = useT();
  return (text) => {
    navigator.clipboard.writeText(text).then(
      () => notify(t('common.copied')),
      () => notify(t('common.copyFailed'), 'error'),
    );
  };
}

/** A line of a terminal to run on a computer. */
export function Command({ text }: { text: string }) {
  const t = useT();
  const copy = useCopy();
  return (
    <div className="command">
      <code className="command-text">{text}</code>
      <button type="button" className="command-copy" aria-label={t('web.copyCommand', { command: text })} onClick={() => copy(text)}>
        {t('common.copy')}
      </button>
    </div>
  );
}

/** The prompt for an agent: several lines, its commands marked, copied whole. */
export function Prompt({ parts }: { parts: readonly PromptPart[] }) {
  const t = useT();
  const copy = useCopy();
  return (
    <div className="command command-prompt">
      <code className="command-text">
        {parts.map((part, i) => (
          <span key={i} className={cx(part.code && 'command-code')}>
            {part.text}
          </span>
        ))}
      </code>
      <button type="button" className="command-copy command-copy-main" onClick={() => copy(parts.map((p) => p.text).join(''))}>
        {t('web.copyPrompt')}
      </button>
    </div>
  );
}
