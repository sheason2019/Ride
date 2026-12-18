import { Home } from 'lucide-react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import { Button, EASE_OUT_QUINT, SafeArea } from '@ride/ui';
import { useDesktopWindowChrome } from '../layout/DesktopWindowChrome';
import { useBackHandler } from '../state/backStack';

export interface NotFoundScreenProps {
  currentPath: string;
  onGoHome: () => void;
}

export function NotFoundScreen({ currentPath, onGoHome }: NotFoundScreenProps) {
  const { t } = useTranslation();
  const { platform, windowState } = useDesktopWindowChrome();
  const isMobile = platform === 'ios' || platform === 'android';

  useBackHandler(() => {
    onGoHome();
    return true;
  }, true);

  return (
    <div
      data-testid="not-found-screen"
      data-fullscreen={windowState.fullscreen ? 'true' : 'false'}
      className="relative z-10 flex h-full w-full flex-col overflow-hidden text-foreground"
    >
      {isMobile && <SafeArea top right={false} bottom={false} left={false} className="shrink-0" />}

      <main
        className="relative flex min-h-0 flex-1 items-center justify-center overflow-x-hidden overflow-y-auto px-6 py-12"
        style={{
          paddingLeft: 'calc(1.5rem + var(--inset-left, 0px))',
          paddingRight: 'calc(1.5rem + var(--inset-right, 0px))',
          paddingBottom: 'calc(3rem + var(--inset-bottom, 0px) + var(--keyboard-height, 0px))',
        }}
      >
        <m.div
          initial={{ opacity: 0, y: 6 }}
          animate={{
            opacity: 1,
            y: 0,
            transition: { duration: 0.22, delay: 0.14, ease: EASE_OUT_QUINT },
          }}
          className="glass-pane-card flex w-full max-w-[420px] flex-col gap-4 rounded-2xl p-6 text-center"
        >
          <span className="font-mono text-xs font-medium tracking-widest text-muted-foreground">
            404
          </span>
          <div className="flex flex-col gap-1.5">
            <h1 className="m-0 text-[20px] font-medium tracking-tight text-foreground">
              {t('routeNotFoundTitle')}
            </h1>
            <p className="m-0 text-[13px] leading-relaxed text-muted-foreground">
              {t('routeNotFoundDescription')}
            </p>
          </div>
          <code
            data-testid="not-found-path"
            className="block rounded-lg bg-glass-inset px-3 py-1.5 font-mono text-[11.5px] break-all text-muted-foreground select-text"
          >
            {currentPath}
          </code>
          <div className="flex justify-center pt-1">
            <Button
              type="button"
              variant="default"
              size="default"
              data-testid="not-found-home-btn"
              leadingIcon={<Home size={15} />}
              onClick={onGoHome}
            >
              {t('routeNotFoundBackHome')}
            </Button>
          </div>
        </m.div>
      </main>
    </div>
  );
}
