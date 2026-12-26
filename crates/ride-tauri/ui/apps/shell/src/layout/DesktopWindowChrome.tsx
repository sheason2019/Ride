import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { detectPlatform } from '@ride/sdk';
import { cn } from '@ride/ui';
import { hostApi, isTauriEnvironment } from '../state/hostApi';

export interface DesktopWindowState {
  fullscreen: boolean;
  maximized: boolean;
}

function useWindowFocused(): boolean {
  const [focused, setFocused] = useState(() =>
    typeof document === 'undefined' ? true : document.hasFocus(),
  );

  useEffect(() => {
    if (typeof window === 'undefined') return;
    const handleFocus = () => setFocused(true);
    const handleBlur = () => setFocused(false);
    window.addEventListener('focus', handleFocus);
    window.addEventListener('blur', handleBlur);
    return () => {
      window.removeEventListener('focus', handleFocus);
      window.removeEventListener('blur', handleBlur);
    };
  }, []);

  return focused;
}

function ChromeMinimizeIcon() {
  return (
    <svg
      width="10"
      height="10"
      viewBox="0 0 10 10"
      fill="currentColor"
      aria-hidden="true"
      className="pointer-events-none block"
    >
      <rect x="0" y="5" width="10" height="1" />
    </svg>
  );
}

function ChromeMaximizeIcon() {
  return (
    <svg
      width="10"
      height="10"
      viewBox="0 0 10 10"
      fill="currentColor"
      aria-hidden="true"
      className="pointer-events-none block"
    >
      <path fillRule="evenodd" d="M0 0h10v10H0V0zm1 1v8h8V1H1z" />
    </svg>
  );
}

function ChromeRestoreIcon() {
  return (
    <svg
      width="10"
      height="10"
      viewBox="0 0 10 10"
      fill="currentColor"
      aria-hidden="true"
      className="pointer-events-none block"
    >
      <path fillRule="evenodd" d="M2 0h8v8H8v2H0V2h2V0zm1 1v1h5v5h1V1H3zM1 3v6h6V3H1z" />
    </svg>
  );
}

function ChromeCloseIcon() {
  return (
    <svg
      width="10"
      height="10"
      viewBox="0 0 10 10"
      fill="none"
      aria-hidden="true"
      className="pointer-events-none block"
    >
      <path
        d="M0.65 0.65L9.35 9.35M9.35 0.65L0.65 9.35"
        stroke="currentColor"
        strokeWidth="1.05"
        strokeLinecap="butt"
      />
    </svg>
  );
}

export function useDesktopWindowChrome() {
  const platform = detectPlatform();
  const inTauri = isTauriEnvironment();
  const isDesktopTauri = inTauri && platform !== 'ios' && platform !== 'android';
  const isMacOverlay = isDesktopTauri && platform === 'macos';
  const isCustomChrome = isDesktopTauri && (platform === 'windows' || platform === 'linux');

  const [windowState, setWindowState] = useState<DesktopWindowState>({
    fullscreen: false,
    maximized: false,
  });

  useEffect(() => {
    if (!isDesktopTauri) return;
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void hostApi
      .windowAction('is_fullscreen')
      .then((fullscreen) => {
        if (!cancelled) {
          setWindowState((prev) => ({ ...prev, fullscreen }));
        }
      })
      .catch(() => {});
    void hostApi
      .subscribeWindowState((next) => {
        if (!cancelled) {
          setWindowState(next);
        }
      })
      .then((fn) => {
        if (cancelled) {
          void Promise.resolve(fn()).catch(() => {});
        } else {
          unlisten = fn;
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      if (unlisten) {
        void Promise.resolve(unlisten()).catch(() => {});
      }
    };
  }, [isDesktopTauri]);

  const windowChromeTopPx =
    isCustomChrome || (isMacOverlay && !windowState.fullscreen) ? DESKTOP_TITLEBAR_HEIGHT_PX : 0;

  return {
    platform,
    isDesktopTauri,
    isMacOverlay,
    isCustomChrome,
    windowState,
    windowChromeTopPx,
  };
}

export type DesktopWindowChromeState = ReturnType<typeof useDesktopWindowChrome>;

const CAPTION_BUTTON_BASE_CLASS =
  'inline-flex h-full w-[46px] shrink-0 cursor-default items-center justify-center rounded-none border-0 bg-transparent p-0 transition-colors duration-100 select-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring';

export function DesktopWindowControls({ windowState }: { windowState: DesktopWindowState }) {
  const { t } = useTranslation();
  const focused = useWindowFocused();
  const restingTone = focused ? 'text-foreground/85' : 'text-foreground/45';
  const neutralHover =
    'hover:bg-foreground/[0.08] hover:text-foreground active:bg-foreground/[0.14]';
  const minimizeLabel = t('minimizeWindow');
  const maximizeLabel = windowState.maximized ? t('restoreWindow') : t('maximizeWindow');
  const closeLabel = t('closeWindow');

  return (
    <div data-testid="desktop-window-controls" className="flex h-full shrink-0 items-stretch">
      <button
        type="button"
        aria-label={minimizeLabel}
        title={minimizeLabel}
        data-testid="window-minimize-btn"
        className={cn(CAPTION_BUTTON_BASE_CLASS, restingTone, neutralHover)}
        onClick={() => void hostApi.windowAction('minimize')}
      >
        <ChromeMinimizeIcon />
      </button>
      <button
        type="button"
        aria-label={maximizeLabel}
        title={maximizeLabel}
        data-testid="window-maximize-btn"
        className={cn(CAPTION_BUTTON_BASE_CLASS, restingTone, neutralHover)}
        onClick={() => void hostApi.windowAction('toggle_maximize')}
      >
        {windowState.maximized ? <ChromeRestoreIcon /> : <ChromeMaximizeIcon />}
      </button>
      <button
        type="button"
        aria-label={closeLabel}
        title={closeLabel}
        data-testid="window-close-btn"
        className={cn(
          CAPTION_BUTTON_BASE_CLASS,
          restingTone,
          'hover:bg-[#e81123] hover:text-white active:bg-[#c50f1f] active:text-white/90',
        )}
        onClick={() => void hostApi.windowAction('close')}
      >
        <ChromeCloseIcon />
      </button>
    </div>
  );
}

export const DESKTOP_TITLEBAR_HEIGHT_PX = 36;

export function DesktopTitlebar({ windowState }: { windowState: DesktopWindowState }) {
  return (
    <header
      data-testid="desktop-titlebar"
      data-tauri-drag-region
      className="pointer-events-auto fixed inset-x-0 top-0 z-[200] flex h-9 items-stretch justify-end border-0 bg-transparent pr-0 select-none"
    >
      <DesktopWindowControls windowState={windowState} />
    </header>
  );
}

export function MacTrafficLightSpacer({
  testId = 'macos-traffic-light-spacer',
}: {
  testId?: string;
}) {
  return (
    <div
      data-tauri-drag-region
      data-testid={testId}
      className="pointer-events-auto fixed inset-x-0 top-0 z-[200] h-9 w-full bg-transparent select-none"
    />
  );
}

function DesktopWindowChromeOverlayInner({
  chrome,
  fallbackTestId,
}: {
  chrome: DesktopWindowChromeState;
  fallbackTestId?: string;
}) {
  const { platform, isMacOverlay, isCustomChrome, windowState, windowChromeTopPx } = chrome;
  const isMobile = platform === 'ios' || platform === 'android';

  useEffect(() => {
    if (typeof document === 'undefined') return undefined;
    const root = document.documentElement;
    root.style.setProperty('--ride-window-chrome-top', `${windowChromeTopPx}px`);
    return () => {
      root.style.removeProperty('--ride-window-chrome-top');
    };
  }, [windowChromeTopPx]);

  if (isMobile) return null;
  if (isCustomChrome) return <DesktopTitlebar windowState={windowState} />;
  if (isMacOverlay) return windowState.fullscreen ? null : <MacTrafficLightSpacer />;
  if (fallbackTestId) {
    return (
      <div
        data-tauri-drag-region
        data-testid={fallbackTestId}
        className="pointer-events-auto fixed inset-x-0 top-0 z-[200] flex h-9 items-stretch justify-end bg-transparent select-none"
        style={{
          paddingTop: 'var(--inset-top, 0px)',
          paddingLeft: 'var(--inset-left, 0px)',
          paddingRight: 'var(--inset-right, 0px)',
        }}
      />
    );
  }
  return null;
}

function DesktopWindowChromeOverlayWithHook({ fallbackTestId }: { fallbackTestId?: string }) {
  const chrome = useDesktopWindowChrome();
  return <DesktopWindowChromeOverlayInner chrome={chrome} fallbackTestId={fallbackTestId} />;
}

export function DesktopWindowChromeOverlay({
  chrome,
  fallbackTestId,
}: {
  chrome?: DesktopWindowChromeState;
  fallbackTestId?: string;
}) {
  if (chrome) {
    return <DesktopWindowChromeOverlayInner chrome={chrome} fallbackTestId={fallbackTestId} />;
  }
  return <DesktopWindowChromeOverlayWithHook fallbackTestId={fallbackTestId} />;
}
