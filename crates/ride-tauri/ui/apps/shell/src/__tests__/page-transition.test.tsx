import { useState } from 'react';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  PageTransition,
  RideMotionProvider,
  VIEW_SWITCH_TRANSITION,
  ViewLayer,
} from '@ride/ui';
import type { RideModuleContext, RideThemeSnapshot } from '@ride/sdk';
import type { SyncedUiModule } from '../state/hostTypes';
import { L2SandboxHost } from '../microfrontends/L2SandboxHost';

const themeSnapshot: RideThemeSnapshot = { mode: 'light' };

function makeContext(id: string): RideModuleContext {
  return {
    daemonConnected: true,
    moduleIdentity: { id },
    routePath: '/',
    routeParams: {},
    theme: 'light',
    locale: 'en',
    nativeVibrancy: true,
  };
}

function makeMod(id: string): SyncedUiModule {
  return {
    id,
    storage_key: id,
    version: '0.1.0',
    assets_base_url: `http://127.0.0.1:17433/mods/ticket-test/${id}`,
    ui: {
      assets: 'ui',
      entry: 'ui/index.html',
      routes: [{ path: '/', title: id, placement: 'sidebar' }],
      capabilities: ['context.read'],
    },
  };
}

function fireLoad(iframe: HTMLIFrameElement) {
  Object.defineProperty(iframe, 'contentWindow', {
    configurable: true,
    value: {
      postMessage: (data: unknown, _origin: string, transfer?: Transferable[]) => {
        window.dispatchEvent(
          new MessageEvent('message', {
            data,
            ports: transfer?.[0] ? [transfer[0] as MessagePort] : [],
          }),
        );
      },
    },
  });
  fireEvent.load(iframe);
}

function mockReducedMotion(reduced: boolean) {
  vi.spyOn(window, 'matchMedia').mockImplementation(
    (query: string) =>
      ({
        matches: reduced && query.includes('prefers-reduced-motion'),
        media: query,
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
        dispatchEvent: vi.fn(),
      }) as unknown as MediaQueryList,
  );
}

async function settleFeatures() {
  await import('motion/react');
  await act(async () => {
    await new Promise((r) => setTimeout(r, 30));
  });
}

function KeyedSwapHarness() {
  const [page, setPage] = useState<'alpha' | 'beta'>('alpha');
  return (
    <div>
      <button type="button" onClick={() => setPage((p) => (p === 'alpha' ? 'beta' : 'alpha'))}>
        Swap page
      </button>
      <PageTransition transitionKey={page}>
        {page === 'alpha' ? <div>Alpha page</div> : <div>Beta page</div>}
      </PageTransition>
    </div>
  );
}

describe('PageTransition & ViewLayer shared motion language', () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.useRealTimers();
  });

  it('pins VIEW_SWITCH to the compositor-only 0.22s enter / 0.14s exit budget', () => {
    expect(VIEW_SWITCH_TRANSITION.initial).toEqual({ opacity: 0, scale: 0.985 });
    expect(VIEW_SWITCH_TRANSITION.animate).toEqual({ opacity: 1, scale: 1 });
    expect(VIEW_SWITCH_TRANSITION.enter.duration).toBe(0.22);
    expect(VIEW_SWITCH_TRANSITION.exitTransition.duration).toBe(0.14);
  });

  it('mounts the entering page immediately while the exiting page cross-fades out of flow', async () => {
    render(
      <RideMotionProvider>
        <KeyedSwapHarness />
      </RideMotionProvider>,
    );
    await settleFeatures();
    expect(screen.getByText('Alpha page')).toBeInTheDocument();

    // Synchronous click: user-event's inter-key delays would race the 140ms
    // exit leg under load.
    fireEvent.click(screen.getByRole('button', { name: 'Swap page' }));
    // popLayout: the entering page mounts in the same commit — it defines
    // the host scroller's height from the first frame, so there is no
    // empty gap collapsing scrollHeight mid-transition — while the
    // exiting page stays painted out of flow until its fade completes.
    expect(screen.getByText('Beta page')).toBeInTheDocument();
    expect(screen.getByText('Alpha page')).toBeInTheDocument();

    await waitFor(() => {
      expect(screen.getByText('Beta page')).toBeInTheDocument();
      expect(screen.queryByText('Alpha page')).not.toBeInTheDocument();
    });
    expect(screen.getByText('Beta page').parentElement?.className).not.toContain('overflow-hidden');
  });

  it('drill mounts entering content immediately and removes it after the collapse', async () => {
    function DrillHarness() {
      const [open, setOpen] = useState(false);
      return (
        <div>
          <button type="button" onClick={() => setOpen((o) => !o)}>
            Toggle drill
          </button>
          <PageTransition transitionKey={open ? 'open' : 'closed'} variant="drill">
            {open && <div>Drill body</div>}
          </PageTransition>
        </div>
      );
    }
    render(
      <RideMotionProvider>
        <DrillHarness />
      </RideMotionProvider>,
    );
    await settleFeatures();
    expect(screen.queryByText('Drill body')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Toggle drill' }));
    // Sync mounting with height animation: entering content is in the
    // document immediately and grows from 0 — no wait-mode gap.
    expect(screen.getByText('Drill body')).toBeInTheDocument();
    expect(screen.getByText('Drill body').parentElement?.className).toContain('overflow-hidden');

    fireEvent.click(screen.getByRole('button', { name: 'Toggle drill' }));
    // Exiting content stays mounted while its height animates to 0, then
    // leaves — siblings glide instead of jumping at removal time.
    expect(screen.getByText('Drill body')).toBeInTheDocument();
    expect(screen.getByText('Drill body').parentElement?.className).toContain('overflow-hidden');
    await waitFor(() => {
      expect(screen.queryByText('Drill body')).not.toBeInTheDocument();
    });
  });

  it('slide variant mounts stacked pages, marks exiting layer inert immediately, and swaps on pop', async () => {
    function SlideHarness() {
      const [detail, setDetail] = useState(false);
      return (
        <div className="relative h-64 overflow-hidden">
          <button type="button" onClick={() => setDetail((v) => !v)}>
            Toggle slide
          </button>
          <PageTransition
            transitionKey={detail ? 'detail' : 'root'}
            variant="slide"
            direction={detail ? 1 : -1}
          >
            {detail ? <div>Detail page</div> : <div>Root page</div>}
          </PageTransition>
        </div>
      );
    }

    render(
      <RideMotionProvider>
        <SlideHarness />
      </RideMotionProvider>,
    );
    await settleFeatures();
    expect(screen.getByText('Root page')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Toggle slide' }));
    const exitingRoot = screen.getByText('Root page').parentElement!;
    const enteringDetail = screen.getByText('Detail page').parentElement!;
    expect(enteringDetail.className).toContain('absolute');
    expect(enteringDetail.className).toContain('inset-0');
    expect(enteringDetail.style.willChange).toBe('');
    expect(exitingRoot).toHaveAttribute('inert');
    expect(exitingRoot).toHaveAttribute('aria-hidden', 'true');
    expect(exitingRoot.style.pointerEvents).toBe('none');

    await waitFor(() => {
      expect(screen.queryByText('Root page')).not.toBeInTheDocument();
      expect(screen.getByText('Detail page')).toBeInTheDocument();
    });
    expect(screen.getByText('Detail page').parentElement!.style.willChange).toBe('');

    fireEvent.click(screen.getByRole('button', { name: 'Toggle slide' }));
    const exitingDetail = screen.getByText('Detail page').parentElement!;
    expect(exitingDetail).toHaveAttribute('inert');
    expect(exitingDetail).toHaveAttribute('aria-hidden', 'true');
    await waitFor(() => {
      expect(screen.queryByText('Detail page')).not.toBeInTheDocument();
      expect(screen.getByText('Root page')).toBeInTheDocument();
    });
  });

  it('slide variant swaps instantly under prefers-reduced-motion', async () => {
    mockReducedMotion(true);
    function ReducedSlideHarness() {
      const [detail, setDetail] = useState(false);
      return (
        <div className="relative h-64 overflow-hidden">
          <button type="button" onClick={() => setDetail((v) => !v)}>
            Swap slide
          </button>
          <PageTransition
            transitionKey={detail ? 'detail' : 'root'}
            variant="slide"
            direction={detail ? 1 : -1}
          >
            {detail ? <div>Detail slide</div> : <div>Root slide</div>}
          </PageTransition>
        </div>
      );
    }

    render(
      <RideMotionProvider>
        <ReducedSlideHarness />
      </RideMotionProvider>,
    );
    await settleFeatures();

    fireEvent.click(screen.getByRole('button', { name: 'Swap slide' }));
    await act(async () => {
      await new Promise((r) => setTimeout(r, 30));
    });
    expect(screen.queryByText('Root slide')).not.toBeInTheDocument();
    expect(screen.getByText('Detail slide')).toBeInTheDocument();
  });

  it('swaps instantly under prefers-reduced-motion', async () => {
    mockReducedMotion(true);
    const user = userEvent.setup();
    render(
      <RideMotionProvider>
        <KeyedSwapHarness />
      </RideMotionProvider>,
    );
    await settleFeatures();

    await user.click(screen.getByRole('button', { name: 'Swap page' }));
    await act(async () => {
      await new Promise((r) => setTimeout(r, 30));
    });
    expect(screen.queryByText('Alpha page')).not.toBeInTheDocument();
    expect(screen.getByText('Beta page')).toBeInTheDocument();
  });

  it('resident ViewLayer goes inert immediately and hidden only after exit', async () => {
    function LayerHarness() {
      const [active, setActive] = useState<'one' | 'two'>('one');
      return (
        <div>
          <button type="button" onClick={() => setActive('two')}>
            Show two
          </button>
          <div className="relative">
            <ViewLayer active={active === 'one'} testId="layer-one">
              <div>Layer one</div>
            </ViewLayer>
            <ViewLayer active={active === 'two'} testId="layer-two">
              <div>Layer two</div>
            </ViewLayer>
          </div>
        </div>
      );
    }
    const user = userEvent.setup();
    render(
      <RideMotionProvider>
        <LayerHarness />
      </RideMotionProvider>,
    );
    await settleFeatures();

    const one = screen.getByTestId('layer-one');
    await waitFor(() => {
      expect(one.style.opacity).toBe('1');
    });

    await user.click(screen.getByRole('button', { name: 'Show two' }));
    expect(one).toHaveAttribute('inert');
    expect(one).toHaveAttribute('aria-hidden', 'true');
    expect(one.style.pointerEvents).toBe('none');
    expect(one.style.visibility).not.toBe('hidden');

    await waitFor(() => {
      expect(one.style.visibility).toBe('hidden');
    });
    expect(screen.getByTestId('layer-two')).not.toHaveAttribute('inert');
  });
});

describe('L2SandboxHost slot page transitions', () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.useRealTimers();
  });

  function renderHost(module: string) {
    return (
      <RideMotionProvider>
        <L2SandboxHost
          mod={makeMod(module)}
          context={makeContext(module)}
          themeSnapshot={themeSnapshot}
          isCompact={false}
        />
      </RideMotionProvider>
    );
  }

  it('gates the enter fade on iframe load, cross-fades slots, and never remounts the kept-alive iframe', async () => {
    const { rerender } = render(renderHost('mod-a'));
    await settleFeatures();
    const wrapperA = screen.getByTestId('l2-sandbox-slot-mod-a');
    const iframeA = screen.getByTestId('l2-sandbox-iframe-mod-a') as HTMLIFrameElement;

    // Cold load: the slot is logically active but not yet shown, so the
    // empty shell never fades in.
    expect(wrapperA).toHaveAttribute('data-view-active', 'true');
    expect(wrapperA.style.visibility).toBe('hidden');
    expect(wrapperA.style.opacity).toBe('0');

    fireLoad(iframeA);
    await waitFor(() => {
      expect(wrapperA.style.opacity).toBe('1');
    });
    expect(wrapperA).toHaveAttribute('data-view-shown', 'true');

    rerender(renderHost('mod-b'));
    const wrapperB = screen.getByTestId('l2-sandbox-slot-mod-b');

    // Inactive slot loses hit-testing/focus/screen-reader exposure at once,
    // but stays painted while its exit leg runs.
    expect(wrapperA).toHaveAttribute('inert');
    expect(wrapperA).toHaveAttribute('aria-hidden', 'true');
    expect(wrapperA.style.pointerEvents).toBe('none');
    expect(wrapperA.style.visibility).not.toBe('hidden');
    expect(wrapperB).toHaveAttribute('data-view-active', 'true');

    const iframeB = screen.getByTestId('l2-sandbox-iframe-mod-b') as HTMLIFrameElement;
    fireLoad(iframeB);
    await waitFor(() => {
      expect(wrapperB.style.opacity).toBe('1');
    });

    // Exit finished: the retired slot leaves the paint order, yet its guest
    // iframe is the very same DOM node — pooled, not reloaded.
    await waitFor(() => {
      expect(wrapperA.style.visibility).toBe('hidden');
    });
    expect(screen.getByTestId('l2-sandbox-iframe-mod-a')).toBe(iframeA);
    expect(wrapperB).not.toHaveAttribute('inert');

    // Switching back reuses the same warm slot and iframe node.
    rerender(renderHost('mod-a'));
    expect(screen.getByTestId('l2-sandbox-iframe-mod-a')).toBe(iframeA);
    await waitFor(() => {
      expect(wrapperA.style.opacity).toBe('1');
      expect(wrapperA).not.toHaveAttribute('inert');
    });
  });

  it('forwards per-frame native keyboard frames to the guest slot before any ride:insets event', async () => {
    render(renderHost('mod-a'));
    const iframeA = (await screen.findByTestId('l2-sandbox-iframe-mod-a')) as HTMLIFrameElement;

    // Capture the transferred guest port from the init handshake so the
    // test can observe exactly what the host pushes to the slot.
    let guestPort: MessagePort | null = null;
    const capturePort = (event: MessageEvent) => {
      if (event.ports?.[0]) guestPort = event.ports[0];
    };
    window.addEventListener('message', capturePort);
    fireLoad(iframeA);
    await settleFeatures();
    window.removeEventListener('message', capturePort);
    expect(guestPort).not.toBeNull();

    const pushed: Array<{ ime: number; keyboardAnimating?: boolean }> = [];
    (guestPort as unknown as MessagePort).onmessage = (event: MessageEvent) => {
      const data = event.data as { type?: string; insets?: { ime?: number }; keyboardAnimating?: boolean };
      if (data?.type === 'ride:insets') {
        pushed.push({ ime: data.insets?.ime ?? -1, keyboardAnimating: data.keyboardAnimating });
      }
    };

    const root = document.documentElement;
    try {
      // Native WindowInsetsAnimation onProgress writes only the host
      // root var + animating marker (no ride:insets event). The guest
      // must receive each frame immediately so its composer tracks the
      // keyboard 1:1 instead of waiting for the settle dispatch.
      root.style.setProperty('--keyboard-height', '150px');
      root.setAttribute('data-keyboard-animating', 'true');
      await waitFor(() => {
        expect(pushed).toContainEqual({ ime: 150, keyboardAnimating: true });
      });

      root.style.setProperty('--keyboard-height', '300px');
      await waitFor(() => {
        expect(pushed).toContainEqual({ ime: 300, keyboardAnimating: true });
      });

      // Settle: marker removal forwards the final frame unlocked.
      root.removeAttribute('data-keyboard-animating');
      await waitFor(() => {
        expect(pushed).toContainEqual({ ime: 300, keyboardAnimating: false });
      });
    } finally {
      root.style.removeProperty('--keyboard-height');
      root.removeAttribute('data-keyboard-animating');
    }
  });

  it('keeps guest insets stable when the slot wrapper scale-transforms', async () => {
    render(renderHost('mod-a'));
    const iframeA = (await screen.findByTestId('l2-sandbox-iframe-mod-a')) as HTMLIFrameElement;

    let guestPort: MessagePort | null = null;
    const capturePort = (event: MessageEvent) => {
      if (event.ports?.[0]) guestPort = event.ports[0];
    };
    window.addEventListener('message', capturePort);
    fireLoad(iframeA);
    await settleFeatures();
    window.removeEventListener('message', capturePort);
    expect(guestPort).not.toBeNull();

    const pushed: Array<{ top: number; bottom: number }> = [];
    (guestPort as unknown as MessagePort).onmessage = (event: MessageEvent) => {
      const data = event.data as { type?: string; insets?: { top?: number; bottom?: number } };
      if (data?.type === 'ride:insets') {
        pushed.push({ top: data.insets?.top ?? -1, bottom: data.insets?.bottom ?? -1 });
      }
    };

    // jsdom has no layout: give the iframe/layer/host-box stable layout
    // offsets so the host must measure layout geometry, not the
    // transformed bounding rect.
    const layer = iframeA.parentElement as HTMLElement;
    const hostBox = layer.parentElement as HTMLElement;
    const defineOffset = (el: HTMLElement, prop: string, value: number) =>
      Object.defineProperty(el, prop, { configurable: true, get: () => value });
    defineOffset(iframeA, 'offsetWidth', 394);
    defineOffset(iframeA, 'offsetHeight', 800);
    defineOffset(iframeA, 'offsetTop', 0);
    defineOffset(iframeA, 'offsetLeft', 0);
    defineOffset(layer, 'offsetTop', 0);
    defineOffset(layer, 'offsetLeft', 0);
    hostBox.getBoundingClientRect = () =>
      ({ top: 0, left: 0, width: 394, height: 800, right: 394, bottom: 800, x: 0, y: 0, toJSON: () => ({}) }) as DOMRect;

    // Settle raw insets once; remaining derives from the layout rect.
    window.dispatchEvent(
      new CustomEvent('ride:insets', { detail: { top: 47, right: 0, bottom: 26, left: 0, ime: 0 } }),
    );
    await settleFeatures();
    const baseline = pushed[pushed.length - 1];
    expect(baseline).toBeDefined();

    // ViewLayer scale animation end-state: the bounding rect shrinks by
    // the scale delta while layout geometry is unchanged. A resize /
    // transitionend resync must not push different remaining insets.
    iframeA.getBoundingClientRect = () =>
      ({ top: 6, left: 3, width: 388, height: 788, right: 391, bottom: 794, x: 3, y: 6, toJSON: () => ({}) }) as DOMRect;
    // Ancestor layers (TierLayer/ViewLayer/PageTransition) scale too:
    // the host box's own bounding rect shrinks by the same delta and
    // must not leak into the guest's remaining insets either.
    hostBox.getBoundingClientRect = () =>
      ({ top: 6, left: 3, width: 388, height: 788, right: 391, bottom: 794, x: 3, y: 6, toJSON: () => ({}) }) as DOMRect;
    window.dispatchEvent(new Event('resize'));
    await settleFeatures();
    expect(pushed[pushed.length - 1]).toEqual(baseline);
  });

  it('hides the retired slot immediately under prefers-reduced-motion', async () => {
    mockReducedMotion(true);
    const { rerender } = render(renderHost('mod-a'));
    await settleFeatures();
    const wrapperA = screen.getByTestId('l2-sandbox-slot-mod-a');
    fireLoad(screen.getByTestId('l2-sandbox-iframe-mod-a') as HTMLIFrameElement);
    await waitFor(() => {
      expect(wrapperA.style.opacity).toBe('1');
    });

    rerender(renderHost('mod-b'));
    fireLoad(screen.getByTestId('l2-sandbox-iframe-mod-b') as HTMLIFrameElement);
    await act(async () => {
      await new Promise((r) => setTimeout(r, 30));
    });

    expect(wrapperA.style.visibility).toBe('hidden');
    expect(wrapperA).toHaveAttribute('inert');
    const wrapperB = screen.getByTestId('l2-sandbox-slot-mod-b');
    expect(wrapperB.style.opacity).toBe('1');
  });
});
