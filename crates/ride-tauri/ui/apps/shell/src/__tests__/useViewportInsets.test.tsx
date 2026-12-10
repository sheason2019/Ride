import { act, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  Button,
  Dialog,
  DialogContent,
  DialogTitle,
  RideMotionProvider,
  Sheet,
  SheetContent,
  SheetTitle,
  ToastProvider,
  useToast,
} from '@ride/ui';
import '../i18n';
import i18n from '../i18n';
import { ImageLightbox } from '../components/ImageLightbox';
import { ResponsiveScaffold } from '../layout/ResponsiveScaffold';
import { L2SandboxHost } from '../microfrontends/L2SandboxHost';
import { EmptyWorkspaceScreen } from '../screens/EmptyWorkspaceScreen';
import { useViewportInsets } from '../state/useViewportInsets';

function InsetsProbe() {
  const insets = useViewportInsets();
  return <div data-testid="insets-probe">{JSON.stringify(insets)}</div>;
}

function makeFakeVisualViewport(initialHeight: number) {
  const listeners = new Map<string, Set<EventListener>>();
  return {
    height: initialHeight,
    offsetTop: 0,
    addEventListener: (type: string, cb: EventListener) => {
      if (!listeners.has(type)) listeners.set(type, new Set());
      listeners.get(type)!.add(cb);
    },
    removeEventListener: (type: string, cb: EventListener) => {
      listeners.get(type)?.delete(cb);
    },
    dispatch: (type: string) => {
      for (const cb of listeners.get(type) ?? []) {
        cb(new Event(type));
      }
    },
  };
}

describe('useViewportInsets & mobile safe-area / overflow resilience', () => {
  const win = window as unknown as {
    RideAndroid?: { insetsJson?: () => string };
    RideAndroidBridge?: { insetsJson?: () => string };
    visualViewport?: unknown;
  };
  let origVisualViewport: PropertyDescriptor | undefined;
  let origInnerHeight: PropertyDescriptor | undefined;

  beforeEach(() => {
    origVisualViewport = Object.getOwnPropertyDescriptor(window, 'visualViewport');
    origInnerHeight = Object.getOwnPropertyDescriptor(window, 'innerHeight');
    document.documentElement.removeAttribute('data-keyboard-open');
    document.documentElement.removeAttribute('data-keyboard-animating');
    for (const name of [
      '--safe-area-top',
      '--safe-area-right',
      '--safe-area-bottom',
      '--safe-area-left',
      '--inset-top',
      '--inset-right',
      '--inset-bottom',
      '--inset-left',
      '--keyboard-height',
    ]) {
      document.documentElement.style.removeProperty(name);
    }
  });

  afterEach(() => {
    delete win.RideAndroid;
    delete win.RideAndroidBridge;
    if (origVisualViewport) {
      Object.defineProperty(window, 'visualViewport', origVisualViewport);
    } else {
      delete win.visualViewport;
    }
    if (origInnerHeight) {
      Object.defineProperty(window, 'innerHeight', origInnerHeight);
    }
    vi.restoreAllMocks();
  });

  it('synchronously reads cached Android bridge insetsJson() on mount without clobbering --inset-* tokens', () => {
    win.RideAndroid = {
      insetsJson: vi.fn(() =>
        JSON.stringify({ top: 36, right: 12, bottom: 24, left: 48, ime: 0 }),
      ),
    };

    const vv = makeFakeVisualViewport(800);
    Object.defineProperty(window, 'innerHeight', { configurable: true, value: 800 });
    Object.defineProperty(window, 'visualViewport', { configurable: true, value: vv });

    render(<InsetsProbe />);

    expect(win.RideAndroid.insetsJson).toHaveBeenCalled();
    expect(screen.getByTestId('insets-probe')).toHaveTextContent(
      JSON.stringify({ top: 36, right: 12, bottom: 24, left: 48, ime: 0 }),
    );
    expect(document.documentElement.style.getPropertyValue('--safe-area-top')).toBe('36px');
    expect(document.documentElement.style.getPropertyValue('--safe-area-right')).toBe('12px');
    expect(document.documentElement.style.getPropertyValue('--safe-area-bottom')).toBe('24px');
    expect(document.documentElement.style.getPropertyValue('--safe-area-left')).toBe('48px');
    expect(document.documentElement.style.getPropertyValue('--keyboard-height')).toBe('0px');
    // Must not overwrite tokens.css max(env(...), var(--safe-area-*)) formulas
    expect(document.documentElement.style.getPropertyValue('--inset-top')).toBe('');
    expect(document.documentElement.hasAttribute('data-keyboard-open')).toBe(false);
  });

  it('updates CSS variables and keyboard state on ride:insets events and ignores visualViewport 0 under adjustNothing', () => {
    win.RideAndroid = {
      insetsJson: () =>
        JSON.stringify({ top: 28, right: 0, bottom: 16, left: 0, ime: 0 }),
    };
    const vv = makeFakeVisualViewport(800);
    Object.defineProperty(window, 'innerHeight', { configurable: true, value: 800 });
    Object.defineProperty(window, 'visualViewport', { configurable: true, value: vv });

    render(<InsetsProbe />);

    // Native IME opens (e.g. WindowInsetsCompat reports ime=312dp)
    act(() => {
      window.dispatchEvent(
        new CustomEvent('ride:insets', {
          detail: { top: 28, right: 0, bottom: 16, left: 0, ime: 312 },
        }),
      );
    });

    expect(document.documentElement.style.getPropertyValue('--keyboard-height')).toBe('312px');
    expect(document.documentElement.getAttribute('data-keyboard-open')).toBe('true');

    // Under adjustNothing the layout viewport does not shrink, so vv diff stays 0; must NOT zero out native imeDp
    Object.defineProperty(window, 'innerHeight', { configurable: true, value: 488 });
    vv.height = 488;
    act(() => {
      vv.dispatch('resize');
      vv.dispatch('scroll');
    });

    expect(document.documentElement.style.getPropertyValue('--keyboard-height')).toBe('312px');
    expect(screen.getByTestId('insets-probe')).toHaveTextContent('"ime":312');

    // Native IME closes cleanly
    act(() => {
      window.dispatchEvent(
        new CustomEvent('ride:insets', {
          detail: { top: 28, right: 0, bottom: 16, left: 0, ime: 0 },
        }),
      );
    });
    expect(document.documentElement.style.getPropertyValue('--keyboard-height')).toBe('0px');
    expect(document.documentElement.hasAttribute('data-keyboard-open')).toBe(false);
  });

  it('keeps native per-frame keyboard height while animating under adjustNothing and clears animating on settle', () => {
    win.RideAndroid = {
      insetsJson: () =>
        JSON.stringify({ top: 28, right: 0, bottom: 16, left: 0, ime: 0 }),
    };
    const vv = makeFakeVisualViewport(800);
    Object.defineProperty(window, 'innerHeight', { configurable: true, value: 800 });
    Object.defineProperty(window, 'visualViewport', { configurable: true, value: vv });

    render(<InsetsProbe />);

    act(() => {
      window.dispatchEvent(
        new CustomEvent('ride:insets', {
          detail: { top: 28, right: 0, bottom: 16, left: 0, ime: 280 },
        }),
      );
    });
    expect(document.documentElement.style.getPropertyValue('--keyboard-height')).toBe('280px');
    expect(document.documentElement.hasAttribute('data-keyboard-animating')).toBe(false);

    // Native WindowInsetsAnimation onProgress writes only the CSS custom property
    // (no ride:insets event); visualViewport staying full-height must not clear it.
    document.documentElement.style.setProperty('--keyboard-height', '140px');
    document.documentElement.setAttribute('data-keyboard-animating', 'true');
    act(() => {
      vv.dispatch('resize');
      vv.dispatch('scroll');
    });
    expect(document.documentElement.style.getPropertyValue('--keyboard-height')).toBe('140px');
    expect(document.documentElement.getAttribute('data-keyboard-animating')).toBe('true');
    expect(document.documentElement.getAttribute('data-keyboard-open')).toBe('true');

    // Settled ride:insets after onEnd syncs the final height and clears animating.
    act(() => {
      window.dispatchEvent(
        new CustomEvent('ride:insets', {
          detail: { top: 28, right: 0, bottom: 16, left: 0, ime: 280 },
        }),
      );
    });
    expect(document.documentElement.style.getPropertyValue('--keyboard-height')).toBe('280px');
    expect(document.documentElement.hasAttribute('data-keyboard-animating')).toBe(false);

    // Closing settles back to 0 with no residual markers.
    document.documentElement.style.setProperty('--keyboard-height', '60px');
    document.documentElement.setAttribute('data-keyboard-animating', 'true');
    act(() => {
      window.dispatchEvent(
        new CustomEvent('ride:insets', {
          detail: { top: 28, right: 0, bottom: 16, left: 0, ime: 0 },
        }),
      );
    });
    expect(document.documentElement.style.getPropertyValue('--keyboard-height')).toBe('0px');
    expect(document.documentElement.hasAttribute('data-keyboard-open')).toBe(false);
    expect(document.documentElement.hasAttribute('data-keyboard-animating')).toBe(false);
  });

  it('falls back to visualViewport for --keyboard-height when no native bridge or ride:insets has fired, then locks once ride:insets arrives', () => {
    const vv = makeFakeVisualViewport(844);
    Object.defineProperty(window, 'innerHeight', { configurable: true, value: 844 });
    Object.defineProperty(window, 'visualViewport', { configurable: true, value: vv });

    render(<InsetsProbe />);
    expect(document.documentElement.style.getPropertyValue('--keyboard-height')).toBe('0px');

    vv.height = 544;
    act(() => {
      vv.dispatch('resize');
    });
    expect(document.documentElement.style.getPropertyValue('--keyboard-height')).toBe('300px');
    expect(document.documentElement.getAttribute('data-keyboard-open')).toBe('true');

    // Once ride:insets drives insets, subsequent visualViewport=0 does not clobber native IME
    act(() => {
      window.dispatchEvent(
        new CustomEvent('ride:insets', {
          detail: { top: 44, right: 0, bottom: 34, left: 0, ime: 290 },
        }),
      );
    });
    vv.height = 844;
    act(() => {
      vv.dispatch('resize');
    });
    expect(document.documentElement.style.getPropertyValue('--keyboard-height')).toBe('290px');
  });

  it('applies horizontal safe-area insets and narrow-screen scroll/bounds across scaffold, overlays, EmptyWorkspaceScreen, and L2SandboxHost', async () => {
    await i18n.changeLanguage('en');
    const manyModules = Array.from({ length: 6 }, (_, idx) => ({
      bundle: 'b',
      version: '0.1.0',
      module: `mod-${idx}`,
      ui: {
        trust: 'sandboxed' as const,
        mode: 'iframe' as const,
        assets: 'ui',
        entry: 'ui/index.html',
        capabilities: [],
        routes: [
          {
            path: `/${idx}`,
            title: `Module ${idx}`,
            placement: 'sidebar' as const,
            order: idx,
          },
        ],
      },
    }));

    function OverlayHarness() {
      const { showToast } = useToast();
      return (
        <>
          <Button onClick={() => showToast('Safe toast')}>Toast</Button>
          <Sheet open onOpenChange={() => {}}>
            <SheetContent side="bottom">
              <SheetTitle>Bottom Sheet</SheetTitle>
              <div>Sheet Body</div>
            </SheetContent>
          </Sheet>
          <Dialog open onOpenChange={() => {}}>
            <DialogContent>
              <DialogTitle>Dialog Title</DialogTitle>
              <div>Dialog Body</div>
            </DialogContent>
          </Dialog>
        </>
      );
    }

    const { rerender } = render(
      <RideMotionProvider>
        <ToastProvider>
          <ResponsiveScaffold
            breakpoint="compact"
            activeNav="settings"
            onSelectNav={vi.fn()}
            sidebarExpanded={false}
            onToggleSidebar={vi.fn()}
            theme="light"
            onChangeTheme={vi.fn()}
            locale="en"
            onChangeLocale={vi.fn()}
            daemonLabel="Local"
            onOpenDaemonPage={vi.fn()}
            uiModules={manyModules}
          >
            <EmptyWorkspaceScreen
              daemonLabel="Local"
              catalog={[
                {
                  id: 'starter',
                  title: 'Very Long Starter Bundle Title',
                  description: 'Desc',
                  reference: 'ghcr.io/example/starter',
                  official: true,
                },
              ]}
              bridge={{
                prefsLoad: vi.fn(),
                prefsSave: vi.fn(),
                bootStart: vi.fn(),
                daemonSwitch: vi.fn(),
                daemonForget: vi.fn(),
                bundleInstallUrl: vi.fn(),
                bundleInstallBytes: vi.fn(),
                bundleSetEnabled: vi.fn(),
                bundlesList: vi.fn(),
                syncBundles: vi.fn(),
                subscribeHostEvents: vi.fn(),
                pickBundleArchive: vi.fn(),
              }}
              onManageBundles={vi.fn()}
              onOpenDaemonPage={vi.fn()}
            />
            <L2SandboxHost
              scope="main"
              mod={manyModules[0]}
              isCompact
              themeSnapshot={{ mode: 'light', tokens: {} }}
              context={{
                daemonUrl: 'http://127.0.0.1:17433',
                daemonConnected: true,
                moduleIdentity: { bundle: 'b', module: 'mod-0' },
                routePath: '/0',
                routeParams: {},
                theme: 'light',
                locale: 'en',
                nativeVibrancy: false,
              }}
            />
          </ResponsiveScaffold>
          <OverlayHarness />
          <ImageLightbox image={{ src: 'https://example.com/a.png', alt: 'Preview' }} onClose={vi.fn()} />
        </ToastProvider>
      </RideMotionProvider>,
    );

    const navBar = screen.getByTestId('navigation-bar');
    expect(navBar.className).toContain('overflow-x-auto');
    expect(navBar.className).toContain('absolute');
    expect(navBar.style.marginLeft).toContain('--inset-left');
    expect(navBar.style.marginRight).toContain('--inset-right');
    expect(navBar.style.transform).toContain('--keyboard-height');

    const mainEl = document.querySelector('main') as HTMLElement;
    expect(mainEl.style.paddingLeft).toContain('--inset-left');
    expect(mainEl.style.paddingRight).toContain('--inset-right');
    expect(mainEl.style.paddingBottom).toContain('--compact-main-pb');

    const catalogBtn = screen.getByTestId('empty-workspace-install-starter');
    expect(catalogBtn.className).toContain('whitespace-normal');
    expect(catalogBtn.className).toContain('shrink');

    const sandboxHost = screen.getByTestId('l2-sandbox-host-main');
    const sandboxIframe = screen.getByTestId('l2-sandbox-iframe-mod-0');
    expect(sandboxHost.className).toContain('min-h-0');
    expect(sandboxHost.className).not.toContain('min-h-80');
    expect(sandboxIframe.className).toContain('min-h-0');
    expect(sandboxIframe.className).not.toContain('min-h-80');

    const sheetEl = document.querySelector('[data-slot="sheet-content"]') as HTMLElement;
    expect(sheetEl.className).toContain('ride-sheet-bottom-bounds');
    expect(sheetEl.className).toContain('--inset-left');
    expect(sheetEl.className).toContain('--inset-right');
    expect(sheetEl.className).toContain('--keyboard-height');

    const dialogViewport = document.querySelector('[data-slot="dialog-viewport"]') as HTMLElement;
    expect(dialogViewport.style.paddingTop).toContain('--inset-top');
    expect(dialogViewport.style.paddingRight).toContain('--inset-right');
    expect(dialogViewport.style.paddingBottom).toContain('--keyboard-height');
    expect(dialogViewport.style.paddingLeft).toContain('--inset-left');

    const toastViewport = document.querySelector('[data-slot="toast-viewport"]') as HTMLElement;
    expect(toastViewport.style.paddingLeft).toContain('--inset-left');
    expect(toastViewport.style.paddingRight).toContain('--inset-right');

    const lightbox = screen.getByTestId('image-lightbox');
    expect(lightbox.style.paddingTop).toContain('--inset-top');
    expect(lightbox.style.paddingLeft).toContain('--inset-left');
    expect(lightbox.style.paddingRight).toContain('--inset-right');

    // Non-compact rail carries --inset-left
    rerender(
      <RideMotionProvider>
        <ToastProvider>
          <ResponsiveScaffold
            breakpoint="expanded"
            activeNav="settings"
            onSelectNav={vi.fn()}
            sidebarExpanded={false}
            onToggleSidebar={vi.fn()}
            theme="light"
            onChangeTheme={vi.fn()}
            locale="en"
            onChangeLocale={vi.fn()}
            daemonLabel="Local"
            onOpenDaemonPage={vi.fn()}
          >
            <div>Body</div>
          </ResponsiveScaffold>
        </ToastProvider>
      </RideMotionProvider>,
    );
    const rail = screen.getByTestId('navigation-rail');
    expect(rail.style.paddingLeft).toContain('--inset-left');
    expect(rail.style.width).toContain('--inset-left');
  });
});
