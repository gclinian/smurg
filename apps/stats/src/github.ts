// GitHub's download counts of the releases. GitHub limits calls without a login per address, and Workers share
// theirs with everybody's, so it often refuses the Worker: then the last good answer stays, and the page asks GitHub
// itself (page/main.ts), from the reader's own address.

import type { Kv } from './runtime.ts';
import type { GitHub, Release } from './shape.ts';

const KEY = 'github';
export const RELEASES_URL = 'https://api.github.com/repos/gclinian/smurg/releases?per_page=100';

interface Asset {
  name: string;
  download_count: number;
}

export function countReleases(body: unknown, at: string): GitHub {
  if (!Array.isArray(body)) throw new Error("GitHub's answer is not a list of releases");
  const releases = (body as { tag_name: string; published_at?: string; assets: Asset[] }[]).map((r): Release => {
    const out: Release = { version: r.tag_name, published: (r.published_at ?? '').slice(0, 10), downloads: 0, linux: 0, macos: 0, windows: 0 };
    for (const a of r.assets) {
      if (/SHA256SUMS|\.sig$|NOTICES/.test(a.name)) continue;
      out.downloads += a.download_count;
      if (/linux/.test(a.name)) out.linux += a.download_count;
      else if (/darwin|apple|macos/.test(a.name)) out.macos += a.download_count;
      else if (/windows|\.exe|\.msi/.test(a.name)) out.windows += a.download_count;
    }
    return out;
  });
  return { at, total: releases.reduce((n, r) => n + r.downloads, 0), releases };
}

export const lastGitHub = async (kv: Kv): Promise<GitHub | null> => (await kv.get(KEY, 'json')) as GitHub | null;

/** Asks GitHub. When it refuses: the last good answer, and an error when there is none. */
export async function refreshGitHub(kv: Kv, now: number, get: typeof fetch = fetch): Promise<GitHub> {
  try {
    const res = await get(RELEASES_URL, { headers: { Accept: 'application/vnd.github+json', 'User-Agent': 'smurg-stats' } });
    if (!res.ok) throw new Error(`GitHub answered HTTP ${res.status}`);
    const counted = countReleases(await res.json(), new Date(now).toISOString());
    await kv.put(KEY, JSON.stringify(counted));
    return counted;
  } catch (e) {
    const last = await lastGitHub(kv);
    if (!last) throw e;
    return last;
  }
}
