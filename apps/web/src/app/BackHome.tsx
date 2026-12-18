// The hosted page's way back to its home page (the list of workspaces): at the top left of a workspace (the
// sidebar's head) and of the pages that have no sidebar.
import { useT } from '../i18n/i18n.ts';
import { Icon } from '../ui/icons.tsx';
import { cx } from '../ui/kit.tsx';
import { useNavigation } from './navigation.ts';

export function BackHome({ className }: { className?: string }) {
  const t = useT();
  const go = useNavigation();
  return (
    <button type="button" className={cx('back-home', className)} onClick={go.home}>
      <Icon name="arrowLeft" />
      <span>{t('web.home')}</span>
    </button>
  );
}
