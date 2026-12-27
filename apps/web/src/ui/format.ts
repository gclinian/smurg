import { intlTag, locale } from '../i18n/i18n.ts';

/** "09:24" today, "Nov 28, 09:24" otherwise, in the app's language. */
export function formatTime(ms: number, now = Date.now()): string {
  const tag = intlTag(locale.get());
  const date = new Date(ms);
  const sameDay = new Date(now).toDateString() === date.toDateString();
  return new Intl.DateTimeFormat(tag, sameDay ? { hour: '2-digit', minute: '2-digit' } : { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' }).format(date);
}

/** "3 min ago", relative, in the app's language. */
export function formatAgo(ms: number, now = Date.now()): string {
  const tag = intlTag(locale.get());
  const rtf = new Intl.RelativeTimeFormat(tag, { numeric: 'auto', style: 'short' });
  const seconds = Math.round((ms - now) / 1000);
  const abs = Math.abs(seconds);
  if (abs < 45) return rtf.format(0, 'second');
  if (abs < 3600) return rtf.format(Math.round(seconds / 60), 'minute');
  if (abs < 86_400) return rtf.format(Math.round(seconds / 3600), 'hour');
  return rtf.format(Math.round(seconds / 86_400), 'day');
}

export function formatBytes(bytes: number): string {
  const tag = intlTag(locale.get());
  const units = ['byte', 'kilobyte', 'megabyte', 'gigabyte'] as const;
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit++;
  }
  return new Intl.NumberFormat(tag, { style: 'unit', unit: units[unit], unitDisplay: 'short', maximumFractionDigits: unit === 0 ? 0 : 1 }).format(value);
}

/** An example of a project folder's full path in this computer's own form (shown in a hint, never as a value). */
export function examplePath(nav: { userAgent?: string; platform?: string } | undefined = globalThis.navigator): string {
  const what = `${nav?.platform ?? ''} ${nav?.userAgent ?? ''}`;
  if (/Mac/i.test(what)) return '/Users/you/src/project';
  if (/Win/i.test(what)) return 'C:\\Users\\you\\src\\project';
  return '/home/you/src/project';
}

/** "March 9", without a time. */
export function formatDay(ms: number): string {
  const date = new Date(ms);
  if (locale.get() === 'zh-TW') return `${date.getMonth() + 1} 月 ${date.getDate()} 日`;
  return new Intl.DateTimeFormat('en', { month: 'long', day: 'numeric' }).format(date);
}

/** "US$20", "US$3.20": a price in US cents. */
export function formatDollars(cents: number): string {
  return `US$${cents % 100 === 0 ? String(cents / 100) : (cents / 100).toFixed(2)}`;
}
