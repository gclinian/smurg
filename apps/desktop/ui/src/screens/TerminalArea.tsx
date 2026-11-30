// One to four terminals side by side; the hero of the screen.
import { useApp } from '../app/context.tsx';
import { shortcutText } from '../app/shortcuts.ts';
import { useT } from '../i18n/i18n.ts';
import { useStore } from '../state/store.ts';
import { closePane, focusPane } from '../state/ui.ts';
import { TerminalPane } from '../terminal/TerminalPane.tsx';
import { Button, Empty, Kbd } from '../ui/kit.tsx';

/**
 * `visible` false: another view is shown. The panes stay mounted (hidden) with their terminals and attachments, so
 * coming back needs no new snapshot: the daemon's screen cuts lines that a narrower PTY made too long, xterm.js
 * re-wraps them. A hidden pane measures zero and sends no resize; it is laid out again when shown.
 */
export function TerminalArea({ visible = true }: { visible?: boolean }) {
  const { ui, model } = useApp();
  const t = useT();
  const panes = useStore(ui, (s) => s.panes);
  const focused = useStore(ui, (s) => s.focused);
  const keyboardRequest = useStore(ui, (s) => s.keyboardRequest);
  const hasWorkspace = useStore(model.workspaceId, (id) => id !== null);
  if (panes.length === 0) {
    return (
      <div className="terminals terminals-empty" hidden={!visible}>
        <Empty icon="terminal" title={t('terminals.emptyTitle')}>
          <p>{t('terminals.emptyBody')}</p>
          <p className="empty-keys">
            <Kbd>{shortcutText('KeyN')}</Kbd> {t('shortcut.newSession')} · <Kbd>{shortcutText('KeyI')}</Kbd> {t('shortcut.inbox')}
          </p>
          {hasWorkspace && (
            <Button variant="primary" icon="plus" onClick={() => ui.set((s) => ({ ...s, newSession: { open: true, machine: null } }))}>
              {t('session.new')}
            </Button>
          )}
        </Empty>
      </div>
    );
  }
  return (
    <div className="terminals" data-count={panes.length} hidden={!visible}>
      {panes.map((pane, index) => (
        <TerminalPane
          key={`${pane.machine}/${pane.session}`}
          pane={pane}
          index={index}
          count={panes.length}
          focused={index === focused}
          keyboardRequest={index === focused ? keyboardRequest : 0}
          visible={visible}
          onFocus={() => {
            if (ui.get().focused !== index) ui.set((s) => focusPane(s, index, { keyboard: false }));
          }}
          onClose={() => ui.set((s) => closePane(s, index))}
        />
      ))}
    </div>
  );
}
