// Two languages, one catalog each with the same keys (en.ts defines them; zh-TW.ts must have every one: the type
// says so and catalog.test.ts checks it at run time, along with no key being unused). The language follows the
// system (navigator.languages) unless the person picked one in settings.
//
// Keys are always written out in full where they are used (`t('inbox.allowOnce')`), never built from pieces, so
// the unused-key check can find them.
import { useStore } from '../state/store.ts';
import { createStore } from '../state/store.ts';
import { en, type Key } from './en.ts';
import { zhTW } from './zh-TW.ts';

export type { Key } from './en.ts';
export type Locale = 'en' | 'zh-TW';
export type LocaleChoice = 'system' | Locale;

export const CATALOGS: Record<Locale, Record<Key, string>> = { en, 'zh-TW': zhTW };

const STORAGE_KEY = 'smurg.lang';

/** Traditional Chinese for zh-TW, zh-HK, zh-MO and zh-Hant*; plain `zh` too (no Simplified catalog exists). */
export function localeFromLanguages(languages: readonly string[]): Locale {
  for (const raw of languages) {
    const tag = raw.toLowerCase();
    if (tag.startsWith('en')) return 'en';
    if (tag === 'zh' || tag.startsWith('zh-tw') || tag.startsWith('zh-hk') || tag.startsWith('zh-mo') || tag.startsWith('zh-hant')) return 'zh-TW';
  }
  return 'en';
}

function systemLocale(): Locale {
  const languages = typeof navigator !== 'undefined' ? (navigator.languages?.length ? navigator.languages : [navigator.language]) : [];
  return localeFromLanguages(languages.filter(Boolean));
}

function storedChoice(): LocaleChoice {
  try {
    const value = globalThis.localStorage?.getItem(STORAGE_KEY);
    return value === 'en' || value === 'zh-TW' ? value : 'system';
  } catch {
    return 'system';
  }
}

export const localeChoice = createStore<LocaleChoice>(storedChoice());
export const locale = createStore<Locale>(resolve(localeChoice.get()));

function resolve(choice: LocaleChoice): Locale {
  return choice === 'system' ? systemLocale() : choice;
}

export function setLocaleChoice(choice: LocaleChoice): void {
  try {
    if (choice === 'system') globalThis.localStorage?.removeItem(STORAGE_KEY);
    else globalThis.localStorage?.setItem(STORAGE_KEY, choice);
  } catch {
    // storage unavailable: the choice lasts for this run
  }
  localeChoice.set(choice);
  locale.set(resolve(choice));
  if (typeof document !== 'undefined') document.documentElement.lang = locale.get();
}

/** Other words for some keys, where the app is not on a computer of the person (the hosted page: web/words.ts). */
export type Overlay = Record<Locale, Partial<Record<Key, string>>>;
let overlay: Overlay | null = null;
export function setOverlay(words: Overlay | null): void {
  overlay = words;
}

/** For tests: a fixed language. */
export function setLocale(next: Locale): void {
  locale.set(next);
}

export type Vars = Readonly<Record<string, string | number>>;

/**
 * `{name}` placeholders. In zh-TW a Latin word or a number next to Chinese text gets a space on the side that
 * touches Chinese ("由 Mei 傳來", "3 個"), which a template cannot write itself for a value that may be either.
 */
export function interpolate(template: string, vars: Vars | undefined, lang: Locale): string {
  if (!vars) return template;
  return template.replace(/\{([A-Za-z][A-Za-z0-9_]*)\}/g, (match, name: string, index: number) => {
    const value = vars[name];
    if (value === undefined) return match;
    const text = String(value);
    if (lang !== 'zh-TW' || text === '') return text;
    const before = template[index - 1] ?? '';
    const after = template[index + match.length] ?? '';
    const latinStart = /^[A-Za-z0-9]/.test(text);
    const latinEnd = /[A-Za-z0-9]$/.test(text);
    const han = /[㐀-鿿]/;
    return `${latinStart && han.test(before) ? ' ' : ''}${text}${latinEnd && han.test(after) ? ' ' : ''}`;
  });
}

export function t(key: Key, vars?: Vars): string {
  const lang = locale.get();
  return interpolate(overlay?.[lang][key] ?? CATALOGS[lang][key] ?? en[key], vars, lang);
}

/** Re-renders the component when the language changes. */
export function useT(): typeof t {
  useStore(locale);
  return t;
}

export function intlTag(lang: Locale): string {
  return lang === 'zh-TW' ? 'zh-Hant-TW' : 'en';
}
