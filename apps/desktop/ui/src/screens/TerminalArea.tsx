// One to four terminals side by side; the hero of the screen.
import { useApp } from '../app/context.tsx';
import { shortcutText } from '../app/shortcuts.ts';
import { useT } from '../i18n/i18n.ts';
import { useStore } from '../state/store.ts';
import { closePane, focusPane } from '../state/ui.ts';
import { TerminalPane } from '../terminal/TerminalPane.tsx';
import { Button, Empty, Kbd } from '../ui/kit.tsx';

export function TerminalArea() {
  const { ui, model } = useApp();
  const t = useT();
  const panes = useStore(ui, (s) => s.panes);
  const focused = useStore(ui, (s) => s.focused);
  const keyboardRequest = useStore(ui, (s) => s.keyboardRequest);
  const hasWorkspace = useStore(model.workspaceId, (id) => id !== null);
  if (panes.length === 0) {
    return (
      <div className="terminals terminals-empty">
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
    <div className="terminals" data-count={panes.length}>
      {panes.map((pane, index) => (
        <TerminalPane
          key={`${pane.machine}/${pane.session}`}
          pane={pane}
          index={index}
          count={panes.length}
          focused={index === focused}
          keyboardRequest={index === focused ? keyboardRequest : 0}
          onFocus={() => {
            if (ui.get().focused !== index) ui.set((s) => focusPane(s, index, { keyboard: false }));
          }}
          onClose={() => ui.set((s) => closePane(s, index))}
        />
      ))}
    </div>
  );
}
