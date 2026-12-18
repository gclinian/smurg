// @vitest-environment node
// The two catalogs: the same keys, the same placeholders, Chinese text in the Chinese one, and no key that the
// source never uses (keys are always written out in full, never built from pieces).
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { en } from './en.ts';
import { interpolate, localeFromLanguages } from './i18n.ts';
import { zhTW } from './zh-TW.ts';

const SRC = join(import.meta.dirname, '..');
const PLACEHOLDER = /\{([A-Za-z][A-Za-z0-9_]*)\}/g;
const CJK = /[　-〿㐀-鿿＀-￯]/;
/** zh-TW values that need no Chinese: names, symbols, the same loanword. */
const SAME_IN_BOTH = new Set(['session.kindClaude', 'session.kindShell', 'session.kindShellShort', 'terminal.scaled', 'grant.roleAgent', 'account.relay', 'code.worktrees', 'web.osUnix', 'web.osWindows']);

const placeholders = (text: string): string[] => [...new Set([...text.matchAll(PLACEHOLDER)].map((m) => m[1] as string))].sort();

function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return name === 'generated' ? [] : sources(path);
    if (!/\.(ts|tsx)$/.test(name) || /\.test\.tsx?$/.test(name)) return [];
    if (path.endsWith(join('i18n', 'en.ts')) || path.endsWith(join('i18n', 'zh-TW.ts'))) return [];
    return [path];
  });
}

describe('the catalogs', () => {
  it('have the same keys', () => {
    expect(Object.keys(zhTW).sort()).toEqual(Object.keys(en).sort());
  });

  it('have the same placeholders in both languages', () => {
    for (const key of Object.keys(en) as (keyof typeof en)[]) {
      expect([key, placeholders(zhTW[key])]).toEqual([key, placeholders(en[key])]);
    }
  });

  it('are written in their language', () => {
    for (const [key, value] of Object.entries(en)) expect([key, CJK.test(value)]).toEqual([key, false]);
    for (const [key, value] of Object.entries(zhTW)) {
      if (SAME_IN_BOTH.has(key)) continue;
      expect([key, CJK.test(value)]).toEqual([key, true]);
    }
  });

  it('have no key the source does not use', () => {
    const text = sources(SRC)
      .map((path) => readFileSync(path, 'utf8'))
      .join('\n');
    const unused = Object.keys(en).filter((key) => !text.includes(`'${key}'`) && !text.includes(`"${key}"`));
    expect(unused).toEqual([]);
  });
});

describe('the grant texts', () => {
  // The mail setting governs tasks too: a viewer's task runs when their mail is let through, so no role text may
  // say that a viewer can do nothing more, or that tasks need the agent role.
  it('say that a viewer’s mail and tasks follow the mail choice', () => {
    for (const key of ['grant.roleViewerExplain', 'grant.defaultViewerExplain'] as const) {
      expect([key, en[key].includes('Nothing more'), en[key].includes('tasks')]).toEqual([key, false, true]);
      expect([key, zhTW[key].includes('僅止於此'), zhTW[key].includes('任務')]).toEqual([key, false, true]);
    }
    expect(en['grant.roleAgentExplain']).not.toContain('sessions and tasks');
  });
});

describe('language and placeholders', () => {
  it('follows the system language', () => {
    expect(localeFromLanguages(['zh-TW', 'en'])).toBe('zh-TW');
    expect(localeFromLanguages(['zh-Hant-HK'])).toBe('zh-TW');
    expect(localeFromLanguages(['en-GB', 'zh-TW'])).toBe('en');
    expect(localeFromLanguages(['zh-CN'])).toBe('en');
    expect(localeFromLanguages(['fr'])).toBe('en');
  });

  it('sets a Latin word apart from Chinese text, and leaves English alone', () => {
    expect(interpolate('{member}寄給你的郵件', { member: 'Mei' }, 'zh-TW')).toBe('Mei 寄給你的郵件');
    expect(interpolate('有 {n} 件', { n: 3 }, 'zh-TW')).toBe('有 3 件');
    expect(interpolate('{member}寄給你的郵件', { member: '小美' }, 'zh-TW')).toBe('小美寄給你的郵件');
    expect(interpolate('Mail from {member}', { member: 'Mei' }, 'en')).toBe('Mail from Mei');
    expect(interpolate('Missing {x}', {}, 'en')).toBe('Missing {x}');
  });
});
