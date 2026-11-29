// One session in a pane: attaches with session.attach, follows `output` by offset (TerminalFeed), types with
// session.input when this person may (this machine, or the `agent` role there, while that machine is reachable),
// resizes the PTY only for sessions on this machine, and for every other one renders at the PTY size the machine
// announces (SessionInfo.cols/rows, kept current by `sessions` events) and scales the terminal to fit. When the
// other machine goes offline the pane says so, stays read-only, and attaches again when it is back.
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { textToBase64 } from '../api/base64.ts';
import { addressOf, canType, findMachine } from '../api/adapters.ts';
import type { SessionInfo } from '../api/generated/index.ts';
import { toTransportError } from '../api/transport.ts';
import { useApp } from '../app/context.tsx';
import { isAppShortcut } from '../app/shortcuts.ts';
import { useT } from '../i18n/i18n.ts';
import { notify } from '../state/notices.ts';
import { useTheme } from '../state/prefs.ts';
import { useStore } from '../state/store.ts';
import type { PaneRef } from '../state/ui.ts';
import { Icon } from '../ui/icons.tsx';
import { Badge, IconButton, StatusGlyph, cx } from '../ui/kit.tsx';
import { TerminalFeed } from './terminal-feed.ts';
import { fitScale, planLocalSize, sameSize, type TerminalSize } from './terminal-fit.ts';
import { applyTerminalTheme, createViewerTerminal, type ViewerTerminal } from './xterm.ts';

const RESIZE_DEBOUNCE_MS = 120;

export function TerminalPane({
  pane,
  index,
  focused,
  count,
  onFocus,
  onClose,
}: {
  pane: PaneRef;
  index: number;
  focused: boolean;
  count: number;
  onFocus: () => void;
  onClose: () => void;
}) {
  const { model, openLink } = useApp();
  const t = useT();
  const theme = useTheme();
  const listed = useStore(model.sessions, (all) => all[pane.machine]?.find((s) => s.id === pane.session) ?? null);
  const seen = useStore(model.seenSessions, (all) => all[pane.machine]?.find((s) => s.id === pane.session) ?? null);
  const members = useStore(model.roster, (r) => r.members);
  const thisMachine = useStore(model.status, (s) => s?.machine_id ?? null);
  const connected = useStore(model.connection, (c) => c.state === 'connected');
  const local = pane.machine === thisMachine;
  const owner = findMachine(members, pane.machine);
  const machineOnline = local || (owner?.machine.online ?? false);
  // An offline machine lists nothing: show the session as it was last seen.
  const session = listed ?? (machineOnline ? null : seen);
  const writable = session && machineOnline ? canType(members, thisMachine, session) : false;
  /** The session was live when its machine went offline: if it comes back `exited`, its smurg restarted. */
  const [lostWithMachine, setLostWithMachine] = useState(() => !local && !machineOnline && session !== null && session.status !== 'exited');
  const sizeRef = useRef<TerminalSize | null>(null);
  sizeRef.current = session && session.cols > 0 && session.rows > 0 ? { cols: session.cols, rows: session.rows } : null;
  const feedRef = useRef<{ reattach: () => void } | null>(null);

  const outerRef = useRef<HTMLDivElement>(null);
  const scalerRef = useRef<HTMLDivElement>(null);
  const hostRef = useRef<HTMLDivElement>(null);
  const viewerRef = useRef<ViewerTerminal | null>(null);
  const writableRef = useRef(writable);
  writableRef.current = writable;
  const kindRef = useRef(session?.kind ?? 'claude');
  kindRef.current = session?.kind ?? kindRef.current;
  const [scale, setScale] = useState(1);
  const [problem, setProblem] = useState<string | null>(null);

  useEffect(() => {
    const viewer = viewerRef.current;
    if (!viewer) return;
    viewer.term.options.disableStdin = !writable;
  }, [writable]);

  useEffect(() => {
    if (viewerRef.current) applyTerminalTheme(viewerRef.current.term, theme);
  }, [theme]);

  useLayoutEffect(() => {
    const host = hostRef.current;
    const outer = outerRef.current;
    const scaler = scalerRef.current;
    if (!host || !outer || !scaler) return;
    let disposed = false;
    const viewer = createViewerTerminal(host, { theme, onLink: openLink, readOnly: !writableRef.current });
    viewerRef.current = viewer;
    const term = viewer.term;
    let ptySize: TerminalSize | null = null;
    // Another machine's terminal: its PTY size, as announced, before any byte is drawn (a tail has no size).
    const announced = sizeRef.current;
    if (!local && announced) {
      ptySize = announced;
      viewer.resize(announced.cols, announced.rows);
    }

    const target = (): Record<string, unknown> => ({ ...model.machineParam(pane.machine), session: pane.session });
    const feed = new TerminalFeed(
      {
        snapshot(data, cols, rows) {
          ptySize = { cols, rows };
          viewer.applySnapshot(data, cols, rows);
          queueMicrotask(layout);
        },
        write(data) {
          viewer.write(data);
        },
      },
      {
        attach: (have) =>
          model.transport.request('session.attach', {
            ...(target() as { session: string }),
            ...(have === null ? {} : { have_offset: have }),
          }),
        detach: () => {
          void model.transport.request('session.detach', target() as { session: string }).catch(() => {});
        },
      },
      {
        onAttached: () => setProblem(null),
        onError: (error) => setProblem(toTransportError(error).message),
      },
    );
    const attach = (): void => {
      feed.attach().catch(() => {});
    };

    // Input: one session.input at a time, everything typed meanwhile goes in the next one (keeps the order).
    let queued = '';
    let sending = false;
    const flushInput = (): void => {
      if (sending || queued === '' || disposed) return;
      const data = queued;
      queued = '';
      sending = true;
      model.transport
        .request('session.input', { ...(target() as { session: string }), data: textToBase64(data) })
        .catch((error: unknown) => notify(t('terminal.inputFailed', { message: toTransportError(error).message }), 'error'))
        .finally(() => {
          sending = false;
          flushInput();
        });
    };
    const onData = term.onData((data) => {
      if (!writableRef.current) return;
      queued += data;
      flushInput();
    });
    // App shortcuts pass through the terminal to the window.
    term.attachCustomKeyEventHandler((event) => !isAppShortcut(event));

    // Size: this machine's PTY follows the pane; everyone else's terminal is scaled to it.
    let resizeTimer: ReturnType<typeof setTimeout> | null = null;
    let lastSent: TerminalSize | null = null;
    function layout(): void {
      if (disposed) return;
      const screen = host?.querySelector<HTMLElement>('.xterm-screen');
      const box = outer?.getBoundingClientRect();
      if (!screen || !box || box.width === 0 || box.height === 0) return;
      const natural = { width: screen.offsetWidth, height: screen.offsetHeight };
      if (local && term.cols > 0 && term.rows > 0 && natural.width > 0) {
        const plan = planLocalSize(
          { width: box.width, height: box.height, cellWidth: natural.width / term.cols, cellHeight: natural.height / term.rows, reserveX: 12 },
          kindRef.current,
        );
        if (plan && !sameSize(plan, ptySize) && !sameSize(plan, lastSent)) {
          if (resizeTimer) clearTimeout(resizeTimer);
          resizeTimer = setTimeout(() => {
            lastSent = plan;
            ptySize = plan;
            viewer.resize(plan.cols, plan.rows);
            void model.transport.request('session.resize', { session: pane.session, cols: plan.cols, rows: plan.rows }).catch(() => {});
            queueMicrotask(layout);
          }, RESIZE_DEBOUNCE_MS);
        }
      }
      setScale(fitScale(box, natural, !local));
    }
    const observer = typeof ResizeObserver === 'function' ? new ResizeObserver(() => layout()) : null;
    observer?.observe(outer);
    const onRender = term.onRender(() => layout());

    const offOutput = model.onOutput(pane.machine, pane.session, (output) => feed.output(output));
    const offReconnect = model.onReconnect(() => {
      feed.connectionLost();
      attach();
    });
    const offConnection = model.connection.subscribe(() => {
      if (model.connection.get().state !== 'connected') feed.connectionLost();
    });
    if (model.connection.get().state === 'connected') attach();
    feedRef.current = {
      reattach: () => {
        feed.connectionLost();
        if (model.connection.get().state === 'connected') attach();
      },
    };

    return () => {
      feedRef.current = null;
      disposed = true;
      if (resizeTimer) clearTimeout(resizeTimer);
      observer?.disconnect();
      onRender.dispose();
      onData.dispose();
      offOutput();
      offReconnect();
      offConnection();
      feed.detach();
      viewer.dispose();
      viewerRef.current = null;
    };
    // The terminal is made once per session; theme and writability are applied by the effects above.
  }, [pane.machine, pane.session, local]);

  // Another machine's PTY was resized there (the `sessions` event): render at its size, the scale follows.
  const remoteCols = !local ? (session?.cols ?? 0) : 0;
  const remoteRows = !local ? (session?.rows ?? 0) : 0;
  useEffect(() => {
    const viewer = viewerRef.current;
    if (!viewer || remoteCols <= 0 || remoteRows <= 0) return;
    if (viewer.term.cols !== remoteCols || viewer.term.rows !== remoteRows) viewer.resize(remoteCols, remoteRows);
  }, [remoteCols, remoteRows]);

  // The other machine went away and came back: the daemon dropped the attachment with the channel, attach again.
  const status = session?.status ?? null;
  const wasOnline = useRef(machineOnline);
  useEffect(() => {
    const before = wasOnline.current;
    wasOnline.current = machineOnline;
    if (local || before === machineOnline) return;
    if (!machineOnline) {
      if (status !== null && status !== 'exited') setLostWithMachine(true);
      return;
    }
    if (status !== 'exited') feedRef.current?.reattach();
  }, [local, machineOnline, status]);

  const focusTerminal = (): void => {
    onFocus();
    viewerRef.current?.term.focus();
  };

  const name = session ? addressOf(members, session) : pane.session;
  const exited = session?.status === 'exited';
  return (
    <section
      className={cx('pane', focused && count > 1 && 'pane-focused')}
      aria-label={t('terminal.paneLabel', { name, n: index + 1 })}
      onMouseDown={onFocus}
      data-pane={index}
    >
      <header className="pane-head">
        {session && <StatusGlyph status={session.status} withLabel />}
        <span className="pane-title" title={session?.title ?? undefined}>
          <span className="pane-name">{name}</span>
          {session?.title && <span className="pane-subtitle">{session.title}</span>}
        </span>
        {session && (
          <span className="pane-where">
            <Icon name="branch" size={12} />
            {session.branch ?? session.folder}
          </span>
        )}
        {session?.kind === 'shell' && <Badge>{t('session.kindShell')}</Badge>}
        {!writable && session && !exited && machineOnline && (
          <span className="pane-readonly" title={t('terminal.readOnlyHint', { member: owner?.member.name ?? '' })}>
            <Icon name="eye" size={12} />
            {t('terminal.watchOnly')}
          </span>
        )}
        {!local && <span className="pane-scale">{t('terminal.scaled', { percent: Math.round(scale * 100) })}</span>}
        <span className="pane-actions">
          {local && session && !exited && (
            <IconButton
              icon="close"
              className="danger-hover"
              label={t('terminal.endSession')}
              onClick={() => {
                if (!window.confirm(t('terminal.endConfirm', { name }))) return;
                model.closeSession(session.id).catch((error: unknown) => notify(toTransportError(error).message, 'error'));
              }}
            />
          )}
          <IconButton icon="split" label={t('terminal.closePane')} onClick={onClose} />
        </span>
      </header>
      <div className="pane-body" ref={outerRef} onClick={focusTerminal}>
        <div className="term-scaler" ref={scalerRef} style={{ transform: scale === 1 ? undefined : `scale(${scale})` }}>
          <div className="term-host" ref={hostRef} />
        </div>
        {!connected && <div className="pane-overlay">{t('terminal.reconnecting')}</div>}
        {problem && connected && machineOnline && !exited && (
          <div className="pane-overlay pane-overlay-error" role="status">
            {t('terminal.attachFailed', { message: problem })}
          </div>
        )}
      </div>
      <PaneFoot
        session={session}
        writable={writable}
        local={local}
        ownerName={owner?.member.name ?? ''}
        machineName={owner?.machine.name ?? ''}
        machineOnline={machineOnline}
        restarted={lostWithMachine && exited && machineOnline}
      />
    </section>
  );
}

function PaneFoot(props: { session: SessionInfo | null; writable: boolean; local: boolean; ownerName: string; machineName: string; machineOnline: boolean; restarted: boolean }) {
  const { session, writable, local, ownerName, machineName, machineOnline, restarted } = props;
  const t = useT();
  if (!session) return <p className="pane-foot">{t('terminal.gone')}</p>;
  if (restarted) return <p className="pane-foot pane-foot-attn">{t('terminal.endedRestart', { machine: machineName })}</p>;
  if (session.status === 'exited') return <p className="pane-foot">{t('terminal.ended')}</p>;
  if (!machineOnline)
    return (
      <p className="pane-foot pane-foot-attn">
        <Icon name="lock" size={12} /> {t('terminal.machineOffline', { machine: machineName })}
      </p>
    );
  if (local && session.status === 'starting') return <p className="pane-foot pane-foot-attn">{t('terminal.trustHint')}</p>;
  if (!writable)
    return (
      <p className="pane-foot">
        <Icon name="lock" size={12} /> {t('terminal.readOnlyNote', { member: ownerName })}
      </p>
    );
  return null;
}
