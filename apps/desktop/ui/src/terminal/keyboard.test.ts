import { afterEach, describe, expect, it } from 'vitest';
import { mayTakeKeyboard } from './keyboard.ts';

afterEach(() => {
  document.body.innerHTML = '';
});

function add(html: string): HTMLElement {
  const holder = document.createElement('div');
  holder.innerHTML = html;
  document.body.append(holder);
  return holder;
}

describe('a terminal takes the keyboard by itself', () => {
  it('from the page, a button (the sidebar’s session) or another terminal', () => {
    expect(mayTakeKeyboard(document)).toBe(true);
    add('<button id="b">claude-1</button><textarea class="xterm-helper-textarea" id="x"></textarea>');
    document.getElementById('b')?.focus();
    expect(mayTakeKeyboard(document)).toBe(true);
    document.getElementById('x')?.focus();
    expect(mayTakeKeyboard(document)).toBe(true);
  });

  it('from the prompt field of a registered session’s pane, as from another terminal', () => {
    add('<textarea data-pane-keyboard="" id="p"></textarea><textarea id="t"></textarea>');
    document.getElementById('p')?.focus();
    expect(mayTakeKeyboard(document)).toBe(true);
    document.getElementById('t')?.focus();
    expect(mayTakeKeyboard(document)).toBe(false);
  });

  it('not from a field the person types in, nor from the shared editor', () => {
    add('<input id="i"><select id="s"><option>a</option></select><div class="monaco-editor"><div id="m" tabindex="0"></div></div>');
    for (const id of ['i', 's', 'm']) {
      document.getElementById(id)?.focus();
      expect([id, mayTakeKeyboard(document)]).toEqual([id, false]);
    }
  });

  it('not while a dialog is open', () => {
    add('<dialog open><button>Cancel</button></dialog>');
    expect(mayTakeKeyboard(document)).toBe(false);
  });
});
