// "Create a workspace" at the top of the hosted page's home: what to copy to make one on a computer that runs the
// person's agents. Three ways: one prompt for their agent (it installs smurg, sets it up and makes the workspace),
// the commands for their own terminal, or, on a computer of the account that already runs smurg, the page makes it
// there. Folded to one line once this browser has listed a workspace (web/home-state.ts).
import { useEffect, useId, useRef, useState, type FormEvent } from 'react';
import type { ComputerView, MachineId } from '../api/generated/index.ts';
import { explainError } from '../api/refusals.ts';
import { shownName, useComputers } from '../app/Computers.tsx';
import { useApp } from '../app/context.tsx';
import { useOpenWorkspace } from '../app/navigation.ts';
import { useT } from '../i18n/i18n.ts';
import { closedReason } from '../state/computers.ts';
import { notify } from '../state/notices.ts';
import { useStore } from '../state/store.ts';
import { examplePath } from '../ui/format.ts';
import { Icon } from '../ui/icons.tsx';
import { Button, Field, Segmented, Select, TextInput } from '../ui/kit.tsx';
import { Command, Prompt } from './Command.tsx';
import { INSTALL, TERMINAL, agentPrompt, type Os } from './create-steps.ts';
import { hadWorkspaces, rememberWorkspaces } from './home-state.ts';

type Way = 'agent' | 'terminal' | 'computer';

/** How long after the page opened a workspace that comes in still folds the block (the computers come in late). */
export const SETTLE_MS = 4_000;

/** Whether the block is open: the person's own choice, else open until this browser has listed a workspace. */
function useOpen(hasWorkspaces: boolean): [boolean, (open: boolean) => void] {
  const [chosen, setChosen] = useState<boolean | null>(null);
  const [auto, setAuto] = useState(() => !hadWorkspaces());
  const early = useRef(true);
  useEffect(() => {
    const timer = setTimeout(() => (early.current = false), SETTLE_MS);
    return () => clearTimeout(timer);
  }, []);
  useEffect(() => {
    if (!hasWorkspaces) return;
    rememberWorkspaces();
    // Later than that the person may be reading the steps: the block stays as it is.
    if (early.current) setAuto(false);
  }, [hasWorkspaces]);
  return [chosen ?? auto, setChosen];
}

export function CreateWorkspace({ hasWorkspaces, os, onOs }: { hasWorkspaces: boolean; os: Os; onOs: (os: Os) => void }) {
  const t = useT();
  const computers = useComputers();
  const [open, setOpen] = useOpen(hasWorkspaces);
  const [way, setWay] = useState<Way>('agent');
  const body = useId();
  const ways: { value: Way; label: string }[] = [
    { value: 'agent', label: t('web.createWayAgent') },
    { value: 'terminal', label: t('web.createWayTerminal') },
    // Only with a computer of the account that runs smurg: without one there is nowhere to make it.
    ...(computers.length > 0 ? [{ value: 'computer' as const, label: t('web.createWayComputer') }] : []),
  ];
  const shown = ways.some((w) => w.value === way) ? way : 'agent';
  const systems = (
    <Segmented
      label={t('web.createOs')}
      value={os}
      options={[
        { value: 'unix', label: t('web.osUnix') },
        { value: 'windows', label: t('web.osWindows') },
      ]}
      onChange={onOs}
    />
  );
  return (
    <section className="home-create" aria-labelledby="home-create-title">
      <button type="button" className="home-create-head" aria-expanded={open} aria-controls={body} onClick={() => setOpen(!open)}>
        <span className="home-create-mark" aria-hidden="true">
          <Icon name="plus" />
        </span>
        <span className="home-create-text">
          <span id="home-create-title" className="home-create-title">
            {t('web.createTitle')}
          </span>
          <span className="home-create-lead">{t('web.createLead')}</span>
        </span>
        <span className="home-create-toggle">{open ? t('web.createHide') : t('web.createShow')}</span>
        <Icon name="chevronDown" />
      </button>
      {open && (
        <div className="home-create-body" id={body}>
          <Segmented label={t('web.createWays')} value={shown} options={ways} onChange={setWay} />
          {shown === 'agent' && (
            <ol className="steps">
              <li>
                <span className="step-text">{t('web.agentOpen')}</span>
                <span className="step-hint">{t('web.agentOpenHint')}</span>
              </li>
              <li>
                <span className="step-text">{t('web.agentPaste')}</span>
                <div className="step-os">{systems}</div>
                <Prompt parts={agentPrompt(os)} />
              </li>
              <li>
                <span className="step-text">{t('web.agentLogin')}</span>
                <span className="step-hint">{t('web.agentLoginHint')}</span>
              </li>
            </ol>
          )}
          {shown === 'terminal' && (
            <ol className="steps">
              <li>
                <span className="step-text">{t('web.connectInstall')}</span>
                <div className="step-os">{systems}</div>
                <Command text={INSTALL[os]} />
                <span className="step-hint">{os === 'windows' ? t('web.termPathWindows') : t('web.termPathUnix')}</span>
              </li>
              <li>
                <span className="step-text">{t('web.termSetup')}</span>
                <Command text={TERMINAL.setup} />
                <span className="step-hint">{t('web.termSetupHint')}</span>
              </li>
              <li>
                <span className="step-text">{t('web.termCreate')}</span>
                <Command text={TERMINAL.create} />
              </li>
              <li>
                <span className="step-text">{t('web.termCode')}</span>
                <Command text={TERMINAL.code} />
                <span className="step-hint">{t('web.termCodeHint')}</span>
              </li>
            </ol>
          )}
          {shown === 'computer' && <OnComputer computers={computers} />}
          {shown !== 'computer' && <p className="home-create-then">{t('web.createThen')}</p>}
        </div>
      )}
    </section>
  );
}

/** The page makes the workspace on a computer of the account that runs smurg, and opens it there. */
function OnComputer({ computers }: { computers: readonly ComputerView[] }) {
  const { local } = useApp();
  const t = useT();
  const open = useOpenWorkspace();
  const localName = useStore(local.status, (s) => s?.machine_name ?? '');
  const usable = computers.filter((c) => closedReason(c) === null);
  const [picked, setPicked] = useState<MachineId | null>(null);
  const machine = usable.some((c) => c.machine_id === picked) ? picked : (usable[0]?.machine_id ?? null);
  const [folder, setFolder] = useState('');
  const [name, setName] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const nameOf = (c: ComputerView): string => shownName(c, computers, localName);
  const path = folder.trim();
  const folderOk = path.startsWith('/') || /^[A-Za-z]:[\\/]/.test(path);
  const create = async (event: FormEvent): Promise<void> => {
    event.preventDefault();
    if (machine === null || !folderOk) return;
    setBusy(true);
    setError(null);
    try {
      const made = await local.transport.request('workspace.create', { folder: path, ...(name.trim() ? { name: name.trim() } : {}) }, { via: machine });
      const computer = usable.find((c) => c.machine_id === machine);
      notify(t('web.onComputerDone', { name: made.workspace.name, computer: computer ? nameOf(computer) : '' }));
      await local.refreshStatus().catch(() => {});
      open(machine, made.workspace.id);
    } catch (e) {
      setError(explainError(e));
    } finally {
      setBusy(false);
    }
  };
  if (usable.length === 0) {
    return (
      <div className="home-create-none">
        <p>{t('web.onComputerNone')}</p>
        <ul>
          {computers.map((c) => {
            const reason = closedReason(c);
            return (
              <li key={c.machine_id}>
                <strong>{nameOf(c)}</strong> {reason ? t(reason) : ''}
              </li>
            );
          })}
        </ul>
      </div>
    );
  }
  return (
    <form className="form home-create-form" onSubmit={(e) => void create(e)}>
      <p className="section-lead">{t('web.onComputerLead')}</p>
      <div className="home-create-fields">
        <Field label={t('web.onComputerComputer')}>
          {(id) => (
            <Select id={id} value={machine ?? ''} onChange={(e) => setPicked(e.target.value)}>
              {usable.map((c) => (
                <option key={c.machine_id} value={c.machine_id}>
                  {nameOf(c)}
                </option>
              ))}
            </Select>
          )}
        </Field>
        <Field label={t('onboard.name')} hint={t('onboard.nameHint')}>
          {(id, d) => <TextInput id={id} aria-describedby={d} value={name} onChange={(e) => setName(e.target.value)} />}
        </Field>
      </div>
      <Field label={t('web.onComputerFolder')} hint={t('web.onComputerFolderHint', { example: examplePath() })} error={path && !folderOk ? t('join.folderInvalid') : null}>
        {(id, d) => <TextInput id={id} aria-describedby={d} value={folder} spellCheck={false} autoComplete="off" onChange={(e) => setFolder(e.target.value)} />}
      </Field>
      {error && (
        <p className="form-error" role="alert">
          {error}
        </p>
      )}
      <div>
        <Button variant="primary" type="submit" disabled={busy || !folderOk || machine === null}>
          {busy ? t('web.onComputerCreating') : t('onboard.create')}
        </Button>
      </div>
    </form>
  );
}
