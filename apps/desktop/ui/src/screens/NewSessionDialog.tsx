// New session: an agent (Claude Code, Codex or Antigravity, the ones the computer has) or a shell, on this machine or
// on a machine where this person has the `agent` role, with an optional name, title (Claude Code only) and worktree
// (an existing one, or a new one made first).
import { useEffect, useState, type FormEvent } from 'react';
import { machinesOf, roleOn } from '../api/adapters.ts';
import { AGENTS, AGENT_COMMAND, AGENT_NAME, agentsOf, defaultAgentOf, hasAgents } from '../api/agents.ts';
import type { AgentKind, MachineId, SessionInfo, WorktreeInfo } from '../api/generated/index.ts';
import { toTransportError } from '../api/transport.ts';
import { useApp } from '../app/context.tsx';
import { useT } from '../i18n/i18n.ts';
import { useStore } from '../state/store.ts';
import { openSession } from '../state/ui.ts';
import { Button, Dialog, Field, Segmented, Select, TextInput } from '../ui/kit.tsx';

const NAME = /^[A-Za-z0-9][A-Za-z0-9._-]{0,39}$/;

/** What the new session runs: an agent or a shell. */
export type SessionChoice = AgentKind | 'shell';

/**
 * The name the daemon gives a session started without one: `claude-`, `codex-`, `agy-` or `shell-` and one more than
 * the highest number of that form among the machine's sessions, ended ones too (smurg-daemon sessions.rs).
 */
export function defaultName(choice: SessionChoice, sessions: readonly SessionInfo[]): string {
  const prefix = `${choice === 'shell' ? 'shell' : AGENT_COMMAND[choice]}-`;
  let max = 0;
  for (const s of sessions) {
    if (!s.name.startsWith(prefix)) continue;
    const rest = s.name.slice(prefix.length);
    if (/^\d+$/.test(rest)) max = Math.max(max, Number(rest));
  }
  return `${prefix}${max + 1}`;
}
const NEW_WORKTREE = '\u0000new';

export function NewSessionDialog() {
  const { ui } = useApp();
  const state = useStore(ui, (s) => s.newSession);
  if (!state.open) return null;
  return <NewSessionForm initialMachine={state.machine} onClose={() => ui.set((s) => ({ ...s, newSession: { open: false, machine: null } }))} />;
}

function NewSessionForm({ initialMachine, onClose }: { initialMachine: MachineId | null; onClose: () => void }) {
  const { model, ui } = useApp();
  const t = useT();
  const members = useStore(model.roster, (r) => r.members);
  const thisMachine = useStore(model.status, (s) => s?.machine_id ?? null);
  const status = useStore(model.status);
  const targets = machinesOf(members).filter(({ machine }) => machine.online && roleOn(members, thisMachine, machine.machine_id) === 'agent');
  const [machine, setMachine] = useState<MachineId>(initialMachine ?? targets.find(({ machine: m }) => m.machine_id === thisMachine)?.machine.machine_id ?? targets[0]?.machine.machine_id ?? '');
  const machineSessions = useStore(model.sessions, (all) => all[machine]);
  // The agents offered: this computer's (its status says which it found); another machine's are not known here, so
  // all three when this daemon can ask for them (that machine says so when it lacks one), else only Claude Code.
  const local = machine === thisMachine;
  const offered: readonly AgentKind[] = local ? agentsOf(status) : hasAgents(status) ? AGENTS : ['claude'];
  const preselect: AgentKind = local ? defaultAgentOf(status) : 'claude';
  const [picked, setPicked] = useState<SessionChoice>(preselect);
  const choice: SessionChoice = picked === 'shell' || offered.includes(picked) ? picked : preselect;
  const agent = choice === 'shell' ? null : choice;
  const [name, setName] = useState('');
  const [title, setTitle] = useState('');
  const [worktree, setWorktree] = useState('');
  const [newWorktree, setNewWorktree] = useState('');
  const [worktrees, setWorktrees] = useState<readonly WorktreeInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let live = true;
    setWorktrees(null);
    setWorktree('');
    model.transport
      .request('worktree.list', { ...model.machineParam(machine) })
      .then((r) => live && setWorktrees(r.worktrees))
      .catch(() => live && setWorktrees([]));
    return () => {
      live = false;
    };
  }, [machine, model]);

  const nameError = name !== '' && !NAME.test(name) ? t('session.nameInvalid') : null;
  const worktreeError = worktree === NEW_WORKTREE && newWorktree !== '' && !NAME.test(newWorktree) ? t('session.nameInvalid') : null;

  const submit = async (event: FormEvent): Promise<void> => {
    event.preventDefault();
    if (nameError || worktreeError || busy) return;
    setBusy(true);
    setError(null);
    try {
      let tree: string | null = worktree === '' ? null : worktree;
      if (worktree === NEW_WORKTREE) {
        if (!newWorktree) throw new Error(t('session.worktreeNameNeeded'));
        tree = (await model.transport.request('worktree.create', { ...model.machineParam(machine), name: newWorktree })).worktree.name;
      }
      const session = await model.startSession({
        ...model.machineParam(machine),
        kind: agent ? 'claude' : 'shell',
        // Left out, a daemon with agents starts its default agent, which may not be the one picked; an older daemon
        // knows only Claude Code and is never sent the field.
        ...(agent && hasAgents(status) ? { agent } : {}),
        ...(name ? { name } : {}),
        ...(tree ? { worktree: tree } : {}),
        ...(title && agent === 'claude' ? { title } : {}),
      });
      ui.set((s) => openSession(s, { machine: session.machine, session: session.id }, { beside: s.panes.length > 0 && s.panes.length < 4 }));
      onClose();
    } catch (err) {
      setError(err instanceof Error && !('code' in err) ? err.message : toTransportError(err).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog
      open
      title={t('session.newTitle')}
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            {t('common.cancel')}
          </Button>
          <Button variant="primary" type="submit" form="new-session" disabled={busy || targets.length === 0}>
            {busy ? t('session.starting') : t('session.start')}
          </Button>
        </>
      }
    >
      <form id="new-session" className="form" onSubmit={(e) => void submit(e)}>
        <Segmented
          label={t('session.kind')}
          value={choice}
          onChange={setPicked}
          options={[...offered.map((a): { value: SessionChoice; label: string } => ({ value: a, label: AGENT_NAME[a] })), { value: 'shell', label: t('session.kindShell') }]}
        />
        <p className="form-note">{agent ? t('session.kindAgentHint', { command: AGENT_COMMAND[agent] }) : t('session.kindShellHint')}</p>
        <Field label={t('session.machine')} hint={machine !== thisMachine ? t('session.machineRemoteHint') : undefined}>
          {(id, describedBy) => (
            <Select id={id} aria-describedby={describedBy} value={machine} onChange={(e) => setMachine(e.target.value)}>
              {targets.map(({ machine: m, member }) => (
                <option key={m.machine_id} value={m.machine_id}>
                  {m.this_machine ? t('session.machineThis', { machine: m.name }) : t('session.machineOf', { machine: m.name, member: member.name })}
                </option>
              ))}
            </Select>
          )}
        </Field>
        <Field label={t('session.name')} hint={t('session.nameHint')} error={nameError}>
          {(id, describedBy) => <TextInput id={id} aria-describedby={describedBy} value={name} placeholder={defaultName(choice, machineSessions ?? [])} onChange={(e) => setName(e.target.value)} />}
        </Field>
        {/* Codex and Antigravity take no session name on their command line. */}
        {agent === 'claude' && (
          <Field label={t('session.title')} hint={t('session.titleHint')}>
            {(id, describedBy) => <TextInput id={id} aria-describedby={describedBy} value={title} onChange={(e) => setTitle(e.target.value)} />}
          </Field>
        )}
        <Field label={t('session.worktree')} hint={t('session.worktreeHint')}>
          {(id, describedBy) => (
            <Select id={id} aria-describedby={describedBy} value={worktree} onChange={(e) => setWorktree(e.target.value)} disabled={worktrees === null}>
              <option value="">{t('session.worktreeMain')}</option>
              {(worktrees ?? [])
                .filter((w) => !w.main)
                .map((w) => (
                  <option key={w.name} value={w.name}>
                    {w.branch ? `${w.name} (${w.branch})` : w.name}
                  </option>
                ))}
              <option value={NEW_WORKTREE}>{t('session.worktreeNew')}</option>
            </Select>
          )}
        </Field>
        {worktree === NEW_WORKTREE && (
          <Field label={t('session.worktreeNewName')} hint={t('session.worktreeNewHint')} error={worktreeError}>
            {(id, describedBy) => <TextInput id={id} aria-describedby={describedBy} value={newWorktree} onChange={(e) => setNewWorktree(e.target.value)} required />}
          </Field>
        )}
        {error && (
          <p className="form-error" role="alert">
            {error}
          </p>
        )}
      </form>
    </Dialog>
  );
}
