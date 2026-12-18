import { describe, expect, it } from 'vitest';
import { INSTALL, agentPrompt, guessOs, promptText } from './create-steps.ts';

describe('what a person copies to make a workspace', () => {
  it('the prompt installs, sets up until ready, makes the workspace in the folder and asks for its code', () => {
    expect(promptText(agentPrompt('unix'))).toBe(
      'Install smurg on this computer: curl -fsSL https://smurg.ai/install.sh | sh\n' +
        'Then run smurg setup (in ~/.local/bin if the command is not found) and do what its Next: line says, again after each step, until it says ready: yes.\n' +
        'I have no invite link: create a new workspace in this folder, then tell me its code (smurg code).',
    );
  });

  it('for Windows it names PowerShell, its install line and its folder', () => {
    const text = promptText(agentPrompt('windows'));
    expect(text).toContain(`in PowerShell: ${INSTALL.windows}`);
    expect(text).toContain('%USERPROFILE%\\.local\\bin');
    expect(text).not.toContain('curl');
  });

  it('marks the commands in the prompt', () => {
    expect(agentPrompt('unix').filter((p) => p.code).map((p) => p.text)).toEqual([INSTALL.unix, 'smurg setup', 'smurg code']);
  });

  it('guesses the system from the browser', () => {
    expect(guessOs({ platform: 'Win32' })).toBe('windows');
    expect(guessOs({ platform: 'MacIntel' })).toBe('unix');
    expect(guessOs({ userAgent: 'Mozilla/5.0 (X11; Linux x86_64)' })).toBe('unix');
    expect(guessOs(undefined)).toBe('unix');
  });
});
