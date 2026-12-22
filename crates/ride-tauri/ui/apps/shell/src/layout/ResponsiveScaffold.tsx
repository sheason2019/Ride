import { useEffect, type CSSProperties, type ReactNode } from 'react';
import type { Breakpoint } from '../state/useBreakpoint';
import {
  DesktopTitlebar,
  MacTrafficLightSpacer,
  useDesktopWindowChrome,
  type DesktopWindowChromeState,
} from './DesktopWindowChrome';

export interface ResponsiveScaffoldProps {
  breakpoint: Breakpoint;
  chrome?: DesktopWindowChromeState;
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

function ResponsiveScaffoldInner({
  breakpoint,
  chrome,
  onWindowChromeTopChange,
  renderWindowChrome = true,
  children,
}: ResponsiveScaffoldProps & { chrome: DesktopWindowChromeState }) {
  const { isMacOverlay, isCustomChrome, windowState, windowChromeTopPx } = chrome;
  const macSpacerVisible = isMacOverlay && !windowState.fullscreen;

  useEffect(() => {
    onWindowChromeTopChange?.(windowChromeTopPx);
  }, [windowChromeTopPx, onWindowChromeTopChange]);

  return (
    <div
      data-breakpoint={breakpoint}
      data-fullscreen={windowState.fullscreen ? 'true' : 'false'}
      className="relative flex h-full w-full flex-col overflow-hidden bg-transparent text-foreground"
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

function ResponsiveScaffoldWithHook(props: ResponsiveScaffoldProps) {
  const chrome = useDesktopWindowChrome();
  return <ResponsiveScaffoldInner {...props} chrome={chrome} />;
}

export function ResponsiveScaffold(props: ResponsiveScaffoldProps) {
  if (props.chrome) {
    return <ResponsiveScaffoldInner {...props} chrome={props.chrome} />;
  }
  return <ResponsiveScaffoldWithHook {...props} />;
}
