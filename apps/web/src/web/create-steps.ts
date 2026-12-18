// What a person copies to make a workspace: the lines that install smurg, the prompt that lets their agent do
// everything, and the commands for their own terminal. The prompt is English in every language of the page: it is
// read by the agent, and `smurg setup` answers in English.

export type Os = 'unix' | 'windows';

/** The line that installs the `smurg` command (scripts/install.sh, scripts/install.ps1). */
export const INSTALL: Record<Os, string> = {
  unix: 'curl -fsSL https://smurg.ai/install.sh | sh',
  windows: 'irm https://smurg.ai/install.ps1 | iex',
};

/** Where the installer puts the command, for an agent whose shell does not find it yet. */
const BIN: Record<Os, string> = { unix: '~/.local/bin', windows: '%USERPROFILE%\\.local\\bin' };

/** A piece of the prompt; `code` marks a command in it (drawn in another colour, copied as it is). */
export interface PromptPart {
  readonly text: string;
  readonly code?: boolean;
}

/**
 * The prompt for the person's agent (Claude Code, Codex or Antigravity), opened in the project's folder: install,
 * set up (`smurg setup` leads through the login with its `Next:` lines), make the workspace there, say its code.
 */
export function agentPrompt(os: Os): readonly PromptPart[] {
  return [
    { text: os === 'windows' ? 'Install smurg on this computer, in PowerShell: ' : 'Install smurg on this computer: ' },
    { text: INSTALL[os], code: true },
    { text: '\nThen run ' },
    { text: 'smurg setup', code: true },
    { text: ` (in ${BIN[os]} if the command is not found) and do what its Next: line says, again after each step, until it says ready: yes.\nI have no invite link: create a new workspace in this folder, then tell me its code (` },
    { text: 'smurg code', code: true },
    { text: ').' },
  ];
}

export function promptText(parts: readonly PromptPart[]): string {
  return parts.map((p) => p.text).join('');
}

/** The commands of a person's own terminal, after the install line: set up and log in, make the workspace, its code. */
export const TERMINAL = { setup: 'smurg setup', create: 'smurg workspace create .', code: 'smurg code' } as const;

/** The system of the computer the page is open on: the likely one of the computer that gets smurg. */
export function guessOs(nav: { userAgent?: string; platform?: string } | undefined = globalThis.navigator): Os {
  return /Win/i.test(`${nav?.platform ?? ''} ${nav?.userAgent ?? ''}`) ? 'windows' : 'unix';
}
