import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
  type RefObject,
} from 'react';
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
        d="M0.35 0.35L9.65 9.65M9.65 0.35L0.35 9.65"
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
    void Promise.all([
      hostApi.windowAction('is_fullscreen').catch((err) => {
        console.warn('[DesktopWindowChrome] window_action query failed:', err);
        return false;
      }),
      hostApi.windowAction('is_maximized').catch((err) => {
        console.warn('[DesktopWindowChrome] window_action query failed:', err);
        return false;
      }),
    ]).then(([fullscreen, maximized]) => {
      if (!cancelled) {
        setWindowState({ fullscreen: Boolean(fullscreen), maximized: Boolean(maximized) });
      }
    });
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

  useEffect(() => {
    if (typeof document === 'undefined') return undefined;
    if (!isDesktopTauri) {
      delete document.documentElement.dataset.fullscreen;
      return undefined;
    }
    document.documentElement.dataset.fullscreen = windowState.fullscreen ? 'true' : 'false';
    return () => {
      delete document.documentElement.dataset.fullscreen;
    };
  }, [isDesktopTauri, windowState.fullscreen]);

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
    <div
      data-testid="desktop-window-controls"
      className="relative z-10 flex h-full shrink-0 items-stretch"
    >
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

export const DESKTOP_TITLEBAR_HEIGHT_PX = 40;

interface TitlebarMetrics {
  w: number;
  h: number;
  activeSpan: { l: number; r: number } | null;
}

function buildWinUiBackdropFillPath(
  w: number,
  h: number,
  activeSpan: { l: number; r: number },
): string {
  return `M 0 0 H ${w} V ${h} H ${activeSpan.r + 4} A 4 4 0 0 1 ${activeSpan.r} ${h - 4} V 16 A 8 8 0 0 0 ${activeSpan.r - 8} 8 H ${activeSpan.l + 8} A 8 8 0 0 0 ${activeSpan.l} 16 V ${h - 4} A 4 4 0 0 1 ${activeSpan.l - 4} ${h} H 0 Z`;
}

function buildWinUiBackdropContourPath(
  w: number,
  h: number,
  activeSpan: { l: number; r: number },
): string {
  return `M 0 ${h - 0.5} H ${activeSpan.l - 3.5} A 4 4 0 0 0 ${activeSpan.l + 0.5} ${h - 4.5} V 16 A 7.5 7.5 0 0 1 ${activeSpan.l + 8} 8.5 H ${activeSpan.r - 8} A 7.5 7.5 0 0 1 ${activeSpan.r - 0.5} 16 V ${h - 4.5} A 4 4 0 0 0 ${activeSpan.r + 3.5} ${h - 0.5} H ${w}`;
}

function WinUiTitlebarBackdrop({
  hostRef,
  focused,
  watch,
  fullscreen = false,
}: {
  hostRef: RefObject<HTMLElement | null>;
  focused: boolean;
  watch: ReactNode;
  fullscreen?: boolean;
}) {
  const [metrics, setMetrics] = useState<TitlebarMetrics>({
    w: 0,
    h: DESKTOP_TITLEBAR_HEIGHT_PX,
    activeSpan: null,
  });
  const svgRef = useRef<SVGSVGElement | null>(null);
  const fillPathRef = useRef<SVGPathElement | null>(null);
  const contourPathRef = useRef<SVGPathElement | null>(null);
  const measureRef = useRef<(() => void) | null>(null);
  const prevFullscreenRef = useRef(fullscreen);

  useLayoutEffect(() => {
    const hostEl = hostRef.current;
    if (!hostEl) return undefined;

    const measure = () => {
      const headerRect = hostEl.getBoundingClientRect();
      if (headerRect.width <= 0) {
        setMetrics((prev) =>
          prev.w === 0 && prev.activeSpan === null
            ? prev
            : { w: 0, h: DESKTOP_TITLEBAR_HEIGHT_PX, activeSpan: null },
        );
        return;
      }
      const w = headerRect.width;
      const h = headerRect.height || DESKTOP_TITLEBAR_HEIGHT_PX;
      const activeEl = hostEl.querySelector<HTMLElement>('[data-winui-tab-active="true"]');
      let activeSpan: { l: number; r: number } | null = null;
      if (activeEl) {
        const tabRect = activeEl.getBoundingClientRect();
        if (tabRect.width > 16) {
          const l = Math.max(4, tabRect.left - headerRect.left);
          const r = Math.min(w - 4, tabRect.right - headerRect.left);
          if (r - l > 16) {
            activeSpan = { l, r };
          }
        }
      }
      if (activeSpan && svgRef.current && fillPathRef.current && contourPathRef.current) {
        svgRef.current.setAttribute('width', String(w));
        svgRef.current.setAttribute('height', String(h));
        svgRef.current.setAttribute('viewBox', `0 0 ${w} ${h}`);
        fillPathRef.current.setAttribute('d', buildWinUiBackdropFillPath(w, h, activeSpan));
        contourPathRef.current.setAttribute('d', buildWinUiBackdropContourPath(w, h, activeSpan));
      }
      setMetrics((prev) => {
        if (
          prev.w === w &&
          prev.h === h &&
          prev.activeSpan?.l === activeSpan?.l &&
          prev.activeSpan?.r === activeSpan?.r
        ) {
          return prev;
        }
        return { w, h, activeSpan };
      });
    };

    measureRef.current = measure;
    measure();
    const handleTransitionDone = (e: TransitionEvent) => {
      if (e.target === hostEl) {
        measure();
      }
    };
    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(measure) : null;
    ro?.observe(hostEl);
    const stripEl = hostEl.querySelector('[data-testid="desktop-tab-strip"]');
    stripEl?.addEventListener('scroll', measure, { passive: true });
    hostEl.addEventListener('transitionend', handleTransitionDone);
    hostEl.addEventListener('transitioncancel', handleTransitionDone);
    return () => {
      measureRef.current = null;
      ro?.disconnect();
      stripEl?.removeEventListener('scroll', measure);
      hostEl.removeEventListener('transitionend', handleTransitionDone);
      hostEl.removeEventListener('transitioncancel', handleTransitionDone);
    };
  }, [hostRef, watch, fullscreen]);

  useEffect(() => {
    if (prevFullscreenRef.current === fullscreen) return undefined;
    prevFullscreenRef.current = fullscreen;
    if (!hostRef.current || typeof requestAnimationFrame === 'undefined') return undefined;

    const start = performance.now();
    const durationMs = 340;
    let rafId = 0;
    const tick = (now: number) => {
      measureRef.current?.();
      if (now - start < durationMs) {
        rafId = requestAnimationFrame(tick);
      }
    };
    rafId = requestAnimationFrame(tick);
    return () => {
      cancelAnimationFrame(rafId);
    };
  }, [fullscreen, hostRef]);

  const stripFill = focused
    ? 'var(--ride-titlebar-strip)'
    : 'var(--ride-titlebar-strip-unfocused)';

  if (metrics.w <= 0) {
    return (
      <div
        aria-hidden="true"
        data-testid="winui-titlebar-backdrop"
        className="pointer-events-none absolute inset-0"
        style={{
          backgroundColor: stripFill,
          borderBottom: '1px solid var(--ride-titlebar-border)',
        }}
      />
    );
  }

  const { w, h, activeSpan } = metrics;

  return (
    <svg
      ref={svgRef}
      aria-hidden="true"
      data-testid="winui-titlebar-backdrop"
      width={w}
      height={h}
      viewBox={`0 0 ${w} ${h}`}
      className="pointer-events-none absolute inset-0 block h-full w-full"
    >
      {activeSpan ? (
        <>
          <path
            ref={fillPathRef}
            d={buildWinUiBackdropFillPath(w, h, activeSpan)}
            fill={stripFill}
          />
          <path
            ref={contourPathRef}
            data-testid="winui-titlebar-contour"
            d={buildWinUiBackdropContourPath(w, h, activeSpan)}
            fill="none"
            stroke="var(--ride-titlebar-border)"
            strokeWidth="1"
          />
        </>
      ) : (
        <>
          <rect x="0" y="0" width={w} height={h} fill={stripFill} />
          <line
            data-testid="winui-titlebar-contour"
            x1="0"
            y1={h - 0.5}
            x2={w}
            y2={h - 0.5}
            stroke="var(--ride-titlebar-border)"
            strokeWidth="1"
          />
        </>
      )}
    </svg>
  );
}

export function DesktopTitlebar({
  windowState,
  tabBar,
}: {
  windowState: DesktopWindowState;
  tabBar?: ReactNode;
}) {
  const headerRef = useRef<HTMLElement | null>(null);
  const focused = useWindowFocused();

  return (
    <header
      ref={headerRef}
      data-testid="desktop-titlebar"
      data-tauri-drag-region
      onContextMenu={(e) => e.preventDefault()}
      className={cn(
        'pointer-events-auto fixed inset-x-0 top-0 z-[200] flex h-10 items-stretch border-0 bg-transparent pr-0 select-none',
        tabBar ? 'justify-between' : 'justify-end',
      )}
    >
      {tabBar ? (
        <WinUiTitlebarBackdrop hostRef={headerRef} focused={focused} watch={tabBar} />
      ) : null}
      {tabBar}
      <DesktopWindowControls windowState={windowState} />
    </header>
  );
}

export function MacTrafficLightSpacer({
  testId = 'macos-traffic-light-spacer',
  fullscreen = false,
  onExitFullscreenSettled,
  tabBar,
}: {
  testId?: string;
  fullscreen?: boolean;
  onExitFullscreenSettled?: () => void;
  tabBar?: ReactNode;
}) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const focused = useWindowFocused();
  const prevFullscreenRef = useRef(fullscreen);

  useEffect(() => {
    const wasFullscreen = prevFullscreenRef.current;
    prevFullscreenRef.current = fullscreen;
    if (!wasFullscreen || fullscreen || !onExitFullscreenSettled) return undefined;
    const hostEl = hostRef.current;
    if (!hostEl) return undefined;

    let settled = false;
    let fallbackTimer = 0;
    const finish = () => {
      if (settled) return;
      settled = true;
      window.clearTimeout(fallbackTimer);
      hostEl.removeEventListener('transitionend', handleTransitionEnd);
      onExitFullscreenSettled();
    };
    const handleTransitionEnd = (e: TransitionEvent) => {
      if (e.target === hostEl && e.propertyName === 'padding-left') {
        finish();
      }
    };
    hostEl.addEventListener('transitionend', handleTransitionEnd);
    fallbackTimer = window.setTimeout(finish, 310);
    return () => {
      settled = true;
      window.clearTimeout(fallbackTimer);
      hostEl.removeEventListener('transitionend', handleTransitionEnd);
    };
  }, [fullscreen, onExitFullscreenSettled]);

  return (
    <div
      ref={hostRef}
      data-tauri-drag-region={fullscreen ? undefined : true}
      data-testid={testId}
      onContextMenu={(e) => e.preventDefault()}
      className={cn(
        'pointer-events-auto fixed inset-x-0 top-0 z-[200] flex h-10 w-full items-center bg-transparent pr-3 select-none transition-[padding-left] duration-[280ms] ease-[var(--ease-drawer)] motion-reduce:transition-none',
        fullscreen ? 'pl-0' : 'pl-[80px]',
      )}
    >
      {tabBar ? (
        <WinUiTitlebarBackdrop
          hostRef={hostRef}
          focused={focused}
          watch={tabBar}
          fullscreen={fullscreen}
        />
      ) : null}
      {tabBar}
    </div>
  );
}

function DesktopWindowChromeOverlayInner({
  chrome,
  tabBar,
  fallbackTestId,
}: {
  chrome: DesktopWindowChromeState;
  tabBar?: ReactNode;
  fallbackTestId?: string;
}) {
  const { platform, isMacOverlay, isCustomChrome, windowState, windowChromeTopPx } = chrome;
  const isMobile = platform === 'ios' || platform === 'android';

  const hasTabBar = Boolean(tabBar);
  const prevFullscreenRef = useRef(windowState.fullscreen);

  const prefersReducedMotion = () =>
    typeof window !== 'undefined' &&
    Boolean(window.matchMedia?.('(prefers-reduced-motion: reduce)')?.matches);

  useLayoutEffect(() => {
    const wasFullscreen = prevFullscreenRef.current;
    prevFullscreenRef.current = windowState.fullscreen;
    if (!isMacOverlay || !wasFullscreen || windowState.fullscreen) return;
    if (!hasTabBar || prefersReducedMotion()) {
      void hostApi.windowAction('unmask_traffic_lights').catch((err) => {
        console.warn('[DesktopWindowChrome] window_action failed:', err);
      });
    }
  }, [isMacOverlay, windowState.fullscreen, hasTabBar]);

  const handleExitFullscreenSettled = useCallback(() => {
    if (prefersReducedMotion()) return;
    void hostApi.windowAction('reveal_traffic_lights').catch((err) => {
      console.warn('[DesktopWindowChrome] window_action failed:', err);
    });
  }, []);

  useEffect(() => {
    if (typeof document === 'undefined') return undefined;
    const root = document.documentElement;
    root.style.setProperty('--ride-window-chrome-top', hasTabBar ? '0px' : `${windowChromeTopPx}px`);
    return () => {
      root.style.removeProperty('--ride-window-chrome-top');
    };
  }, [windowChromeTopPx, hasTabBar]);

  if (isMobile) return null;
  if (isCustomChrome) return <DesktopTitlebar windowState={windowState} tabBar={tabBar} />;
  if (isMacOverlay) {
    return windowState.fullscreen && !hasTabBar ? null : (
      <MacTrafficLightSpacer
        fullscreen={windowState.fullscreen}
        onExitFullscreenSettled={hasTabBar ? handleExitFullscreenSettled : undefined}
        tabBar={tabBar}
      />
    );
  }
  if (fallbackTestId) {
    return (
      <div
        data-tauri-drag-region
        data-testid={fallbackTestId}
        className="pointer-events-auto fixed inset-x-0 top-0 z-[200] flex h-10 items-stretch justify-end bg-transparent select-none"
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

function DesktopWindowChromeOverlayWithHook({
  tabBar,
  fallbackTestId,
}: {
  tabBar?: ReactNode;
  fallbackTestId?: string;
}) {
  const chrome = useDesktopWindowChrome();
  return (
    <DesktopWindowChromeOverlayInner
      chrome={chrome}
      tabBar={tabBar}
      fallbackTestId={fallbackTestId}
    />
  );
}

export function DesktopWindowChromeOverlay({
  chrome,
  tabBar,
  fallbackTestId,
}: {
  chrome?: DesktopWindowChromeState;
  tabBar?: ReactNode;
  fallbackTestId?: string;
}) {
  if (chrome) {
    return (
      <DesktopWindowChromeOverlayInner
        chrome={chrome}
        tabBar={tabBar}
        fallbackTestId={fallbackTestId}
      />
    );
  }
  return (
    <DesktopWindowChromeOverlayWithHook tabBar={tabBar} fallbackTestId={fallbackTestId} />
  );
}
