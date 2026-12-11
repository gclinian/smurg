// The app's version, the last check for a newer one, "Check now" and the automatic check (state/update.ts). Only in
// the desktop app: elsewhere the app's version is not known.
import { useApp } from '../../app/context.tsx';
import { openInBrowser } from '../../app/UpdateBanner.tsx';
import { useT } from '../../i18n/i18n.ts';
import { useStore } from '../../state/store.ts';
import { appVersion, autoUpdateCheck, checkForUpdate, downloadOpened, setAutoUpdateCheck, updateCheck } from '../../state/update.ts';
import { Button } from '../../ui/kit.tsx';

export function UpdateSection() {
  const { model } = useApp();
  const t = useT();
  const version = useStore(appVersion);
  const check = useStore(updateCheck);
  const auto = useStore(autoUpdateCheck);
  if (version === null) return null;
  const info = check.info;
  let result: string;
  if (check.checking) result = t('update.checking');
  else if (check.error !== null) result = t('update.failed', { message: check.error });
  else if (!info) result = t('update.never');
  else if (info.available && info.newest) result = t('update.available', { newest: info.newest });
  else result = t('update.upToDate');
  const available = !check.checking && check.error === null && info?.available && info.newest ? info : null;
  return (
    <section className="update-box" aria-labelledby="update-title">
      <h3 id="update-title" className="section-title">
        {t('update.title')}
      </h3>
      <dl className="facts">
        <dt>{t('update.appVersion')}</dt>
        <dd>smurg {version}</dd>
        <dt>{t('update.lastCheck')}</dt>
        <dd role="status">{result}</dd>
      </dl>
      <div className="card-actions">
        {available && (
          <Button variant="primary" size="sm" onClick={() => void openInBrowser(available.download, t).then((ok) => ok && downloadOpened.set(available.newest))}>
            {t('update.download')}
          </Button>
        )}
        <Button size="sm" disabled={check.checking} onClick={() => void checkForUpdate(model.transport)}>
          {t('update.checkNow')}
        </Button>
      </div>
      <div className="setting-switch">
        <label>
          <input type="checkbox" role="switch" checked={auto} onChange={(e) => setAutoUpdateCheck(e.target.checked)} /> {t('update.autoLabel')}
        </label>
        <p className="field-hint">{t('update.autoHelp')}</p>
      </div>
    </section>
  );
}
