import { useEffect, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { Copy, Minus, Square, X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { detectPlatform, hostApi, isTauriEnvironment } from '@ride/sdk';
import { IconButton } from '@ride/ui';

export interface DesktopWindowState {
  fullscreen: boolean;
  maximized: boolean;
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

export function DesktopWindowControls({ windowState }: { windowState: DesktopWindowState }) {
  const { t } = useTranslation();
  return (
    <div className="flex items-center gap-1">
      <IconButton
        label={t('minimizeWindow')}
        data-testid="window-minimize-btn"
        onClick={() => void hostApi.windowAction('minimize')}
        className="size-7 rounded-lg"
      >
        <Minus size={13} />
      </IconButton>
      <IconButton
        label={t('maximizeWindow')}
        data-testid="window-maximize-btn"
        onClick={() => void hostApi.windowAction('toggle_maximize')}
        className="size-7 rounded-lg"
      >
        {windowState.maximized ? <Copy size={11} /> : <Square size={11} />}
      </IconButton>
      <IconButton
        label={t('closeWindow')}
        data-testid="window-close-btn"
        onClick={() => void hostApi.windowAction('close')}
        className="size-7 rounded-lg hover:bg-destructive/15 hover:text-destructive"
      >
        <X size={13} />
      </IconButton>
    </div>
  );
}

export function DesktopTitlebar({ windowState }: { windowState: DesktopWindowState }) {
  return (
    <header
      data-testid="desktop-titlebar"
      data-tauri-drag-region
      className="glass-pane-cobalt z-30 flex h-9 shrink-0 items-center justify-between border-x-0 border-t-0 px-3 select-none"
    >
      <span className="pointer-events-none text-xs font-medium tracking-tight text-muted-foreground select-none">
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
