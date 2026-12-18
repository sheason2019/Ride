import { useEffect, type CSSProperties, type ReactNode } from 'react';
import type { Breakpoint } from '../state/useBreakpoint';
import {
  DESKTOP_TITLEBAR_HEIGHT_PX,
  DesktopTitlebar,
  MacTrafficLightSpacer,
  useDesktopWindowChrome,
} from './DesktopWindowChrome';

export interface ResponsiveScaffoldProps {
  breakpoint: Breakpoint;
  /** Reports the floating top-chrome height (desktop overlay offset + FAB row)
   *  so the host can push it to guests as chromeTop. Desktop titlebar and
   *  traffic-light drag strips overlay inside <main> rather than occupying
   *  flow above it, so guest iframes and masks cover 100% of the window. */
  onChromeTopChange?: (chromeTopPx: number) => void;
  /** Whether to render desktop window chrome overlays locally (default true).
   *  App.tsx mounts DesktopWindowChromeOverlay at the root stacking context
   *  and passes false to keep a single always-on-top drag strip. */
  renderWindowChrome?: boolean;
  children: ReactNode;
}

const TOP_BAR_PAD_PX = 12;
const TOP_FAB_SIZE_PX = 48;

export function ResponsiveScaffold({
  breakpoint,
  onChromeTopChange,
  renderWindowChrome = true,
  children,
}: ResponsiveScaffoldProps) {
  const { isMacOverlay, isCustomChrome, windowState } = useDesktopWindowChrome();

  const macSpacerVisible = isMacOverlay && !windowState.fullscreen;
  // Desktop drag/titlebar overlays sit inside <main> from y = 0 so guest
  // iframes and scrim masks fill the whole window; push guests' floating
  // top bars and safe clearance below the overlay strip.
  const topBarOffsetPx = macSpacerVisible
    ? DESKTOP_TITLEBAR_HEIGHT_PX
    : isCustomChrome
      ? DESKTOP_TITLEBAR_HEIGHT_PX + TOP_BAR_PAD_PX
      : TOP_BAR_PAD_PX;
  const chromeTopPx = topBarOffsetPx + TOP_FAB_SIZE_PX + TOP_BAR_PAD_PX;

  useEffect(() => {
    document.documentElement.style.setProperty('--ride-chrome-top', `${chromeTopPx}px`);
    onChromeTopChange?.(chromeTopPx);
  }, [chromeTopPx, onChromeTopChange]);

  return (
    <div
      data-breakpoint={breakpoint}
      data-fullscreen={windowState.fullscreen ? 'true' : 'false'}
      className="glass-pane-vellum ride-tier2-caustic relative flex h-full w-full flex-col overflow-hidden border-0! shadow-none! text-foreground"
    >
      <main
        data-slot="scaffold-main"
        className="relative flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden border-0"
        style={
          {
            contain: 'layout',
            '--ride-top-bar-offset': `${topBarOffsetPx}px`,
          } as CSSProperties
        }
      >
        <div
          data-slot="scaffold-main-content"
          className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden"
        >
          {children}
        </div>
      </main>
      {renderWindowChrome && isCustomChrome && <DesktopTitlebar windowState={windowState} />}
      {renderWindowChrome && macSpacerVisible && <MacTrafficLightSpacer />}
    </div>
  );
}
