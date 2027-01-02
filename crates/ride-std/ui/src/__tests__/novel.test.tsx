import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RideMotionProvider, ToastProvider, TooltipProvider } from '@ride/ui';
import { connectHostBridge, type RideModuleSdk } from '@ride/sdk';
import stdEn from '../i18n/en.json';
import stdZh from '../i18n/zh.json';
import { NovelApp } from '../novel/NovelApp';
import type {
  NovelSaveSummary,
  NovelStreamEvent,
  PublicNovelDetailView,
  SaveSessionView,
} from '../novel/types';

if (!i18n.isInitialized) {
  void i18n.use(initReactI18next).init({
    resources: {
      en: { translation: stdEn },
      zh: { translation: stdZh },
    },
    lng: 'zh',
    fallbackLng: 'en',
    interpolation: { escapeValue: false },
  });
}

function makeSdk(initialSubPath = '/'): {
  sdk: RideModuleSdk;
  backHandlers: Array<() => boolean>;
} {
  const subPathStack: string[] = [initialSubPath];
  const subPathListeners = new Set<(subPath: string) => void>();
  const backHandlers: Array<() => boolean> = [];
  const emitSubPath = () => {
    const cur = subPathStack[subPathStack.length - 1] ?? '/';
    for (const cb of subPathListeners) cb(cur);
  };
  const sdk: RideModuleSdk = {
    theme: {
      getSnapshot: () => ({ mode: 'light' }),
      onChange: () => () => {},
    },
    navigation: {
      navigateApp: vi.fn().mockResolvedValue(undefined),
      goBack: vi.fn().mockImplementation(async () => {
        if (subPathStack.length > 1) {
          subPathStack.pop();
          emitSubPath();
        }
      }),
      getSubPath: () => subPathStack[subPathStack.length - 1] ?? '/',
      navigateSubPath: (subPath, options) => {
        if (options?.replace) {
          subPathStack[subPathStack.length - 1] = subPath;
        } else if (subPathStack[subPathStack.length - 1] !== subPath) {
          subPathStack.push(subPath);
        }
        emitSubPath();
      },
      subscribeSubPath: (cb) => {
        subPathListeners.add(cb);
        return () => {
          subPathListeners.delete(cb);
        };
      },
      registerBackHandler: (handler) => {
        backHandlers.push(handler);
        return () => {
          const idx = backHandlers.lastIndexOf(handler);
          if (idx >= 0) backHandlers.splice(idx, 1);
        };
      },
    },
    layout: {
      getSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 }),
      getKeyboardHeight: () => 0,
      getWindowChromeTop: () => 0,
      isKeyboardAnimating: () => false,
      subscribeInsets: () => () => {},
      getPlatform: () => 'linux',
      getLocale: () => 'zh',
    },
  };
  return { sdk, backHandlers };
}

class MockEventSource {
  static instances: MockEventSource[] = [];
  static CLOSED = 2;
  readyState = 1;
  onopen: (() => void) | null = null;
  onmessage: ((ev: MessageEvent) => void) | null = null;
  onerror: (() => void) | null = null;
  url: string;
  constructor(url: string) {
    this.url = url;
    MockEventSource.instances.push(this);
  }
  emit(payload: NovelStreamEvent) {
    this.onmessage?.({ data: JSON.stringify(payload) } as MessageEvent);
  }
  close() {
    this.readyState = MockEventSource.CLOSED;
  }
}

const origFetch = globalThis.fetch;
const origES = globalThis.EventSource;

afterEach(() => {
  globalThis.fetch = origFetch;
  globalThis.EventSource = origES;
  MockEventSource.instances = [];
  sessionStorage.clear();
});

describe('NovelApp C-End Dynamic Novel MiniApp UI', () => {
  it('renders spoiler-free cover view, starts in one tap, streams prose, converges choices, and enables bounded free input', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    globalThis.EventSource = MockEventSource as unknown as typeof EventSource;

    const detail: PublicNovelDetailView = {
      id: 'mist-harbor-clocktower',
      title: '雾港旧钟楼',
      genre: '悬疑',
      tagline: '第十三声钟响',
      synopsis: '暴雨夜的修表匠调查。',
      pov: '第二人称',
      tone: '冷峻',
      chapter_titles: ['第一幕 · 湿冷门廊'],
      characters: [
        {
          id: 'lin-yan',
          name: '林砚',
          role: '巡夜人',
          personality: '警惕',
          appearance: '油布大衣',
          background: '',
          relationship: '试探',
        },
      ],
      updated_at: '100',
    };
    const saves: NovelSaveSummary[] = [];
    const rpcCalls: Record<string, unknown>[] = [];

    globalThis.fetch = vi.fn(async (_input: RequestInfo | URL, init?: RequestInit) => {
      const req = JSON.parse(String(init?.body ?? '{}')) as Record<string, unknown>;
      rpcCalls.push(req);
      if (req.op === 'list_novels') {
        return new Response(
          JSON.stringify({
            ok: true,
            data: {
              novels: [
                {
                  id: detail.id,
                  title: detail.title,
                  genre: detail.genre,
                  tagline: detail.tagline,
                  chapter_count: 1,
                  character_count: 1,
                  save_count: saves.length,
                  updated_at: '100',
                },
              ],
              recent_saves: saves,
            },
          }),
          { status: 200 },
        );
      }
      if (req.op === 'get_novel') {
        return new Response(JSON.stringify({ ok: true, data: { novel: detail, saves } }), {
          status: 200,
        });
      }
      if (req.op === 'list_models') {
        return new Response(
          JSON.stringify({
            ok: true,
            data: {
              models: [
                { name: 'glm-5.4', provider: 'zai-coding-cn', id: 'glm-5.4' },
                { name: 'glm-5.3-flash', provider: 'zai-coding-cn', id: 'glm-5.3-flash' },
              ],
            },
          }),
          { status: 200 },
        );
      }
      if (req.op === 'create_save') {
        const created: NovelSaveSummary = {
          save_id: 'save-1',
          novel_id: detail.id,
          title: '存档 1',
          chapter_title: '第一幕 · 湿冷门廊',
          turn_count: 0,
          model: 'glm-5.4',
          updated_at: '101',
        };
        saves.push(created);
        return new Response(JSON.stringify({ ok: true, data: { save: created } }), { status: 200 });
      }
      if (req.op === 'start_save') {
        const target = saves.find((s) => s.save_id === req.save_id) ?? saves[0];
        if (target) target.turn_count = 1;
        return new Response(
          JSON.stringify({ ok: true, data: { accepted: true, save: target } }),
          { status: 200 },
        );
      }
      if (req.op === 'update_save_config') {
        const target = saves.find((s) => s.save_id === req.save_id) ?? saves[0];
        if (target) {
          if (typeof req.title === 'string' && req.title.trim()) target.title = req.title.trim();
          if (typeof req.model === 'string' && req.model.trim()) target.model = req.model.trim();
        }
        return new Response(JSON.stringify({ ok: true, data: { save: target } }), { status: 200 });
      }
      if (req.op === 'choose_action') {
        return new Response(
          JSON.stringify({ ok: true, data: { accepted: true, turn_count: 2 } }),
          { status: 200 },
        );
      }
      return new Response(JSON.stringify({ ok: true, data: {} }), { status: 200 });
    }) as unknown as typeof fetch;

    render(
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <NovelApp sdk={makeSdk().sdk} />
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>,
    );

    // Bookshelf renders story without CMS create button or raw "0 saves" label.
    await screen.findByTestId('novel-item-mist-harbor-clocktower');
    expect(screen.queryByTestId('novel-create-open-btn')).not.toBeInTheDocument();
    expect(screen.queryByText(/0 saves/i)).not.toBeInTheDocument();

    // Open spoiler-free book cover view (no CMS blueprint editors, secret input, or refresh button).
    expect(screen.queryByRole('button', { name: '刷新' })).not.toBeInTheDocument();
    await user.click(screen.getByTestId('novel-item-mist-harbor-clocktower'));
    await screen.findByTestId('novel-cover-card');
    expect(screen.queryByText('匿名信是他寄的')).not.toBeInTheDocument();
    expect(screen.queryByTestId('novel-save-blueprint-btn')).not.toBeInTheDocument();
    expect(screen.getByTestId('novel-cast-card')).toHaveTextContent('林砚');
    expect(screen.getByTestId('novel-chapters-card')).toHaveTextContent('第一幕 · 湿冷门廊');

    await user.click(screen.getByTestId('novel-more-actions-btn'));
    await screen.findByTestId('novel-delete-menu-item');
    expect(screen.queryByText('刷新')).not.toBeInTheDocument();
    await user.keyboard('{Escape}');

    // Detail page shows a single primary CTA and no "周目" terminology or standalone saves list.
    expect(screen.queryByTestId('novel-saves-card')).not.toBeInTheDocument();
    expect(screen.queryByText(/周目/)).not.toBeInTheDocument();
    expect(screen.queryByTestId('novel-model-picker')).not.toBeInTheDocument();

    // Clicking the primary button opens the save picker dialog with New Save.
    await user.click(screen.getByTestId('novel-start-play-btn'));
    await screen.findByTestId('novel-saves-dialog');
    expect(screen.queryByTestId('novel-model-picker')).not.toBeInTheDocument();

    await user.click(screen.getByTestId('novel-new-save-btn'));

    await waitFor(() => {
      expect(rpcCalls.some((c) => c.op === 'create_save' && c.novel_id === detail.id)).toBe(true);
      expect(screen.getByTestId('novel-play-screen')).toBeInTheDocument();
      expect(MockEventSource.instances.some((i) => i.url.includes('save_id=save-1'))).toBe(true);
    });

    const es = MockEventSource.instances.find((i) => i.url.includes('save_id=save-1'))!;
    const snapshot: SaveSessionView = {
      save: saves[0],
      novel_title: detail.title,
      state: {
        novel_id: detail.id,
        save_id: 'save-1',
        title: '存档 1',
        chapter_title: '第一幕 · 湿冷门廊',
        turn_count: 0,
        choices: [],
      },
      characters: detail.characters,
      scenes: [],
      busy: false,
      status: 'idle',
      choices: [],
    };

    act(() => {
      es.emit({ type: 'snapshot', session: snapshot });
    });

    // New save waits on pre-start card so user can tweak save settings before beginning.
    expect(screen.getByTestId('novel-prestart-card')).toBeInTheDocument();
    expect(screen.getByTestId('novel-begin-story-btn')).toBeInTheDocument();
    expect(screen.queryByTestId('novel-inline-loading')).not.toBeInTheDocument();

    // Model selection lives inside the top-right save settings sheet.
    await user.click(screen.getByTestId('novel-dossier-btn'));
    await screen.findByTestId('novel-model-picker');
    await user.click(await screen.findByTestId('novel-model-option-glm-5.3-flash'));
    await waitFor(() => {
      expect(
        rpcCalls.some(
          (c) =>
            c.op === 'update_save_config' &&
            c.save_id === 'save-1' &&
            c.model === 'glm-5.3-flash',
        ),
      ).toBe(true);
    });
    await user.click(screen.getByRole('button', { name: '关闭' }));
    expect(screen.getByTestId('novel-prestart-card')).toHaveTextContent('glm-5.3-flash');

    // Clicking Begin Story triggers start_save and enters inline loading.
    await user.click(screen.getByTestId('novel-begin-story-btn'));
    await waitFor(() => {
      expect(rpcCalls.some((c) => c.op === 'start_save' && c.save_id === 'save-1')).toBe(true);
    });
    const scroller = screen.getByTestId('novel-play-scroller');
    expect(scroller).toContainElement(screen.getByTestId('novel-inline-loading'));
    expect(screen.queryByTestId('novel-prestart-card')).not.toBeInTheDocument();
    expect(screen.queryByTestId('novel-opening-curtain')).not.toBeInTheDocument();
    expect(screen.queryByTestId('novel-choice-dock')).not.toBeInTheDocument();

    act(() => {
      es.emit({ type: 'prose_delta', turn_id: 't1', delta: '海雾顺着石阶往上爬。' });
      es.emit({
        type: 'turn_presented',
        state: { ...snapshot.state, last_presented_turn_id: 't1' },
        choices: [
          { id: 'knock', label: '轻敲侧门试探', tone: 'primary' },
          { id: 'peek', label: '透过门缝观察', tone: 'insight' },
        ],
      });
      es.emit({ type: 'status', busy: false, status: 'idle' });
    });

    await waitFor(() => {
      expect(screen.queryByTestId('novel-inline-loading')).not.toBeInTheDocument();
      expect(screen.getByTestId('novel-prose-scene')).toHaveTextContent('海雾顺着石阶往上爬。');
      expect(scroller).toContainElement(screen.getByTestId('novel-choice-dock'));
      expect(screen.getByTestId('novel-choice-btn-knock')).toBeInTheDocument();
      expect(screen.getByTestId('novel-choice-submit-btn')).toBeDisabled();
      expect(screen.queryByTestId('novel-free-input-form')).not.toBeInTheDocument();
    });

    // Two-step Select -> Confirm prevents mis-taps while scrolling.
    await user.click(screen.getByTestId('novel-choice-btn-knock'));
    expect(screen.getByTestId('novel-choice-btn-knock')).toHaveAttribute('aria-pressed', 'true');
    expect(screen.getByTestId('novel-choice-submit-btn')).toBeEnabled();
    expect(rpcCalls.some((c) => c.op === 'choose_action')).toBe(false);

    await user.click(screen.getByTestId('novel-choice-btn-peek'));
    expect(screen.getByTestId('novel-choice-btn-peek')).toHaveAttribute('aria-pressed', 'true');
    expect(screen.getByTestId('novel-choice-btn-knock')).toHaveAttribute('aria-pressed', 'false');
    expect(rpcCalls.some((c) => c.op === 'choose_action')).toBe(false);

    await user.click(screen.getByTestId('novel-choice-btn-knock'));
    await user.click(screen.getByTestId('novel-choice-submit-btn'));
    await waitFor(() => {
      expect(rpcCalls.some((c) => c.op === 'choose_action' && c.choice_id === 'knock')).toBe(true);
    });

    act(() => {
      es.emit({
        type: 'turn_presented',
        state: { ...snapshot.state, turn_count: 2, last_presented_turn_id: 't2' },
        choices: [{ id: 'retreat', label: '暂且退回港口', tone: 'cautious' }],
        free_input: {
          enabled: true,
          prompt: '输入守钟日志上的四位暗号',
          placeholder: '四位数字',
          max_length: 8,
        },
      });
      es.emit({ type: 'status', busy: false, status: 'idle' });
    });

    await waitFor(() => {
      const form = screen.getByTestId('novel-free-input-form');
      expect(form).toBeInTheDocument();
      expect(screen.getByTestId('novel-free-input-field')).toHaveAttribute('maxlength', '8');
      expect(screen.getByTestId('novel-choice-submit-btn')).toBeDisabled();
    });

    await user.type(screen.getByTestId('novel-free-input-field'), '1314');
    expect(screen.getByTestId('novel-choice-submit-btn')).toBeEnabled();
    await user.click(screen.getByTestId('novel-choice-submit-btn'));
    await waitFor(() => {
      expect(rpcCalls.some((c) => c.op === 'choose_action' && c.input_text === '1314')).toBe(true);
    });

    // Multi-round continuation streams separate narrator scenes cleanly by turn_id.
    act(() => {
      es.emit({ type: 'prose_delta', turn_id: 't3-r1', delta: '第一拍展开。' });
      es.emit({ type: 'prose_delta', turn_id: 't3-r2', delta: '第二拍续写。' });
      es.emit({
        type: 'turn_presented',
        state: { ...snapshot.state, turn_count: 3, last_presented_turn_id: 't3' },
        choices: [{ id: 'continue', label: '继续阅读', tone: 'primary' }],
      });
      es.emit({ type: 'status', busy: false, status: 'idle' });
    });

    await waitFor(() => {
      const scenes = screen.getAllByTestId('novel-prose-scene');
      expect(scenes[scenes.length - 2]).toHaveTextContent('第一拍展开。');
      expect(scenes[scenes.length - 1]).toHaveTextContent('第二拍续写。');
      expect(screen.getByTestId('novel-choice-btn-continue')).toBeInTheDocument();
      expect(screen.queryByTestId('novel-choice-submit-btn')).not.toBeInTheDocument();
    });

    // Single page-turn choice submits directly in 1 tap.
    await user.click(screen.getByTestId('novel-choice-btn-continue'));
    await waitFor(() => {
      expect(rpcCalls.some((c) => c.op === 'choose_action' && c.choice_id === 'continue')).toBe(
        true,
      );
    });
  });

  it('shows Continue Reading card grouped by novel with latest progress when recent_saves exist', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    globalThis.EventSource = MockEventSource as unknown as typeof EventSource;

    const olderSave: NovelSaveSummary = {
      save_id: 'save-older',
      novel_id: 'mist-harbor-clocktower',
      title: '存档 1',
      chapter_title: '第一幕 · 湿冷门廊',
      turn_count: 1,
      updated_at: '100',
    };
    const latestSave: NovelSaveSummary = {
      save_id: 'save-recent',
      novel_id: 'mist-harbor-clocktower',
      title: '存档 2',
      chapter_title: '第二幕 · 逆转齿轮',
      turn_count: 4,
      updated_at: '200',
    };

    globalThis.fetch = vi.fn(async (_input: RequestInfo | URL, init?: RequestInit) => {
      const req = JSON.parse(String(init?.body ?? '{}')) as Record<string, unknown>;
      if (req.op === 'list_novels') {
        return new Response(
          JSON.stringify({
            ok: true,
            data: {
              novels: [
                {
                  id: 'mist-harbor-clocktower',
                  title: '雾港旧钟楼',
                  genre: '悬疑',
                  tagline: '第十三声钟响',
                  chapter_count: 2,
                  character_count: 2,
                  save_count: 2,
                  updated_at: '200',
                },
              ],
              recent_saves: [olderSave, latestSave],
            },
          }),
          { status: 200 },
        );
      }
      return new Response(JSON.stringify({ ok: true, data: {} }), { status: 200 });
    }) as unknown as typeof fetch;

    render(
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <NovelApp sdk={makeSdk().sdk} />
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>,
    );

    const card = await screen.findByTestId('novel-continue-card');
    expect(card).toHaveTextContent('继续阅读');
    expect(card).toHaveTextContent('雾港旧钟楼');
    expect(card).toHaveTextContent('第二幕 · 逆转齿轮');
    expect(card).not.toHaveTextContent('存档 1');
    expect(card).not.toHaveTextContent('存档 2');
    expect(screen.getAllByTestId(/^novel-continue-item-/)).toHaveLength(1);

    await user.click(screen.getByTestId('novel-continue-item-mist-harbor-clocktower'));
    await waitFor(() => {
      expect(screen.getByTestId('novel-play-screen')).toBeInTheDocument();
    });
  });

  it('hydrates deep sub-route from sdk.navigation and unwinds play -> detail -> library via registerBackHandler', async () => {
    await i18n.changeLanguage('zh');
    globalThis.EventSource = MockEventSource as unknown as typeof EventSource;

    const { sdk, backHandlers } = makeSdk('/novels/mist-harbor-clocktower/play/save-1');

    globalThis.fetch = vi.fn(async (_input: RequestInfo | URL, init?: RequestInit) => {
      const req = JSON.parse(String(init?.body ?? '{}')) as Record<string, unknown>;
      if (req.op === 'get_novel') {
        return new Response(
          JSON.stringify({
            ok: true,
            data: {
              novel: {
                id: 'mist-harbor-clocktower',
                title: '雾港旧钟楼',
                genre: '悬疑',
                tagline: '第十三声钟响',
                synopsis: '暴雨夜的修表匠调查。',
                pov: '第二人称',
                tone: '冷峻',
                chapter_titles: ['第一幕 · 湿冷门廊'],
                characters: [],
                updated_at: '100',
              },
              saves: [],
            },
          }),
          { status: 200 },
        );
      }
      if (req.op === 'list_models') {
        return new Response(JSON.stringify({ ok: true, data: { models: [] } }), { status: 200 });
      }
      if (req.op === 'list_novels') {
        return new Response(
          JSON.stringify({ ok: true, data: { novels: [], recent_saves: [] } }),
          { status: 200 },
        );
      }
      return new Response(JSON.stringify({ ok: true, data: {} }), { status: 200 });
    }) as unknown as typeof fetch;

    render(
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <NovelApp sdk={sdk} />
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>,
    );

    expect(screen.getByTestId('novel-play-screen')).toBeInTheDocument();
    expect(sdk.navigation.getSubPath?.()).toBe('/novels/mist-harbor-clocktower/play/save-1');
    expect(backHandlers.length).toBeGreaterThan(0);

    // Back from play -> detail
    act(() => {
      expect(backHandlers[backHandlers.length - 1]()).toBe(true);
    });
    await waitFor(() => {
      expect(screen.getByTestId('novel-detail-screen')).toBeInTheDocument();
      expect(sdk.navigation.getSubPath?.()).toBe('/novels/mist-harbor-clocktower');
    });

    // Back from detail -> library
    act(() => {
      expect(backHandlers[backHandlers.length - 1]()).toBe(true);
    });
    await waitFor(() => {
      expect(screen.getByTestId('novel-library-screen')).toBeInTheDocument();
      expect(sdk.navigation.getSubPath?.()).toBe('/');
    });
    expect(backHandlers.length).toBe(0);
  });

  it('reactively updates bookshelf and cover view from SSE catalog and novel_detail events', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    globalThis.EventSource = MockEventSource as unknown as typeof EventSource;

    const initialDetail: PublicNovelDetailView = {
      id: 'live-story',
      title: '初始标题',
      genre: '悬疑',
      tagline: '初版副标',
      synopsis: '初版简介。',
      pov: '第二人称',
      tone: '冷峻',
      chapter_titles: ['第一章'],
      characters: [],
      updated_at: '100',
    };

    globalThis.fetch = vi.fn(async (_input: RequestInfo | URL, init?: RequestInit) => {
      const req = JSON.parse(String(init?.body ?? '{}')) as Record<string, unknown>;
      if (req.op === 'list_novels') {
        return new Response(JSON.stringify({ ok: true, data: { novels: [], recent_saves: [] } }), {
          status: 200,
        });
      }
      if (req.op === 'get_novel') {
        return new Response(
          JSON.stringify({ ok: true, data: { novel: initialDetail, saves: [] } }),
          { status: 200 },
        );
      }
      return new Response(JSON.stringify({ ok: true, data: {} }), { status: 200 });
    }) as unknown as typeof fetch;

    render(
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <NovelApp sdk={makeSdk().sdk} />
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>,
    );

    const catalogEs = MockEventSource.instances.find((i) => i.url === '/api/novel/stream');
    expect(catalogEs).toBeDefined();
    act(() => {
      catalogEs!.emit({
        type: 'catalog',
        novels: [
          {
            id: 'live-story',
            title: '实时推送作品',
            genre: '悬疑',
            tagline: '无需手动刷新',
            chapter_count: 1,
            character_count: 0,
            save_count: 0,
            updated_at: '200',
          },
        ],
        recent_saves: [],
      });
    });

    await screen.findByTestId('novel-item-live-story');
    expect(screen.getByText('实时推送作品')).toBeInTheDocument();

    await user.click(screen.getByTestId('novel-item-live-story'));
    await screen.findByTestId('novel-cover-card');

    const detailEs = MockEventSource.instances.find((i) =>
      i.url.includes('novel_id=live-story'),
    );
    expect(detailEs).toBeDefined();
    act(() => {
      detailEs!.emit({
        type: 'novel_detail',
        novel: { ...initialDetail, title: '实时更新封面', tagline: '已同步' },
        saves: [],
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId('novel-cover-card')).toHaveTextContent('实时更新封面');
      expect(screen.getByTestId('novel-cover-card')).toHaveTextContent('已同步');
    });
  });

  it('surfaces an error toast when list_models fails inside save settings', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    globalThis.EventSource = MockEventSource as unknown as typeof EventSource;

    globalThis.fetch = vi.fn(async (_input: RequestInfo | URL, init?: RequestInit) => {
      const req = JSON.parse(String(init?.body ?? '{}')) as Record<string, unknown>;
      if (req.op === 'list_models') {
        return new Response(JSON.stringify({ error: 'provider unavailable' }), { status: 400 });
      }
      return new Response(JSON.stringify({ ok: true, data: {} }), { status: 200 });
    }) as unknown as typeof fetch;

    render(
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <NovelApp sdk={makeSdk('/novels/mist-harbor-clocktower/play/save-err').sdk} />
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>,
    );

    const saveEs = MockEventSource.instances.find((i) => i.url.includes('save_id=save-err'));
    expect(saveEs).toBeDefined();
    act(() => {
      saveEs!.emit({
        type: 'snapshot',
        session: {
          save: {
            save_id: 'save-err',
            novel_id: 'mist-harbor-clocktower',
            title: '存档 1',
            chapter_title: '第一章',
            turn_count: 0,
            model: 'glm-5.4',
            updated_at: '100',
          },
          novel_title: '雾港旧钟楼',
          state: {
            novel_id: 'mist-harbor-clocktower',
            save_id: 'save-err',
            title: '存档 1',
            chapter_title: '第一章',
            turn_count: 0,
            choices: [],
          },
          characters: [],
          scenes: [],
          busy: false,
          status: 'idle',
          choices: [],
        },
      });
    });

    await user.click(screen.getByTestId('novel-dossier-btn'));
    await waitFor(() => {
      expect(screen.getByText('provider unavailable')).toBeInTheDocument();
    });
  });

  it('requires explicit model selection for unstarted saves and blocks stale mid-story models', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    globalThis.EventSource = MockEventSource as unknown as typeof EventSource;

    const rpcCalls: Record<string, unknown>[] = [];
    const saveState: NovelSaveSummary = {
      save_id: 'save-no-model',
      novel_id: 'mist-harbor-clocktower',
      title: '存档 1',
      chapter_title: '第一幕',
      turn_count: 0,
      model: undefined,
      updated_at: '100',
    };

    globalThis.fetch = vi.fn(async (_input: RequestInfo | URL, init?: RequestInit) => {
      const req = JSON.parse(String(init?.body ?? '{}')) as Record<string, unknown>;
      rpcCalls.push(req);
      if (req.op === 'list_models') {
        return new Response(
          JSON.stringify({
            ok: true,
            data: {
              models: [
                { name: 'glm-5.3-flash', provider: 'zhipu', id: 'glm-5.3-flash' },
                { name: 'glm-5.4', provider: 'zhipu', id: 'glm-5.4' },
              ],
            },
          }),
          { status: 200 },
        );
      }
      if (req.op === 'update_save_config') {
        if (typeof req.model === 'string') saveState.model = req.model;
        return new Response(JSON.stringify({ ok: true, data: { save: { ...saveState } } }), {
          status: 200,
        });
      }
      return new Response(JSON.stringify({ ok: true, data: {} }), { status: 200 });
    }) as unknown as typeof fetch;

    render(
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <NovelApp sdk={makeSdk('/novels/mist-harbor-clocktower/play/save-no-model').sdk} />
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>,
    );

    const es = MockEventSource.instances.find((i) => i.url.includes('save_id=save-no-model'))!;
    act(() => {
      es.emit({
        type: 'snapshot',
        session: {
          save: { ...saveState },
          novel_title: '雾港旧钟楼',
          state: {
            novel_id: 'mist-harbor-clocktower',
            save_id: 'save-no-model',
            title: '存档 1',
            chapter_title: '第一幕',
            turn_count: 0,
            choices: [],
          },
          characters: [],
          scenes: [],
          busy: false,
          status: 'idle',
          choices: [],
        },
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId('novel-model-status-badge')).toHaveTextContent('未选择模型');
      expect(screen.getByTestId('novel-begin-story-btn')).toBeDisabled();
    });

    await user.click(screen.getByTestId('novel-choose-model-btn'));
    await user.click(await screen.findByTestId('novel-model-option-glm-5.4'));
    await user.click(screen.getByRole('button', { name: '关闭' }));
    await waitFor(() => {
      expect(screen.getByTestId('novel-begin-story-btn')).toBeEnabled();
    });

    // Mid-story stale model blocks choices until re-selected
    act(() => {
      es.emit({
        type: 'snapshot',
        session: {
          save: { ...saveState, model: 'GLM-5.3-flash', turn_count: 2 },
          novel_title: '雾港旧钟楼',
          state: {
            novel_id: 'mist-harbor-clocktower',
            save_id: 'save-no-model',
            title: '存档 1',
            chapter_title: '第二幕',
            turn_count: 2,
            last_presented_turn_id: 't2',
            choices: [
              { id: 'c1', label: '推门', tone: 'primary' },
              { id: 'c2', label: '离开', tone: 'cautious' },
            ],
          },
          characters: [],
          scenes: [{ id: 's1', role: 'narrator', text: '门后传来滴答声。', streaming: false }],
          busy: false,
          status: 'idle',
          choices: [
            { id: 'c1', label: '推门', tone: 'primary' },
            { id: 'c2', label: '离开', tone: 'cautious' },
          ],
        },
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId('novel-model-alert')).toHaveTextContent('GLM-5.3-flash');
      expect(screen.getByTestId('novel-choice-submit-btn')).toBeDisabled();
    });

    await user.click(screen.getByTestId('novel-choice-btn-c1'));
    expect(screen.getByTestId('novel-choice-submit-btn')).toBeDisabled();
    expect(rpcCalls.some((c) => c.op === 'choose_action')).toBe(false);

    await user.click(screen.getByTestId('novel-fix-model-btn'));
    await user.click(await screen.findByTestId('novel-model-option-glm-5.3-flash'));
    await user.click(screen.getByRole('button', { name: '关闭' }));
    await waitFor(() => {
      expect(screen.queryByTestId('novel-model-alert')).not.toBeInTheDocument();
      expect(screen.getByTestId('novel-choice-submit-btn')).toBeEnabled();
    });
  });

  it('anchors initial snapshot and streaming deltas synchronously without smooth scrollIntoView or upward-scroll yank', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    globalThis.EventSource = MockEventSource as unknown as typeof EventSource;

    const origScrollIntoView = Element.prototype.scrollIntoView;
    const scrollIntoViewSpy = vi.fn();
    Element.prototype.scrollIntoView = scrollIntoViewSpy;

    try {
      globalThis.fetch = vi.fn(async (_input: RequestInfo | URL, init?: RequestInit) => {
        const req = JSON.parse(String(init?.body ?? '{}')) as Record<string, unknown>;
        if (req.op === 'list_models') {
          return new Response(
            JSON.stringify({
              ok: true,
              data: {
                models: [{ name: 'glm-5.4', provider: 'zhipu', id: 'glm-5.4' }],
              },
            }),
            { status: 200 },
          );
        }
        return new Response(JSON.stringify({ ok: true, data: { accepted: true } }), {
          status: 200,
        });
      }) as unknown as typeof fetch;

      render(
        <RideMotionProvider>
          <TooltipProvider>
            <ToastProvider>
              <NovelApp sdk={makeSdk('/novels/mist-harbor-clocktower/play/save-scroll').sdk} />
            </ToastProvider>
          </TooltipProvider>
        </RideMotionProvider>,
      );

      const scroller = await screen.findByTestId('novel-play-scroller');
      let mockScrollHeight = 1600;
      let mockScrollTop = 0;
      Object.defineProperty(scroller, 'clientHeight', {
        configurable: true,
        get: () => 500,
      });
      Object.defineProperty(scroller, 'scrollHeight', {
        configurable: true,
        get: () => mockScrollHeight,
      });
      Object.defineProperty(scroller, 'scrollTop', {
        configurable: true,
        get: () => mockScrollTop,
        set: (value: number) => {
          mockScrollTop = Math.max(0, Math.min(value, Math.max(0, mockScrollHeight - 500)));
        },
      });

      const es = MockEventSource.instances.find((i) => i.url.includes('save_id=save-scroll'))!;
      const baseSnapshot: SaveSessionView = {
        save: {
          save_id: 'save-scroll',
          novel_id: 'mist-harbor-clocktower',
          title: '存档 1',
          chapter_title: '第一幕',
          turn_count: 2,
          model: 'glm-5.4',
          updated_at: '100',
        },
        novel_title: '雾港旧钟楼',
        state: {
          novel_id: 'mist-harbor-clocktower',
          save_id: 'save-scroll',
          title: '存档 1',
          chapter_title: '第一幕',
          turn_count: 2,
          choices: [],
        },
        characters: [],
        scenes: [
          { id: 's1', role: 'narrator', text: '旧钟楼的雨夜很冷。', streaming: false },
          { id: 's2', role: 'narrator', text: '潮声撞击石堤。', streaming: false },
        ],
        busy: true,
        status: 'running',
        choices: [],
      };

      // 1. Opening an existing multi-scene save lands instantly without smooth scrollIntoView.
      act(() => {
        es.emit({ type: 'snapshot', session: baseSnapshot });
      });
      expect(scroller.scrollTop).toBe(1100);
      expect(scrollIntoViewSpy).not.toHaveBeenCalled();

      // 2. Streaming prose follows synchronously while pinned.
      mockScrollHeight = 1750;
      act(() => {
        es.emit({ type: 'prose_delta', turn_id: 't3', delta: '远处传来第十三声钟响。' });
      });
      expect(scroller.scrollTop).toBe(1250);
      expect(scrollIntoViewSpy).not.toHaveBeenCalled();

      // 3. Scrolling up even 50px (inside old 140px threshold) unpins immediately and resists yanking.
      fireEvent.wheel(scroller, { deltaY: -40 });
      scroller.scrollTop = 1200; // maxTop = 1750 - 500 = 1250 -> 50px above bottom
      fireEvent.scroll(scroller);

      mockScrollHeight = 1900;
      act(() => {
        es.emit({ type: 'prose_delta', turn_id: 't3', delta: '雾里亮起一盏提灯。' });
        es.emit({
          type: 'turn_presented',
          state: { ...baseSnapshot.state, turn_count: 3, last_presented_turn_id: 't3' },
          choices: [{ id: 'next', label: '继续前进', tone: 'primary' }],
        });
        es.emit({ type: 'status', busy: false, status: 'idle' });
      });
      expect(scroller.scrollTop).toBe(1200);
      expect(scrollIntoViewSpy).not.toHaveBeenCalled();

      // 4. Explicit player action re-pins to bottom.
      await user.click(await screen.findByTestId('novel-choice-btn-next'));
      await waitFor(() => {
        expect(scroller.scrollTop).toBe(1400);
      });
      expect(scrollIntoViewSpy).not.toHaveBeenCalled();
    } finally {
      Element.prototype.scrollIntoView = origScrollIntoView;
    }
  });

  it('unwinds NovelApp cleanly with real connectHostBridge and injected subframe_router across Host Back/Forward and push', async () => {
    const routerPath = path.resolve(
      process.cwd(),
      '../../ride-tauri/src/subframe_router.js',
    );
    const routerSource = fs.readFileSync(routerPath, 'utf8');
    const origParentDesc = Object.getOwnPropertyDescriptor(window, 'parent');
    const origPush = window.history.pushState;
    const origReplace = window.history.replaceState;
    const origGo = window.history.go;
    const origBack = window.history.back;
    const origForward = window.history.forward;
    const origLenDesc = Object.getOwnPropertyDescriptor(window.history, 'length');
    const origStateDesc = Object.getOwnPropertyDescriptor(window.history, 'state');

    const hostMessages: Array<{ type?: string; kind?: string; reqId?: number }> = [];
    const hostWin = {
      postMessage: (data: unknown) => {
        hostMessages.push((data ?? {}) as { type?: string; kind?: string; reqId?: number });
      },
    } as unknown as Window;

    Object.defineProperty(window, 'parent', { configurable: true, value: hostWin });
    const winProxy: Window & typeof globalThis = new Proxy(window, {
      get(target, prop) {
        if (prop === 'parent' || prop === 'top') return hostWin;
        if (prop === 'window' || prop === 'self' || prop === 'globalThis') return winProxy;
        const val = Reflect.get(target, prop, target);
        return typeof val === 'function' && !/^[A-Z]/.test(String(prop)) ? val.bind(target) : val;
      },
      set(target, prop, val) {
        return Reflect.set(target, prop, val, target);
      },
    });

    const emitFromHost = (data: unknown) => {
      window.dispatchEvent(
        new MessageEvent('message', {
          data,
          origin: 'http://tauri.localhost',
          source: hostWin,
        }),
      );
    };

    const user = userEvent.setup();
    globalThis.EventSource = MockEventSource as unknown as typeof EventSource;
    const summary = {
      id: 'mist-harbor-clocktower',
      title: '雾港钟楼',
      logline: '雾港悬疑',
      tags: ['悬疑'],
      save_count: 1,
      updated_at: '100',
    };
    const save = {
      save_id: 'save-1',
      novel_id: summary.id,
      title: '存档 1',
      chapter_title: '第一幕',
      turn_count: 1,
      model: 'glm-5.4',
      updated_at: '101',
    };
    globalThis.fetch = vi.fn(async (_input: RequestInfo | URL, init?: RequestInit) => {
      const req = JSON.parse(String(init?.body ?? '{}')) as { op?: string };
      if (req.op === 'list_novels') {
        return new Response(
          JSON.stringify({ ok: true, data: { novels: [summary], recent_saves: [save] } }),
          { status: 200 },
        );
      }
      if (req.op === 'get_novel') {
        return new Response(
          JSON.stringify({
            ok: true,
            data: {
              novel: {
                ...summary,
                premise: '序章',
                characters: [],
                chapter_titles: [],
                genre: '悬疑',
                tagline: '雾港悬疑',
                chapter_count: 0,
                character_count: 0,
              },
              saves: [save],
            },
          }),
          { status: 200 },
        );
      }
      return new Response(JSON.stringify({ ok: true, data: {} }), { status: 200 });
    }) as unknown as typeof fetch;

    let sdk: RideModuleSdk | null = null;
    try {
      vm.runInNewContext(routerSource, {
        window: winProxy,
        document: window.document,
        URL: window.URL,
        URLSearchParams: window.URLSearchParams,
        DOMException: window.DOMException,
        queueMicrotask: window.queueMicrotask.bind(window),
      });
      sdk = connectHostBridge();
      emitFromHost({ type: 'ride:env', theme: { mode: 'light' }, subPath: '/' });

      render(
        <RideMotionProvider>
          <TooltipProvider>
            <ToastProvider>
              <NovelApp sdk={sdk} />
            </ToastProvider>
          </TooltipProvider>
        </RideMotionProvider>,
      );

      // 1. Navigate / -> /novels/:id -> /novels/:id/play/save-1.
      await user.click(await screen.findByTestId('novel-item-mist-harbor-clocktower'));
      await screen.findByTestId('novel-cover-card');
      await user.click(screen.getByTestId('novel-start-play-btn'));
      await user.click(await screen.findByTestId('novel-save-item-save-1'));
      await screen.findByTestId('novel-play-screen');
      expect(sdk.navigation.getSubPath?.()).toBe('/novels/mist-harbor-clocktower/play/save-1');
      expect(sdk.navigation.canGoBackSubPath?.()).toBe(true);

      // 2. Host Back -> /novels/:id, then Host Forward -> /novels/:id/play/save-1.
      act(() => {
        emitFromHost({ type: 'ride:subpath-sync', subPath: '/novels/mist-harbor-clocktower' });
      });
      await screen.findByTestId('novel-cover-card');
      act(() => {
        emitFromHost({
          type: 'ride:subpath-sync',
          subPath: '/novels/mist-harbor-clocktower/play/save-1',
        });
      });
      await screen.findByTestId('novel-play-screen');
      expect(sdk.navigation.canGoBackSubPath?.()).toBe(true);

      // 3. Unwind twice via in-app goBack -> ends at '/' with canGoBackSubPath() === false.
      await act(async () => {
        await sdk!.navigation.goBack();
      });
      await screen.findByTestId('novel-cover-card');
      await act(async () => {
        await sdk!.navigation.goBack();
      });
      await screen.findByTestId('novel-item-mist-harbor-clocktower');
      expect(sdk.navigation.getSubPath?.()).toBe('/');
      expect(sdk.navigation.canGoBackSubPath?.()).toBe(false);

      // 4. Host pushes /novels/:id via ride:subpath-sync from '/', then back -> ends at '/' with canGoBackSubPath() === false.
      act(() => {
        emitFromHost({ type: 'ride:subpath-sync', subPath: '/novels/mist-harbor-clocktower' });
      });
      await screen.findByTestId('novel-cover-card');
      expect(sdk.navigation.canGoBackSubPath?.()).toBe(true);
      act(() => {
        emitFromHost({ type: 'ride:router-back', reqId: 1 });
      });
      await screen.findByTestId('novel-item-mist-harbor-clocktower');
      expect(sdk.navigation.getSubPath?.()).toBe('/');
      expect(sdk.navigation.canGoBackSubPath?.()).toBe(false);
    } finally {
      sdk?.dispose?.();
      delete (window as Window & { __RIDE_SUBFRAME_ROUTER__?: unknown }).__RIDE_SUBFRAME_ROUTER__;
      window.history.pushState = origPush;
      window.history.replaceState = origReplace;
      window.history.go = origGo;
      window.history.back = origBack;
      window.history.forward = origForward;
      if (origLenDesc) Object.defineProperty(window.history, 'length', origLenDesc);
      if (origStateDesc) Object.defineProperty(window.history, 'state', origStateDesc);
      if (origParentDesc) Object.defineProperty(window, 'parent', origParentDesc);
      window.history.replaceState(null, '', '/');
    }
  });
});
