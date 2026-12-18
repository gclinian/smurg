// The new-version banner and the older-daemon banner under the top bar, and the schedule of the automatic check
// (state/update.ts). Both banners show only in the desktop app: elsewhere the app's version is not known.
import { useEffect, useState } from 'react';
import { openUrl } from '../api/open-url.ts';
import { isTransportError, type Transport } from '../api/transport.ts';
import { explainError } from '../api/refusals.ts';
import { useT } from '../i18n/i18n.ts';
import type { StatusResult } from '../api/generated/index.ts';
import { notify } from '../state/notices.ts';
import { useStore } from '../state/store.ts';
import {
  UPDATE_CHECK_MS,
  appVersion,
  autoUpdateCheck,
  checkForUpdate,
  downloadOpened,
  installKind,
  isOlder,
  laterVersion,
  putOff,
  updateCheck,
} from '../state/update.ts';
import { confirmAction } from '../ui/confirm.tsx';
import { Button } from '../ui/kit.tsx';
import { useApp } from './context.tsx';

/** Learns the app's version, then checks about 10 s later and every 24 h while the automatic check is on. */
export function useUpdateCheck(): void {
  const { local: model } = useApp();
  const version = useStore(appVersion);
  const auto = useStore(autoUpdateCheck);
  useEffect(() => {
    let live = true;
    model.transport
      .appVersion()
      .then((v) => live && appVersion.set(v))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [model]);
  useEffect(() => {
    if (version === null || !auto) return;
    const first = setTimeout(() => void checkForUpdate(model.transport), UPDATE_CHECK_MS.first);
    const every = setInterval(() => void checkForUpdate(model.transport), UPDATE_CHECK_MS.every);
    return () => {
      clearTimeout(first);
      clearInterval(every);
    };
  }, [version, auto, model]);
}

/** Opens an address in the browser; says so when that fails. */
export function openInBrowser(url: string, t: ReturnType<typeof useT>): Promise<boolean> {
  return openUrl(url).then(
    () => true,
    (error: unknown) => {
      notify(t('update.openFailed', { message: error instanceof Error ? error.message : String(error), url }), 'error');
      return false;
    },
  );
}

/** A newer version exists: Download, What is new, Later (for this version). */
export function UpdateBanner() {
  const t = useT();
  const info = useStore(updateCheck, (s) => s.info);
  const later = useStore(laterVersion);
  const opened = useStore(downloadOpened);
  if (!info?.available || !info.newest || later === info.newest) return null;
  const newest = info.newest;
  const next = {
    dmg: t('update.nextDmg'),
    deb: t('update.nextDeb'),
    appimage: t('update.nextAppImage'),
    other: t('update.nextOther'),
  }[installKind(info.download)];
  return (
    <div className="banner banner-update" role="status">
      <span>{opened === newest ? next : t('update.banner', { newest, current: info.current })}</span>
      <Button size="sm" variant={opened === newest ? undefined : 'primary'} onClick={() => void openInBrowser(info.download, t).then((ok) => ok && downloadOpened.set(newest))}>
        {t('update.download')}
      </Button>
      {info.notes && (
        <Button size="sm" onClick={() => void openInBrowser(info.notes ?? '', t)}>
          {t('update.notes')}
        </Button>
      )}
      <Button size="sm" variant="ghost" onClick={() => putOff(newest)}>
        {t('update.later')}
      </Button>
    </div>
  );
}

/**
 * The sessions that end when this computer's daemon stops: the ones smurg started (not `external`) that have not
 * exited, in every workspace; null when a list could not be read. A Claude Code that registered by itself keeps
 * running and joins again.
 */
export async function sessionsThatWouldEnd(transport: Transport, status: StatusResult): Promise<number | null> {
  try {
    const lists = await Promise.all(status.workspaces.map((w) => transport.request('session.list', { workspace: w.id })));
    return lists.reduce((n, r) => n + r.sessions.filter((s) => !s.external && s.status !== 'exited').length, 0);
  } catch {
    return null;
  }
}

/**
 * The daemon runs an older smurg than the app (it keeps running after the app was updated). Stopping it ends the
 * sessions it started; the app then starts the daemon again with the smurg it carries.
 */
export function DaemonBanner() {
  // Always this computer's daemon: another computer of the account refuses `stop` from here.
  const { local: model } = useApp();
  const t = useT();
  const version = useStore(appVersion);
  const connected = useStore(model.connection, (c) => c.state === 'connected');
  const daemon = useStore(model.status, (s) => s?.version ?? null);
  const [hidden, setHidden] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  if (!connected || !version || !daemon || !isOlder(daemon, version) || hidden === `${daemon}>${version}`) return null;
  const restart = async (): Promise<void> => {
    const status = model.status.get();
    if (!status) return;
    setBusy(true);
    try {
      const n = await sessionsThatWouldEnd(model.transport, status);
      const yes = await confirmAction({
        title: t('update.daemonConfirm', { new: version }),
        body: `${n === null ? t('update.daemonConfirmUnknown') : n === 0 ? t('update.daemonConfirmNone') : t('update.daemonConfirmSome', { n })}\n\n${t('update.daemonConfirmAgents')}`,
        confirm: t('update.daemonRestart'),
        danger: n !== 0,
      });
      if (!yes) return;
      // A daemon that ends may close the connection before its answer is out.
      await model.transport.request('stop', {}).catch((error: unknown) => {
        if (!isTransportError(error, 'unavailable')) throw error;
      });
      notify(t('update.daemonStopped', { new: version }));
    } catch (error) {
      notify(t('update.daemonFailed', { message: explainError(error) }), 'error');
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="banner banner-update" role="status">
      <span>{t('update.daemonOld', { old: daemon, new: version })}</span>
      <Button size="sm" variant="primary" disabled={busy} onClick={() => void restart()}>
        {t('update.daemonRestart')}
      </Button>
      <Button size="sm" variant="ghost" onClick={() => setHidden(`${daemon}>${version}`)}>
        {t('update.later')}
      </Button>
    </div>
  );
}
