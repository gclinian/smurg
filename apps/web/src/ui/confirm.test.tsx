import { act, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { ConfirmHost, confirmAction, pendingConfirm } from './confirm.tsx';

const SRC = join(import.meta.dirname, '..');

function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return name === 'generated' ? [] : sources(path);
    return /\.(ts|tsx)$/.test(name) && !/\.test\.tsx?$/.test(name) ? [path] : [];
  });
}

/** The source without its comments (a comment may name what it does not do). */
const code = (text: string): string => text.replace(/\/\*[\s\S]*?\*\//g, '').replace(/(^|[^:'"`\\])\/\/.*$/gm, '$1');

afterEach(() => {
  pendingConfirm.get()?.resolve(false);
  pendingConfirm.set(null);
});

describe('no native dialogs', () => {
  // In the desktop app's webview (WKWebView) window.confirm answers false at once and shows nothing: in 0.8.1 six
  // buttons asked with it and so did nothing.
  const callsNative = (line: string): boolean =>
    /(?:window|globalThis|self)\s*(?:\.\s*|\[\s*['"])(?:confirm|alert|prompt)\b/.test(line) ||
    (/(?<![\w.$])(?:confirm|alert|prompt)\s*\(/.test(line) && !/\b(?:private|public|protected|function)\s+(?:confirm|alert|prompt)\s*\(/.test(line));

  it('finds a call of one when there is one', () => {
    expect(callsNative("if (!window.confirm(t('x'))) return;")).toBe(true);
    expect(callsNative("alert('done');")).toBe(true);
    expect(callsNative("const name = prompt('Name?');")).toBe(true);
    expect(callsNative("globalThis['confirm']('x')")).toBe(true);
    expect(callsNative('const yes = await confirmAction({ title });')).toBe(false);
    expect(callsNative('private prompt(s: SessionInfo): string {')).toBe(false);
    expect(callsNative('this.prompt(s)')).toBe(false);
  });

  it('the source never calls window.confirm, alert or prompt', () => {
    const found = sources(SRC).flatMap((path) =>
      code(readFileSync(path, 'utf8'))
        .split('\n')
        .map((line, i) => ({ path, line: i + 1, text: line.trim() }))
        .filter((l) => callsNative(l.text)),
    );
    expect(found).toEqual([]);
  });
});

describe('the confirmation dialog', () => {
  it('asks in the app, puts the focus on Cancel for a destructive action, and answers no on Enter there', async () => {
    const user = userEvent.setup();
    render(<ConfirmHost />);
    let answer: Promise<boolean> = Promise.resolve(true);
    act(() => {
      answer = confirmAction({ title: 'End the session shell-1?', body: 'It stops.\n\nFor everyone.', confirm: 'End session', danger: true });
    });
    expect(screen.getByRole('heading', { name: 'End the session shell-1?' })).toBeTruthy();
    expect(screen.getByText('For everyone.')).toBeTruthy();
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Cancel' }));
    await user.keyboard('{Enter}');
    await expect(answer).resolves.toBe(false);
    expect(screen.queryByRole('heading', { name: 'End the session shell-1?' })).toBeNull();
  });

  it('answers yes with the confirm button', async () => {
    const user = userEvent.setup();
    render(<ConfirmHost />);
    let answer: Promise<boolean> = Promise.resolve(false);
    act(() => {
      answer = confirmAction({ title: 'Revoke the invite?', confirm: 'Revoke', danger: true });
    });
    await user.click(screen.getByRole('button', { name: 'Revoke' }));
    await expect(answer).resolves.toBe(true);
  });

  it('puts the focus on the confirm button when the action is not destructive, and closes with no on its close button', async () => {
    const user = userEvent.setup();
    render(<ConfirmHost />);
    let answer: Promise<boolean> = Promise.resolve(true);
    act(() => {
      answer = confirmAction({ title: 'Go on?', confirm: 'Go on' });
    });
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Go on' }));
    await user.click(screen.getByRole('button', { name: 'Close' }));
    await expect(answer).resolves.toBe(false);
  });

  it('answers an earlier question no when a new one is asked', async () => {
    render(<ConfirmHost />);
    let first: Promise<boolean> = Promise.resolve(true);
    act(() => {
      first = confirmAction({ title: 'First?', confirm: 'Yes' });
    });
    act(() => {
      void confirmAction({ title: 'Second?', confirm: 'Yes' });
    });
    await expect(first).resolves.toBe(false);
    expect(screen.getByRole('heading', { name: 'Second?' })).toBeTruthy();
  });
});
