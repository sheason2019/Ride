import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { RideMotionProvider, ToastProvider, TooltipProvider } from '@ride/ui';
import type { RideModuleSdk } from '@ride/sdk';
import en from '../i18n/en.json';
import zh from '../i18n/zh.json';
import { ChatApp } from '../chat/ChatApp';
import { installHttpApiMock, type MockStreamHandle } from './fixtures/httpMock';
import type { AgentView, ModelView, PeerSnapshot, PromptView } from '../shared/types';

if (!i18n.isInitialized) {
  void i18n.use(initReactI18next).init({
    resources: {
      en: { translation: en },
      zh: { translation: zh },
    },
    lng: 'en',
    fallbackLng: 'en',
    interpolation: { escapeValue: false },
  });
}

type MockROCallback = (entries: ResizeObserverEntry[]) => void;

class MockResizeObserver {
  static instances: MockResizeObserver[] = [];
  cb: MockROCallback;
  targets = new Set<Element>();

  constructor(cb: MockROCallback) {
    this.cb = cb;
    MockResizeObserver.instances.push(this);
  }
  observe(target: Element) {
    this.targets.add(target);
  }
  unobserve(target: Element) {
    this.targets.delete(target);
  }
  disconnect() {
    this.targets.clear();
  }
  static emitResize(target: Element, blockSize: number) {
    for (const ro of MockResizeObserver.instances) {
      if (ro.targets.has(target)) {
        ro.cb([
          {
            target,
            borderBoxSize: [{ blockSize, inlineSize: 600 }],
          } as unknown as ResizeObserverEntry,
        ]);
      }
    }
  }
}

let activeMock: MockStreamHandle | null = null;
const origRO = globalThis.ResizeObserver;
const origClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight');
const origClientWidth = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientWidth');
const origOffsetHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetHeight');
const measuredHeights = new WeakMap<Element, number>();

function installMockHeights(defaultRowHeight = 120, skeletonHeight = 52) {
  Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, get: () => 500 });
  Object.defineProperty(HTMLElement.prototype, 'clientWidth', { configurable: true, get: () => 600 });
  Object.defineProperty(HTMLElement.prototype, 'offsetHeight', {
    configurable: true,
    get(this: HTMLElement) {
      if (measuredHeights.has(this)) return measuredHeights.get(this)!;
      if (this.hasAttribute('data-index')) {
        return this.querySelector('[data-testid="chat-row-skeleton"]')
          ? skeletonHeight
          : defaultRowHeight;
      }
      return 0;
    },
  });
}

afterEach(() => {
  cleanup();
  activeMock?.restore();
  activeMock = null;
  MockResizeObserver.instances = [];
  globalThis.ResizeObserver = origRO;
  if (origClientHeight) {
    Object.defineProperty(HTMLElement.prototype, 'clientHeight', origClientHeight);
  }
  if (origClientWidth) {
    Object.defineProperty(HTMLElement.prototype, 'clientWidth', origClientWidth);
  }
  if (origOffsetHeight) {
    Object.defineProperty(HTMLElement.prototype, 'offsetHeight', origOffsetHeight);
  }
});

function makeSdk(): RideModuleSdk {
  return {
    theme: {
      getSnapshot: () => ({ mode: 'light', nativeVibrancy: false }),
      onChange: () => () => {},
    },
    preferences: {
      get: () => ({ theme: 'system', locale: 'system' }),
      setTheme: vi.fn().mockResolvedValue({ theme: 'system', locale: 'system' }),
      setLocale: vi.fn().mockResolvedValue({ theme: 'system', locale: 'system' }),
      subscribe: vi.fn().mockReturnValue(() => {}),
    },
    navigation: {
      navigateApp: vi.fn().mockResolvedValue(undefined),
      goBack: vi.fn().mockResolvedValue(undefined),
      getState: () => ({
        entries: [],
        activeModuleId: null,
        activeAppPath: '/m/ghcr.io%2Fsheason2019%2Fride-std-chat',
        centralReady: true,
        connectionReady: true,
        centralLabel: 'Local',
        pendingModuleCount: 0,
      }),
      subscribeState: vi.fn().mockReturnValue(() => {}),
    },
    layout: {
      getSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 }),
      getKeyboardHeight: () => 0,
      getWindowChromeTop: () => 0,
      isKeyboardAnimating: () => false,
      subscribeInsets: () => () => {},
      getPlatform: () => 'linux',
      getLocale: () => 'en',
    },
  };
}

const AGENT: AgentView = {
  id: 'agent-scroll',
  name: 'Long Chat',
  model: 'glm-5.4',
  effort: null,
  description: null,
  avatar: null,
  state: 'Idle',
  state_label: 'idle',
  busy: false,
  failed: null,
  interrupted: false,
  usage: null,
  usage_parts: [],
  context_label: null,
  status_label: 'idle',
};

const MODELS: ModelView[] = [
  { name: 'glm-5.4', provider: 'zhipu', input: ['text'], effort: [] },
];

function makeRow(idx: number): PromptView {
  return {
    id: `row-${idx}`,
    role: idx % 2 === 0 ? 'User' : 'Assistant',
    status: 'Complete',
    badges: [],
    images: [],
    parts: [{ Content: { text: `Message ${idx}`, image_sizes: [] } }],
  };
}

function parseTranslateY(el: HTMLElement): number {
  const m = /translateY\((-?\d+(?:\.\d+)?)px\)/.exec(el.style.transform);
  return m ? Number(m[1]) : 0;
}

function setupViewport(viewport: HTMLElement, initialTop: number) {
  let top = initialTop;
  const maxHeight = 100_000;
  Object.defineProperty(viewport, 'clientHeight', { configurable: true, get: () => 500 });
  Object.defineProperty(viewport, 'scrollHeight', { configurable: true, get: () => maxHeight });
  Object.defineProperty(viewport, 'scrollTop', {
    configurable: true,
    get: () => top,
    set: (v: number) => {
      top = Math.max(0, v);
    },
  });
  Object.defineProperty(viewport, 'scrollTo', {
    configurable: true,
    value: ({ top: next }: ScrollToOptions) => {
      if (typeof next === 'number') top = Math.max(0, next);
    },
  });
  return {
    getTop: () => top,
    setTop: (v: number) => {
      top = v;
    },
  };
}

describe('Chat message list scroll stability', () => {
  it('compensates backward scroll when skeletons above the anchor resolve to null (0px) and tall rows', async () => {
    await i18n.changeLanguage('en');
    globalThis.ResizeObserver = MockResizeObserver as unknown as typeof ResizeObserver;
    installMockHeights();

    const pending = new Map<number, (row: PromptView | null) => void>();
    const rowCount = 30;
    const rpcCall = vi.fn().mockImplementation(async (request: Record<string, unknown>) => {
      if (request.op === 'snapshot') {
        return {
          selected: AGENT.id,
          agents: [AGENT],
          models: MODELS,
          commands: [],
          chrome_slots: [],
          panel_rows: [],
          live_state: { busy: false, state_label: null, started: true, row_count: rowCount, inbox: [] },
        } satisfies PeerSnapshot;
      }
      if (request.op === 'prompt_at') {
        const idx = Number(request.index);
        if (idx >= 24) return makeRow(idx);
        return await new Promise<PromptView | null>((resolve) => {
          pending.set(idx, resolve);
        });
      }
      return { ok: true };
    });

    activeMock = installHttpApiMock({
      onRpc: rpcCall,
      initialStream: [
        { type: 'agents', data: [AGENT] },
        { type: 'models', data: MODELS },
        {
          type: 'conversation_step',
          selected: AGENT.id,
          step: 'Whole',
          live: { busy: false, state_label: null, started: true, row_count: rowCount, inbox: [] },
        },
      ],
    });

    const { container } = render(
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <div style={{ height: '500px', display: 'flex' }}>
              <ChatApp sdk={makeSdk()} />
            </div>
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>,
    );

    const viewport = await screen.findByTestId('chat-scroll-viewport');
    const scroller = setupViewport(viewport, 3100);

    // Scroll upward (backward direction) into the unhydrated skeleton region (rows < 24)
    fireEvent.wheel(viewport, { deltaY: -400 });
    scroller.setTop(2000);
    fireEvent.scroll(viewport);
    fireEvent.wheel(viewport, { deltaY: -400 });
    scroller.setTop(1600);
    fireEvent.scroll(viewport);

    await waitFor(() => {
      expect(container.querySelector('[data-index="19"]')).not.toBeNull();
      expect(container.querySelector('[data-index="20"]')).not.toBeNull();
      expect(container.querySelector('[data-index="25"]')).not.toBeNull();
    });

    const anchorEl = container.querySelector('[data-index="25"]') as HTMLElement;
    const row19El = container.querySelector('[data-index="19"]') as HTMLElement;
    const row20El = container.querySelector('[data-index="20"]') as HTMLElement;

    // Confirm skeletons were measured at 52px via ResizeObserver while scrolling backward
    await act(async () => {
      MockResizeObserver.emitResize(row19El, 52);
      MockResizeObserver.emitResize(row20El, 52);
    });

    // Place viewport just past row 20 (using post-skeleton-measure geometry) while scrolling backward
    const row20Bottom = parseTranslateY(container.querySelector('[data-index="20"]') as HTMLElement) + 52;
    scroller.setTop(row20Bottom + 10);
    fireEvent.scroll(viewport);

    // Capture anchor viewport-relative offset right after skeleton measurement
    const beforeAnchorOffset = parseTranslateY(anchorEl) - scroller.getTop();

    // Now row 19 resolves to null (0px absorbed tool result) and row 20 resolves to a tall 420px message
    await act(async () => {
      measuredHeights.set(row20El, 420);
      pending.get(19)?.(null);
      pending.get(20)?.(makeRow(20));
      await Promise.resolve();
      await Promise.resolve();
    });
    await act(async () => {
      MockResizeObserver.emitResize(row20El, 420);
    });

    const afterAnchorEl = container.querySelector('[data-index="25"]') as HTMLElement;
    const afterAnchorOffset = parseTranslateY(afterAnchorEl) - scroller.getTop();
    expect(Math.abs(afterAnchorOffset - beforeAnchorOffset)).toBeLessThanOrEqual(1);
  });

  it('adjusts scrollTop immediately when an unmounted absorbed null row resolves above the viewport', async () => {
    await i18n.changeLanguage('en');
    globalThis.ResizeObserver = MockResizeObserver as unknown as typeof ResizeObserver;
    installMockHeights();

    const pending = new Map<number, (row: PromptView | null) => void>();
    const rowCount = 40;
    const rpcCall = vi.fn().mockImplementation(async (request: Record<string, unknown>) => {
      if (request.op === 'snapshot') {
        return {
          selected: AGENT.id,
          agents: [AGENT],
          models: MODELS,
          commands: [],
          chrome_slots: [],
          panel_rows: [],
          live_state: { busy: false, state_label: null, started: true, row_count: rowCount, inbox: [] },
        } satisfies PeerSnapshot;
      }
      if (request.op === 'prompt_at') {
        const idx = Number(request.index);
        if (idx === 5) {
          return await new Promise<PromptView | null>((resolve) => {
            pending.set(5, resolve);
          });
        }
        return makeRow(idx);
      }
      return { ok: true };
    });

    activeMock = installHttpApiMock({
      onRpc: rpcCall,
      initialStream: [
        { type: 'agents', data: [AGENT] },
        { type: 'models', data: MODELS },
        {
          type: 'conversation_step',
          selected: AGENT.id,
          step: 'Whole',
          live: { busy: false, state_label: null, started: true, row_count: rowCount, inbox: [] },
        },
      ],
    });

    const { container } = render(
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <div style={{ height: '500px', display: 'flex' }}>
              <ChatApp sdk={makeSdk()} />
            </div>
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>,
    );

    const viewport = await screen.findByTestId('chat-scroll-viewport');
    const scroller = setupViewport(viewport, 3000);

    // Unpin near row 5 so ensureVisibleRowsLoaded fires prompt_at for row 5
    fireEvent.wheel(viewport, { deltaY: -300 });
    scroller.setTop(680);
    fireEvent.scroll(viewport);

    await waitFor(() => {
      expect(pending.has(5)).toBe(true);
    });

    // Fling down past row 5 so row 5 unmounts while its prompt_at is still in flight
    fireEvent.wheel(viewport, { deltaY: 1800 });
    scroller.setTop(2600);
    fireEvent.scroll(viewport);

    await waitFor(() => {
      expect(container.querySelector('[data-index="5"]')).toBeNull();
      expect(container.querySelector('[data-index="22"]')).not.toBeNull();
    });

    const topBefore = scroller.getTop();
    const anchorBefore = parseTranslateY(container.querySelector('[data-index="22"]') as HTMLElement);
    const relBefore = anchorBefore - topBefore;

    // Row 5 (offscreen above viewport, still estimated at 120px) resolves to null (0px)
    await act(async () => {
      pending.get(5)?.(null);
      await Promise.resolve();
      await Promise.resolve();
    });

    const topAfter = scroller.getTop();
    const anchorAfter = parseTranslateY(container.querySelector('[data-index="22"]') as HTMLElement);
    const relAfter = anchorAfter - topAfter;

    // Row 5 was previously measured as a 52px skeleton (or 120px if never mounted)
    expect(topAfter).toBeLessThan(topBefore);
    expect(Math.abs(relAfter - relBefore)).toBeLessThanOrEqual(1);
  });

  it('preserves live compositor scrollTop when applying an above-fold resize delta without a preceding scroll event', async () => {
    await i18n.changeLanguage('en');
    globalThis.ResizeObserver = MockResizeObserver as unknown as typeof ResizeObserver;
    installMockHeights();

    const rowCount = 30;
    const rpcCall = vi.fn().mockImplementation(async (request: Record<string, unknown>) => {
      if (request.op === 'snapshot') {
        return {
          selected: AGENT.id,
          agents: [AGENT],
          models: MODELS,
          commands: [],
          chrome_slots: [],
          panel_rows: [],
          live_state: { busy: false, state_label: null, started: true, row_count: rowCount, inbox: [] },
        } satisfies PeerSnapshot;
      }
      if (request.op === 'prompt_at') {
        return makeRow(Number(request.index));
      }
      return { ok: true };
    });

    activeMock = installHttpApiMock({
      onRpc: rpcCall,
      initialStream: [
        { type: 'agents', data: [AGENT] },
        { type: 'models', data: MODELS },
        {
          type: 'conversation_step',
          selected: AGENT.id,
          step: 'Whole',
          live: { busy: false, state_label: null, started: true, row_count: rowCount, inbox: [] },
        },
      ],
    });

    const { container } = render(
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <div style={{ height: '500px', display: 'flex' }}>
              <ChatApp sdk={makeSdk()} />
            </div>
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>,
    );

    const viewport = await screen.findByTestId('chat-scroll-viewport');
    const scroller = setupViewport(viewport, 3000);

    // Unpin and scroll up to pick a real mounted row above viewport
    fireEvent.wheel(viewport, { deltaY: -200 });
    scroller.setTop(2000);
    fireEvent.scroll(viewport);

    await waitFor(() => {
      const mounted = container.querySelectorAll('[data-index]');
      expect(mounted.length).toBeGreaterThan(2);
    });

    const mountedRows = Array.from(container.querySelectorAll('[data-index]')) as HTMLElement[];
    const firstRow = mountedRows[0];
    const firstIdx = Number(firstRow.getAttribute('data-index'));
    const firstStart = parseTranslateY(firstRow);
    const beforeHeight = firstRow.offsetHeight;
    // Place liveTop strictly below firstRow.end so the row is genuinely above-fold
    // regardless of whether ChatApp's hydration rAF has already settled.
    const liveTop = firstStart + beforeHeight + 40;

    // Position JS scrollOffset at liveTop - 180, then advance live DOM scrollTop to liveTop WITHOUT a scroll event
    scroller.setTop(liveTop - 180);
    fireEvent.scroll(viewport);
    scroller.setTop(liveTop);

    const delta = 320 - beforeHeight;
    measuredHeights.set(firstRow, 320);
    await act(async () => {
      MockResizeObserver.emitResize(firstRow, 320);
    });

    // Must apply delta relative to live scrollTop (liveTop + delta), NOT stale (liveTop - 180 + delta)
    expect(scroller.getTop()).toBe(liveTop + delta);
    expect(firstIdx).toBeGreaterThanOrEqual(0);
  });
});
