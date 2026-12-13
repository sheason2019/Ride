import { useEffect, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { useTranslation } from 'react-i18next';
import { detectPlatform, hostApi, isTauriEnvironment } from '@ride/sdk';
import { cn } from '@ride/ui';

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
    let unlisten: (() => void) | undefined;
    void hostApi
      .windowAction('is_fullscreen')
      .then((fullscreen) => setWindowState((prev) => ({ ...prev, fullscreen })))
      .catch(() => {});
    void listen<DesktopWindowState>('ride://window-state', (ev) => {
      if (ev.payload) {
        setWindowState({
          fullscreen: Boolean(ev.payload.fullscreen),
          maximized: Boolean(ev.payload.maximized),
        });
      }
    })
      .then((fn) => {
        unlisten = fn;
      })
      .catch(() => {});
    return () => {
      if (unlisten) {
        void Promise.resolve(unlisten()).catch(() => {});
      }
    };
  }, [isDesktopTauri]);

  return {
    platform,
    isDesktopTauri,
    isMacOverlay,
    isCustomChrome,
    windowState,
  };
}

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

export function DesktopTitlebar({ windowState }: { windowState: DesktopWindowState }) {
  const focused = useWindowFocused();
  return (
    <header
      data-testid="desktop-titlebar"
      data-tauri-drag-region
      className="glass-pane-cobalt z-30 flex h-9 shrink-0 items-stretch justify-between border-x-0 border-t-0 pl-3 pr-0 select-none"
    >
      <span
        className={cn(
          'pointer-events-none flex items-center text-xs font-medium tracking-tight transition-colors duration-100 select-none',
          focused ? 'text-muted-foreground' : 'text-muted-foreground/55',
        )}
      >
        Ride
      </span>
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
      className="h-[38px] w-full shrink-0 select-none"
    />
  );
}
