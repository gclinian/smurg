// A registered session (an agent its person started in a terminal of their own: Claude Code, Codex or Antigravity)
// in a pane, on the computer it runs on or on another one that serves it (DESIGN.md section 7a): what it says and does, read from its conversation file (`session.transcript`, followed by
// TranscriptFollower), the prompts written from the app among them, and a field that hands it the next prompt
// (`session.prompt`; one that still waits can be taken back with `session.prompt.drop`). Nothing is typed into its
// terminal: permission questions, menus and slash commands are answered there. On another computer the requests name
// it (`machine`, `workspace`), are asked less often, and the field is open only to who may write prompts there.
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type RefObject } from 'react';
import { AGENT_NAME, sessionAgent } from '../api/agents.ts';
import type { AgentKind, AppPrompt, MachineId, SessionInfo, UserId } from '../api/generated/index.ts';
import { PROMPT_MAX_BYTES } from '../api/generated/limits.ts';
import { explainError } from '../api/refusals.ts';
import { useApp } from '../app/context.tsx';
import { isAppShortcut } from '../app/shortcuts.ts';
import { useT } from '../i18n/i18n.ts';
import { notify } from '../state/notices.ts';
import { useStore } from '../state/store.ts';
import { formatBytes, formatTime } from '../ui/format.ts';
import { Button, cx } from '../ui/kit.tsx';
import { PANE_KEYBOARD_ATTR, keyboardHome, mayTakeKeyboard } from './keyboard.ts';
import { FOLLOW_TIMING, REMOTE_FOLLOW_TIMING, TranscriptFollower, emptyTranscript, feedRows, isSendKey, promptWaits, utf8Bytes, type TranscriptEntry, type TranscriptState } from './transcript.ts';

/** How near the end (px) the reader counts as "at the bottom": the feed follows new lines then. */
const BOTTOM_SLACK = 24;
/** The prompt field grows up to this many lines. */
const COMPOSER_LINES = 6;

/** Where a session shown from another computer runs, and what this person may do there. */
export interface RemoteWhere {
  readonly machine: MachineId;
  readonly machineName: string;
  /** The member whose computer it is. */
  readonly ownerName: string;
  /** It is one of this person's own computers. */
  readonly mine: boolean;
  /** This person may write it prompts (the agent role there, or their own computer). */
  readonly mayPrompt: boolean;
  /** This person's name in the workspace, for the command that would allow it. */
  readonly youName: string;
  readonly youId: UserId | null;
}

/** Who wrote a prompt, as the feed says it: nothing when it was this person; the writer's name otherwise. */
export function promptAuthor(prompt: AppPrompt, where: RemoteWhere | null): string | null {
  if (prompt.from) return where && prompt.from.user_id === where.youId ? null : prompt.from.name;
  // No writer named: the owner of the computer it runs on.
  return where === null || where.mine ? null : where.ownerName;
}

/** Whether this person may take a waiting prompt back: the computer's owner any, a member their own. */
export function mayTakeBack(prompt: AppPrompt, where: RemoteWhere | null): boolean {
  if (where === null || where.mine) return true;
  return prompt.from !== undefined && prompt.from !== null && prompt.from.user_id === where.youId;
}

/**
 * A member's name as the word of a suggested `smurg grant` command (as the daemon's `grant_command_name`):
 * itself when it is letters, digits and `._-@`, in quotes when it has plain spaces besides, else `<member>`.
 * A name is its member's own choice: one with `;`, `$(…)` or a quote never reaches a command to paste.
 */
export const shellWord = (name: string): string => {
  if (/^(?!-)[\p{L}\p{N}._@-]+$/u.test(name)) return name;
  if (/^(?!-)[\p{L}\p{N}._@ -]+$/u.test(name) && name.trim() !== '') return `"${name}"`;
  return '<member>';
};

export function TranscriptPane({
  session,
  name,
  connected,
  visible,
  focused,
  keyboardRequest,
  where = null,
}: {
  session: SessionInfo;
  /** The session's address, for the labels. */
  name: string;
  connected: boolean;
  visible: boolean;
  focused: boolean;
  keyboardRequest: number;
  /** null: it runs on this computer. */
  where?: RemoteWhere | null;
}) {
  const { model } = useApp();
  const t = useT();
  const [state, setState] = useState<TranscriptState>(emptyTranscript);
  const [problem, setProblem] = useState<string | null>(null);
  const followerRef = useRef<TranscriptFollower | null>(null);
  const activeRef = useRef({ visible, connected });
  activeRef.current = { visible, connected };
  const composerRef = useRef<HTMLTextAreaElement>(null);

  // On another computer the requests name it; the daemon takes them there.
  const remote = where?.machine ?? null;
  const workspace = useStore(model.workspaceId);
  const target = useMemo(() => (remote ? { machine: remote, ...(workspace ? { workspace } : {}) } : {}), [remote, workspace]);

  // One follower per session: answers that come after the session changed or the pane went are never applied.
  useEffect(() => {
    const follower = new TranscriptFollower(
      {
        ask: (after) => model.transport.request('session.transcript', { session: session.id, ...target, ...(after ? { after } : {}) }),
        onState: setState,
        onProblem: setProblem,
        describe: explainError,
      },
      remote ? REMOTE_FOLLOW_TIMING : FOLLOW_TIMING,
    );
    followerRef.current = follower;
    setState(emptyTranscript);
    setProblem(null);
    follower.setActive(activeRef.current.visible, activeRef.current.connected);
    follower.start();
    return () => {
      follower.dispose();
      if (followerRef.current === follower) followerRef.current = null;
    };
  }, [model, session.id, target, remote]);

  useEffect(() => {
    followerRef.current?.setActive(visible, connected);
  }, [visible, connected]);

  // An ended session's conversation is read once more and then left alone: nothing is added to it, and after its
  // smurg started again the daemon does not know it any more.
  const ended = session.status === 'exited';
  useEffect(() => {
    if (ended) followerRef.current?.finish();
  }, [ended, model, session.id]);

  // The status changed (it ended a turn, took a prompt, waits in its terminal): read at once.
  const status = session.status;
  const firstStatus = useRef(true);
  useEffect(() => {
    if (firstStatus.current) {
      firstStatus.current = false;
      return;
    }
    followerRef.current?.poke();
  }, [status]);

  // The focused pane's prompt field has the keyboard, by the rule terminals follow (keyboard.ts).
  const home = useStore(keyboardHome);
  useEffect(() => {
    if (!focused || !visible) return;
    const frame = requestAnimationFrame(() => {
      if (mayTakeKeyboard(document)) composerRef.current?.focus();
    });
    return () => cancelAnimationFrame(frame);
  }, [focused, visible, keyboardRequest, home]);

  const send = async (text: string): Promise<boolean> => {
    try {
      const result = await model.transport.request('session.prompt', { session: session.id, text, ...target });
      followerRef.current?.setPrompts(result.prompts, result.listens === true);
      followerRef.current?.poke();
      return true;
    } catch (error) {
      notify(t('transcript.sendFailed', { message: explainError(error) }), 'error');
      return false;
    }
  };

  const takeBack = (prompt: AppPrompt): void => {
    model.transport
      .request('session.prompt.drop', { session: session.id, id: prompt.id, ...target })
      .then((result) => followerRef.current?.setPrompts(result.prompts, result.listens === true))
      .catch((error: unknown) => notify(t('transcript.takeBackFailed', { message: explainError(error) }), 'error'))
      .finally(() => followerRef.current?.poke());
  };

  const exited = status === 'exited';
  const agentKind = sessionAgent(session) ?? 'claude';
  const agent = AGENT_NAME[agentKind];
  const waiting = state.prompts.some(promptWaits);
  const offReason: string | null = exited
    ? t('transcript.offEnded', { agent })
    : !connected
      ? t('transcript.offDisconnected')
      : where && !where.mayPrompt
        ? t('transcript.offNoAgentRole', { machine: where.machineName, member: where.ownerName, you: shellWord(where.youName) })
        : null;
  const waitNote: string | null = !waiting || exited ? null : status === 'working' ? t('transcript.waitsTurn') : status === 'waiting' ? t('transcript.waitsAnswer') : status === 'idle' ? idleNote(t, agentKind, state.listens, agent) : null;

  return (
    <div className="tr">
      <Feed state={state} name={name} agent={agent} where={where} onTakeBack={takeBack} canTakeBack={connected && !exited} />
      <div className="tr-foot">
        {problem && !ended && (
          <p className="tr-note tr-note-problem" role="status">
            {t('transcript.readFailed', { message: problem })}
          </p>
        )}
        {waitNote && (
          <p className="tr-note tr-note-attn" role="status">
            {waitNote}
          </p>
        )}
        <Composer inputRef={composerRef} label={t('transcript.composerLabel', { name })} offReason={offReason} onSend={send} />
        <p className="tr-note tr-about">{where && !where.mine ? t('transcript.aboutRemote', { agent, member: where.ownerName, machine: where.machineName }) : t('transcript.about', { agent })}</p>
      </div>
    </div>
  );
}

function Feed({
  state,
  name,
  agent,
  where,
  onTakeBack,
  canTakeBack,
}: {
  state: TranscriptState;
  name: string;
  agent: string;
  where: RemoteWhere | null;
  onTakeBack: (prompt: AppPrompt) => void;
  canTakeBack: boolean;
}) {
  const t = useT();
  const rows = useMemo(() => feedRows(state.entries, state.prompts), [state.entries, state.prompts]);
  const ref = useRef<HTMLDivElement>(null);
  const atBottom = useRef(true);
  /** The first row in view and how far below the top of the view it starts, while the reader scrolled up. */
  const anchor = useRef<{ key: string; delta: number } | null>(null);

  const onScroll = (): void => {
    const el = ref.current;
    if (!el) return;
    atBottom.current = el.scrollHeight - el.scrollTop - el.clientHeight <= BOTTOM_SLACK;
    anchor.current = null;
    if (atBottom.current) return;
    for (const row of el.querySelectorAll<HTMLElement>('[data-row]')) {
      if (row.offsetTop + row.offsetHeight > el.scrollTop) {
        anchor.current = { key: row.dataset['row'] ?? '', delta: row.offsetTop - el.scrollTop };
        break;
      }
    }
  };

  // At the bottom: follow what comes. Scrolled up: keep the row that was in view where it was (older rows may have
  // been dropped above it).
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    if (atBottom.current) {
      el.scrollTop = el.scrollHeight;
      return;
    }
    const keep = anchor.current;
    if (!keep) return;
    const row = [...el.querySelectorAll<HTMLElement>('[data-row]')].find((r) => r.dataset['row'] === keep.key);
    if (row) el.scrollTop = row.offsetTop - keep.delta;
  }, [rows]);

  let empty: string | null = null;
  if (!state.loaded) empty = t('transcript.loading');
  else if (state.cursor === null && rows.length === 0) empty = t('transcript.unknownFile', { agent });
  else if (rows.length === 0) empty = t('transcript.nothingYet');

  return (
    <div className="tr-feed" ref={ref} onScroll={onScroll} role="log" aria-label={t('transcript.feedLabel', { name })} tabIndex={-1}>
      {state.earlier && <p className="tr-note tr-earlier">{t('transcript.earlier')}</p>}
      {empty && <p className="tr-note tr-empty">{empty}</p>}
      {state.loaded && state.cursor === null && rows.length > 0 && <p className="tr-note">{t('transcript.unknownFile', { agent })}</p>}
      {rows.map((row) =>
        row.type === 'item' ? (
          <ItemRow key={row.key} rowKey={row.key} entry={row.entry} agent={agent} />
        ) : (
          <PromptRow
            key={row.key}
            rowKey={row.key}
            prompt={row.prompt}
            author={promptAuthor(row.prompt, where)}
            onTakeBack={onTakeBack}
            canTakeBack={canTakeBack && mayTakeBack(row.prompt, where)}
          />
        ),
      )}
    </div>
  );
}

/**
 * Why a prompt waits while the session is idle: a registered Antigravity cannot be woken (it takes it when its next
 * turn ends); another agent with no hook that waits (`listens` false) takes it at the end of its next turn too.
 */
function idleNote(t: ReturnType<typeof useT>, kind: AgentKind, listens: boolean, agent: string): string | null {
  if (kind === 'antigravity') return t('transcript.waitsNoWake');
  return listens ? null : t('transcript.waitsNoHook', { agent });
}

function timeTitle(time: string | null | undefined): string | undefined {
  if (!time) return undefined;
  const ms = Date.parse(time);
  return Number.isFinite(ms) ? formatTime(ms) : undefined;
}

function Cut() {
  const t = useT();
  return (
    <span className="tr-cut" title={t('transcript.cutHint')}>
      {t('transcript.cut')}
    </span>
  );
}

function ItemRow({ entry, rowKey, agent }: { entry: TranscriptEntry; rowKey: string; agent: string }) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const { item } = entry;
  const title = timeTitle(item.time);
  if (item.kind === 'user' || item.kind === 'assistant') {
    return (
      <div className={cx('tr-row', 'tr-msg', `tr-${item.kind}`)} data-row={rowKey} title={title}>
        <span className="tr-label">{item.kind === 'user' ? t('transcript.user') : t('transcript.assistant', { agent })}</span>
        <p className="tr-text transcript-text">
          {item.text}
          {item.cut && <Cut />}
        </p>
      </div>
    );
  }
  if (item.kind === 'tool_use') {
    return (
      <div className="tr-row tr-tool" data-row={rowKey} title={title}>
        <button type="button" className={cx('tr-tool-line', open && 'tr-open')} aria-expanded={open} onClick={() => setOpen((o) => !o)}>
          <span className="tr-tool-name">{item.tool ?? '?'}</span>
          <code className="tr-tool-text">{item.text}</code>
        </button>
        {item.cut && open && <Cut />}
      </div>
    );
  }
  return (
    <details className={cx('tr-row', 'tr-result', item.error && 'tr-result-error')} data-row={rowKey} title={title}>
      <summary>{item.error ? t('transcript.resultError') : t('transcript.result')}</summary>
      <pre className="tr-result-text">
        {item.text}
        {item.cut && <Cut />}
      </pre>
    </details>
  );
}

function PromptRow({
  prompt,
  rowKey,
  author,
  onTakeBack,
  canTakeBack,
}: {
  prompt: AppPrompt;
  rowKey: string;
  /** Who wrote it, when not this person. */
  author: string | null;
  onTakeBack: (prompt: AppPrompt) => void;
  canTakeBack: boolean;
}) {
  const t = useT();
  const waits = promptWaits(prompt);
  return (
    <div className={cx('tr-row', 'tr-app', waits && 'tr-app-waits')} data-row={rowKey} title={formatTime(prompt.at_ms)}>
      <span className="tr-label">{author === null ? t('transcript.fromApp') : t('transcript.fromMember', { member: author })}</span>
      <p className="tr-text transcript-text">{prompt.text}</p>
      <span className="tr-app-state">
        {waits ? (
          <>
            <span>{t('transcript.promptWaits')}</span>
            <Button variant="ghost" size="sm" disabled={!canTakeBack} onClick={() => onTakeBack(prompt)}>
              {t('transcript.takeBack')}
            </Button>
          </>
        ) : (
          <span>{t('transcript.promptDelivered', { time: formatTime(prompt.delivered_ms as number) })}</span>
        )}
      </span>
    </div>
  );
}

/** The field for the next prompt: Enter sends, Shift+Enter makes a new line, nothing is sent while an input method composes. */
export function Composer({
  inputRef,
  label,
  offReason,
  onSend,
}: {
  inputRef?: RefObject<HTMLTextAreaElement | null>;
  label: string;
  /** Why nothing can be sent now; null when it can. */
  offReason: string | null;
  /** Resolves true when the prompt was taken (the field is cleared then). */
  onSend: (text: string) => Promise<boolean>;
}) {
  const t = useT();
  const [text, setText] = useState('');
  const [sending, setSending] = useState(false);
  const ownRef = useRef<HTMLTextAreaElement>(null);
  const ref = inputRef ?? ownRef;
  const size = useMemo(() => utf8Bytes(text), [text]);
  const tooLong = size > PROMPT_MAX_BYTES;
  const blank = text.trim() === '';
  const canSend = offReason === null && !sending && !blank && !tooLong;

  // The field grows with its text, up to COMPOSER_LINES lines.
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.style.height = 'auto';
    const style = getComputedStyle(el);
    const px = (value: string): number => parseFloat(value) || 0;
    const border = px(style.borderTopWidth) + px(style.borderBottomWidth);
    const max = (px(style.lineHeight) || 19) * COMPOSER_LINES + px(style.paddingTop) + px(style.paddingBottom) + border;
    if (el.scrollHeight > 0) el.style.height = `${Math.min(el.scrollHeight + border, max)}px`;
  }, [text, ref]);

  const submit = (): void => {
    if (!canSend) return;
    const sent = text;
    setSending(true);
    void onSend(sent).then((ok) => {
      setSending(false);
      if (ok) setText((now) => (now === sent ? '' : now));
    });
  };

  const onKeyDown = (event: ReactKeyboardEvent<HTMLTextAreaElement>): void => {
    // The app's shortcuts reach the window (App.tsx) untouched.
    if (isAppShortcut(event.nativeEvent)) return;
    const native = event.nativeEvent;
    if (!isSendKey({ key: event.key, shiftKey: event.shiftKey, altKey: event.altKey, ctrlKey: event.ctrlKey, metaKey: event.metaKey, isComposing: native.isComposing, keyCode: native.keyCode || event.keyCode })) return;
    event.preventDefault();
    submit();
  };

  return (
    <div className="tr-composer">
      <div className="tr-composer-row">
        <textarea
          ref={ref}
          className="input textarea tr-input"
          rows={1}
          aria-label={label}
          placeholder={t('transcript.placeholder')}
          value={text}
          disabled={offReason !== null}
          aria-invalid={tooLong || undefined}
          onChange={(event) => setText(event.target.value)}
          onKeyDown={onKeyDown}
          {...{ [PANE_KEYBOARD_ATTR]: '' }}
        />
        <Button variant="primary" size="sm" icon="reply" disabled={!canSend} onClick={submit} aria-label={t('transcript.send')} title={t('transcript.send')}>
          {t('transcript.send')}
        </Button>
      </div>
      {offReason && <p className="tr-note">{offReason}</p>}
      {tooLong && (
        <p className="tr-note tr-note-problem" role="alert">
          {t('transcript.tooLong', { size: formatBytes(size), max: formatBytes(PROMPT_MAX_BYTES) })}
        </p>
      )}
    </div>
  );
}
