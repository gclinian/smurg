// Tasks given and received, newest first, with their state as a word and a mark (never colour alone).
import { useState } from 'react';
import { findMachine } from '../api/adapters.ts';
import type { Task, TaskState } from '../api/generated/index.ts';
import { useApp } from '../app/context.tsx';
import { useT, type Key } from '../i18n/i18n.ts';
import { useStore } from '../state/store.ts';
import { formatAgo } from '../ui/format.ts';
import { Badge, Empty, cx } from '../ui/kit.tsx';

const STATE: Record<TaskState, { key: Key; tone: 'neutral' | 'accent' | 'warn' | 'ok' | 'bad'; mark: string }> = {
  offered: { key: 'taskState.offered', tone: 'neutral', mark: '…' },
  held: { key: 'taskState.held', tone: 'warn', mark: '!' },
  refused: { key: 'taskState.refused', tone: 'bad', mark: '×' },
  running: { key: 'taskState.running', tone: 'accent', mark: '▸' },
  done: { key: 'taskState.done', tone: 'ok', mark: '✓' },
  failed: { key: 'taskState.failed', tone: 'bad', mark: '✗' },
  lost: { key: 'taskState.lost', tone: 'bad', mark: '?' },
};

export function TaskStateBadge({ state }: { state: TaskState }) {
  const t = useT();
  const s = STATE[state];
  return (
    <Badge tone={s.tone}>
      <span aria-hidden="true">{s.mark}</span> {t(s.key)}
    </Badge>
  );
}

export function TasksPanel() {
  const { model } = useApp();
  const t = useT();
  const tasks = useStore(model.tasks);
  const sorted = [...tasks].sort((a, b) => b.updated_at - a.updated_at);
  return (
    <div className="panel" aria-labelledby="tasks-title">
      <header className="panel-head">
        <h2 id="tasks-title">{t('tasks.title')}</h2>
      </header>
      {sorted.length === 0 ? (
        <Empty icon="tasks" title={t('tasks.emptyTitle')}>
          <p>{t('tasks.emptyBody')}</p>
        </Empty>
      ) : (
        <ul className="task-list">
          {sorted.map((task) => (
            <li key={task.id}>
              <TaskRow task={task} />
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

function TaskRow({ task }: { task: Task }) {
  const { model } = useApp();
  const t = useT();
  const members = useStore(model.roster, (r) => r.members);
  const [open, setOpen] = useState(false);
  const machine = findMachine(members, task.on_machine)?.machine.name ?? task.on_machine.slice(0, 8);
  return (
    <article className={cx('task', open && 'task-open')}>
      <button type="button" className="task-row" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span className="task-top">
          <span className="task-title">{task.title}</span>
          <TaskStateBadge state={task.state} />
        </span>
        <span className="task-bottom">
          {/* The addresses give way (an ellipsis, whole in the tooltip); the time is always shown. */}
          <span className="task-route" title={`${task.from} → ${task.session ?? machine}`}>
            <span className="mono">{task.from}</span> → <span className="mono">{task.session ?? machine}</span>
          </span>
          <time className="task-time muted">{formatAgo(task.updated_at)}</time>
        </span>
      </button>
      {open && (
        <div className="task-detail">
          <h4>{t('tasks.spec')}</h4>
          <pre className="card-text">{task.spec}</pre>
          <p className="card-meta">{task.worktree === 'current' ? t('inbox.taskWhereCurrent') : t('inbox.taskWhereNew', { name: task.worktree.replace(/^new:/, '') })}</p>
          {task.result && (
            <>
              <h4>{task.result.outcome === 'succeeded' ? t('tasks.resultSucceeded') : t('tasks.resultFailed')}</h4>
              <pre className="card-text">{task.result.body}</pre>
            </>
          )}
          <p className="card-meta mono">{task.id}</p>
        </div>
      )}
    </article>
  );
}
