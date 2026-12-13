// One session in a pane: attaches with session.attach, follows `output` by offset (TerminalFeed), types with
// session.input when this person may (this machine, or the `agent` role there, while that machine is reachable),
// resizes the PTY only for sessions on this machine, and for every other one renders at the PTY size the machine
// announces (SessionInfo.cols/rows, kept current by `sessions` events) and scales the terminal to fit. When the
// other machine goes offline the pane says so, stays read-only, and attaches again when it is back.
// A registered session (`external`: an agent started in its person's own terminal) has no terminal: the pane shows its
// conversation instead (TranscriptPane), on the computer it runs on and on every other one of the workspace that it is
// served to (DESIGN.md section 7a); where it is not, a line that says why and what to do.
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { textToBase64 } from '../api/base64.ts';
import { addressOf, canType, conversationAccess, findMachine, mayPrompt, type ConversationAccess } from '../api/adapters.ts';
import { AGENT_NAME, sessionAgent } from '../api/agents.ts';
import type { SessionInfo } from '../api/generated/index.ts';
import { toTransportError } from '../api/transport.ts';
import { useApp } from '../app/context.tsx';
import { TERMINAL_SELECTION_ATTR } from '../app/context-menu.ts';
import { isAppShortcut } from '../app/shortcuts.ts';
import { useT } from '../i18n/i18n.ts';
import { notify } from '../state/notices.ts';
import { useTheme } from '../state/prefs.ts';
import { useStore } from '../state/store.ts';
import type { PaneRef } from '../state/ui.ts';
import { Icon } from '../ui/icons.tsx';
import { confirmAction } from '../ui/confirm.tsx';
import { Badge, Button, IconButton, StatusGlyph, cx } from '../ui/kit.tsx';
import { keyboardHome, mayTakeKeyboard } from './keyboard.ts';
import { TerminalFeed } from './terminal-feed.ts';
import { TranscriptPane } from './TranscriptPane.tsx';
import { SCROLLBAR_GUTTER, contentBox, fitScale, naturalSize, planLocalSize, sameSize, type TerminalSize } from './terminal-fit.ts';
import { applyTerminalTheme, createViewerTerminal, type ViewerTerminal } from './xterm.ts';

const RESIZE_DEBOUNCE_MS = 120;

export function TerminalPane({
  pane,
  index,
  focused,
  keyboardRequest = 0,
  visible = true,
  count,
  onFocus,
  onClose,
}: {
  pane: PaneRef;
  index: number;
  focused: boolean;
  /** UiState.keyboardRequest while this pane is the focused one: a change gives it the keyboard. */
  keyboardRequest?: number;
  /** False while another view (code, settings) is shown: the pane stays, hidden, with its terminal and attachment. */
  visible?: boolean;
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
  const daemonApi = useStore(model.status, (s) => s?.api ?? 0);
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
  /** An agent its person started and registered: there is no terminal of it to show. */
  const own = session?.external === true;
  const mine = local || owner?.member.you === true;
  /** Whether its conversation can be shown here, and why not (this computer's smurg, the other one's, its setting). */
  const access = conversationAccess({ local, daemonApi, view: owner?.machine.grants_for_you, mine });
  /** Its conversation is shown instead of a terminal. */
  const conversation = own && access === 'shown';
  /** This person may write it prompts: the owner, or the agent role on that machine. */
  const prompts = local || mayPrompt(members, thisMachine, pane.machine);
  const you = members.find((m) => m.you);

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
    if (conversation || !host || !outer || !scaler) return;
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
    // Selected text keeps the webview's right-click menu (Copy) here; the page suppresses it otherwise (context-menu.ts).
    const onSelection = term.onSelectionChange(() => term.element?.setAttribute(TERMINAL_SELECTION_ATTR, term.hasSelection() ? 'true' : 'false'));

    // Size: this machine's PTY follows the pane; everyone else's terminal is scaled to it.
    let resizeTimer: ReturnType<typeof setTimeout> | null = null;
    let lastSent: TerminalSize | null = null;
    function layout(): void {
      if (disposed) return;
      const screen = host?.querySelector<HTMLElement>('.xterm-screen');
      if (!screen || !outer) return;
      const style = getComputedStyle(outer);
      const room = contentBox(outer.getBoundingClientRect(), {
        top: parseFloat(style.paddingTop) || 0,
        right: parseFloat(style.paddingRight) || 0,
        bottom: parseFloat(style.paddingBottom) || 0,
        left: parseFloat(style.paddingLeft) || 0,
      });
      if (room.width === 0 || room.height === 0) return;
      // The cells at scale 1, exact: xterm.js sets the screen's size in fractional px (whole device pixels), which
      // offsetWidth would round; getBoundingClientRect would include the scale this function sets.
      const cells = { width: parseFloat(screen.style.width) || screen.offsetWidth, height: parseFloat(screen.style.height) || screen.offsetHeight };
      const natural = naturalSize(cells);
      if (local && term.cols > 0 && term.rows > 0 && cells.width > 0) {
        const plan = planLocalSize(
          { width: room.width, height: room.height, cellWidth: cells.width / term.cols, cellHeight: cells.height / term.rows, reserveX: SCROLLBAR_GUTTER },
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
      setScale(fitScale(room, natural, !local));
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
      onSelection.dispose();
      offOutput();
      offReconnect();
      offConnection();
      feed.detach();
      viewer.dispose();
      viewerRef.current = null;
    };
    // The terminal is made once per session; theme and writability are applied by the effects above.
  }, [pane.machine, pane.session, local, conversation]);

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

  // The focused pane's terminal has the keyboard (keyboard.ts): when the person opens or picks a session, when the
  // pane appears (at start too), when the terminals view is shown again, and when a dialog closes; one frame later, so
  // that the dialog is gone, and never from a dialog or a field in use. Shows its cursor.
  const home = useStore(keyboardHome);
  useEffect(() => {
    if (!focused || !visible) return;
    const frame = requestAnimationFrame(() => {
      if (mayTakeKeyboard(document)) viewerRef.current?.term.focus();
    });
    return () => cancelAnimationFrame(frame);
  }, [focused, visible, keyboardRequest, home]);

  const focusTerminal = (): void => {
    onFocus();
    viewerRef.current?.term.focus();
  };

  const name = session ? addressOf(members, session) : pane.session;
  const agent = session ? sessionAgent(session) : null;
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
        <span className="pane-title" title={session?.title ? `${name}: ${session.title}` : name}>
          {/* The session's name tells panes apart: in a narrow pane the title, then the machine give way first. */}
          <span className="pane-name">
            {session ? (
              <>
                <span className="pane-machine">{name.slice(0, name.length - session.name.length)}</span>
                <span className="pane-session">{session.name}</span>
              </>
            ) : (
              <span className="pane-session">{name}</span>
            )}
          </span>
          {session?.title && <span className="pane-subtitle">{session.title}</span>}
        </span>
        {session && (
          <span className="pane-where">
            <Icon name="branch" size={12} />
            {session.branch ?? session.folder}
          </span>
        )}
        {session?.kind === 'shell' && <Badge>{t('session.kindShell')}</Badge>}
        {agent && agent !== 'claude' && <Badge>{AGENT_NAME[agent]}</Badge>}
        {own && <Badge>{t('session.kindOwn')}</Badge>}
        {!writable && session && !own && !exited && machineOnline && (
          <span className="pane-readonly" title={t('terminal.readOnlyHint', { member: owner?.member.name ?? '' })}>
            <Icon name="eye" size={12} />
            {t('terminal.watchOnly')}
          </span>
        )}
        {!local && !own && <span className="pane-scale">{t('terminal.scaled', { percent: Math.round(scale * 100) })}</span>}
        <span className="pane-actions">
          {local && session && !own && !exited && (
            <Button
              variant="ghost"
              size="sm"
              icon="power"
              className="pane-end danger-hover"
              aria-label={t('terminal.endSession')}
              title={t('terminal.endSessionHint', { name })}
              onClick={() => {
                void confirmAction({ title: t('terminal.endConfirm', { name }), body: t('terminal.endConfirmBody'), confirm: t('terminal.endSession'), danger: true }).then((yes) => {
                  if (yes) model.closeSession(session.id).catch((error: unknown) => notify(toTransportError(error).message, 'error'));
                });
              }}
            >
              {t('terminal.endSession')}
            </Button>
          )}
          <IconButton icon="close" label={t('terminal.closePane')} onClick={onClose} />
        </span>
      </header>
      {conversation && session ? (
        <div className="pane-body pane-body-transcript">
          <TranscriptPane
            session={session}
            name={name}
            connected={connected}
            visible={visible}
            focused={focused}
            keyboardRequest={keyboardRequest}
            where={
              local
                ? null
                : {
                    machine: pane.machine,
                    machineName: owner?.machine.name ?? pane.machine.slice(0, 8),
                    ownerName: owner?.member.name ?? '',
                    mine,
                    mayPrompt: prompts,
                    youName: you?.name ?? '',
                    youId: you?.user_id ?? null,
                  }
            }
          />
          {!connected && <div className="pane-overlay pane-overlay-top">{t('terminal.reconnecting')}</div>}
        </div>
      ) : (
        <div className="pane-body" ref={outerRef} onClick={focusTerminal}>
          <div className="term-scaler" ref={scalerRef} style={{ transform: scale === 1 ? undefined : `scale(${scale})` }}>
            <div className="term-host" ref={hostRef} />
          </div>
          {!connected && <div className="pane-overlay">{t('terminal.reconnecting')}</div>}
          {own && connected && !exited && (
            <div className="pane-overlay" role="status">
              {ownTerminalNote(t, access, { agent: AGENT_NAME[agent ?? 'claude'], member: owner?.member.name ?? '', machine: owner?.machine.name ?? pane.machine.slice(0, 8) })}
            </div>
          )}
          {problem && !own && connected && machineOnline && !exited && (
            <div className="pane-overlay pane-overlay-error" role="status">
              {t('terminal.attachFailed', { message: problem })}
            </div>
          )}
        </div>
      )}
      {!(conversation && session) && (
        <PaneFoot
          session={session}
          writable={writable}
          local={local}
          ownerName={owner?.member.name ?? ''}
          machineName={owner?.machine.name ?? ''}
          machineOnline={machineOnline}
          restarted={lostWithMachine && exited && machineOnline}
        />
      )}
    </section>
  );
}

/**
 * Why a registered session shows no conversation here, and what to do: an older smurg on this computer (update it);
 * an older smurg on the other one (update it there; on another computer of the same person, open that computer);
 * the other computer's owner does not share conversations.
 */
function ownTerminalNote(t: ReturnType<typeof useT>, access: ConversationAccess, where: { agent: string; member: string; machine: string }): string {
  switch (access) {
    case 'open_computer':
      return t('terminal.ownOtherComputer', { agent: where.agent, machine: where.machine });
    case 'update_there':
      return t('terminal.ownRemoteOld', where);
    case 'not_shared':
      return t('terminal.ownNotShared', where);
    case 'update_here':
    case 'shown':
      return `${t('terminal.ownTerminal', { agent: where.agent, member: where.member })} ${t('terminal.ownUpdate')}`;
  }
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
  if (local && session.status === 'starting') return <p className="pane-foot pane-foot-attn">{t('terminal.trustHint', { agent: AGENT_NAME[sessionAgent(session) ?? 'claude'] })}</p>;
  if (session.external) return null;
  if (!writable)
    return (
      <p className="pane-foot">
        <Icon name="lock" size={12} /> {t('terminal.readOnlyNote', { member: ownerName })}
      </p>
    );
  return null;
}
