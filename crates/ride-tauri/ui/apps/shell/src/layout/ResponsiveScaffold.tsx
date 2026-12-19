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
  /** Reports the host desktop titlebar / traffic-light strip height so guests
   *  can read it from sdk.layout.getWindowChromeTop(). Overlays sit inside
   *  <main> from y = 0 so guest iframes and scrims cover 100% of the window. */
  onWindowChromeTopChange?: (windowChromeTopPx: number) => void;
  /** Whether to render desktop window chrome overlays locally (default true).
   *  App.tsx mounts DesktopWindowChromeOverlay at the root stacking context
   *  and passes false to keep a single always-on-top drag strip. */
  renderWindowChrome?: boolean;
  children: ReactNode;
}

export function ResponsiveScaffold({
  breakpoint,
  onWindowChromeTopChange,
  renderWindowChrome = true,
  children,
}: ResponsiveScaffoldProps) {
  const { isMacOverlay, isCustomChrome, windowState } = useDesktopWindowChrome();

  const macSpacerVisible = isMacOverlay && !windowState.fullscreen;
  const windowChromeTopPx =
    macSpacerVisible || isCustomChrome ? DESKTOP_TITLEBAR_HEIGHT_PX : 0;

  useEffect(() => {
    onWindowChromeTopChange?.(windowChromeTopPx);
  }, [windowChromeTopPx, onWindowChromeTopChange]);

  return (
    <div
      data-breakpoint={breakpoint}
      data-fullscreen={windowState.fullscreen ? 'true' : 'false'}
      className="glass-pane-vellum ride-tier2-caustic relative flex h-full w-full flex-col overflow-hidden border-0! shadow-none! text-foreground"
    >
      <main
        data-slot="scaffold-main"
        className="relative flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden border-0"
        style={{ contain: 'layout' } as CSSProperties}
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
