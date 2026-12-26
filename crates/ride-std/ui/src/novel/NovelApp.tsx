import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { AlertCircle, BookOpen, ChevronRight, Play } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Badge,
  GlassSection,
  GlassSectionEmpty,
  GlassSectionHeader,
  ProgressRing,
  SafeArea,
  formatCjkSpacing,
} from '@ride/ui';
import type { RideModuleSdk } from '@ride/sdk';
import { L2TopBar } from '../shared/L2TopBar';
import { novelRpc, subscribeNovelCatalogStream } from './api';
import { NovelDetailView } from './NovelDetailView';
import { PlayView } from './PlayView';
import type { NovelSaveSummary, NovelSummary } from './types';

const CHROME_TOP_EXPR = 'calc(var(--ride-chrome-top, 72px) + var(--inset-top, 0px))';
const MAX_CONTINUE_NOVELS = 3;
const NOVEL_ROUTE_STORAGE_KEY = 'ride.novel.route';

type NovelRoute =
  | { kind: 'library' }
  | { kind: 'detail'; novelId: string }
  | { kind: 'play'; novelId: string; saveId: string };

function readSavedNovelRoute(): NovelRoute {
  try {
    if (typeof sessionStorage === 'undefined') return { kind: 'library' };
    const raw = sessionStorage.getItem(NOVEL_ROUTE_STORAGE_KEY);
    if (!raw) return { kind: 'library' };
    const parsed = JSON.parse(raw) as Partial<NovelRoute> & {
      novelId?: unknown;
      saveId?: unknown;
    };
    if (
      parsed.kind === 'play' &&
      typeof parsed.novelId === 'string' &&
      parsed.novelId.length > 0 &&
      typeof parsed.saveId === 'string' &&
      parsed.saveId.length > 0
    ) {
      return { kind: 'play', novelId: parsed.novelId, saveId: parsed.saveId };
    }
    if (
      parsed.kind === 'detail' &&
      typeof parsed.novelId === 'string' &&
      parsed.novelId.length > 0
    ) {
      return { kind: 'detail', novelId: parsed.novelId };
    }
  } catch {
    // ignore storage errors in restricted contexts
  }
  return { kind: 'library' };
}

function writeSavedNovelRoute(route: NovelRoute): void {
  try {
    if (typeof sessionStorage === 'undefined') return;
    if (route.kind === 'library') {
      sessionStorage.removeItem(NOVEL_ROUTE_STORAGE_KEY);
    } else {
      sessionStorage.setItem(NOVEL_ROUTE_STORAGE_KEY, JSON.stringify(route));
    }
  } catch {
    // ignore storage errors in restricted contexts
  }
}

export function NovelApp({ sdk }: { sdk: RideModuleSdk }) {
  const { t } = useTranslation();
  const [route, setRoute] = useState<NovelRoute>(readSavedNovelRoute);
  const [novels, setNovels] = useState<NovelSummary[]>([]);
  const [recentSaves, setRecentSaves] = useState<NovelSaveSummary[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    writeSavedNovelRoute(route);
  }, [route]);

  useEffect(() => {
    if (route.kind === 'library' || !sdk.navigation.registerBackHandler) return;
    return sdk.navigation.registerBackHandler(() => {
      if (route.kind === 'play') {
        setRoute({ kind: 'detail', novelId: route.novelId });
        return true;
      }
      if (route.kind === 'detail') {
        setRoute({ kind: 'library' });
        return true;
      }
      return false;
    });
  }, [sdk, route]);

  const loadGenRef = useRef(0);
  const loadLibrary = useCallback(async () => {
    const gen = ++loadGenRef.current;
    setLoading(true);
    setError(null);
    try {
      const data = await novelRpc<{
        novels: NovelSummary[];
        recent_saves?: NovelSaveSummary[];
      }>({ op: 'list_novels' });
      if (loadGenRef.current !== gen) return;
      setNovels(Array.isArray(data.novels) ? data.novels : []);
      setRecentSaves(Array.isArray(data.recent_saves) ? data.recent_saves : []);
    } catch (err) {
      if (loadGenRef.current !== gen) return;
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      if (loadGenRef.current === gen) {
        setLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    if (route.kind !== 'library') return;
    void loadLibrary();
    return subscribeNovelCatalogStream((ev) => {
      if (ev.type !== 'catalog') return;
      loadGenRef.current += 1;
      setNovels(Array.isArray(ev.novels) ? ev.novels : []);
      setRecentSaves(Array.isArray(ev.recent_saves) ? ev.recent_saves : []);
      setError(null);
      setLoading(false);
    });
  }, [route.kind, loadLibrary]);

  const novelById = useMemo(() => {
    const map = new Map<string, NovelSummary>();
    for (const item of novels) {
      map.set(item.id, item);
    }
    return map;
  }, [novels]);

  const continueNovels = useMemo(() => {
    const sorted = [...recentSaves].sort((a, b) => b.updated_at.localeCompare(a.updated_at));
    const seen = new Set<string>();
    const out: Array<{ novel: NovelSummary; latestSave: NovelSaveSummary }> = [];
    for (const save of sorted) {
      if (seen.has(save.novel_id)) continue;
      const novel = novelById.get(save.novel_id);
      if (!novel) continue;
      seen.add(save.novel_id);
      out.push({ novel, latestSave: save });
      if (out.length >= MAX_CONTINUE_NOVELS) break;
    }
    return out;
  }, [recentSaves, novelById]);

  if (route.kind === 'play') {
    return (
      <PlayView
        sdk={sdk}
        saveId={route.saveId}
        onBack={() => setRoute({ kind: 'detail', novelId: route.novelId })}
      />
    );
  }

  if (route.kind === 'detail') {
    return (
      <NovelDetailView
        sdk={sdk}
        novelId={route.novelId}
        onBack={() => setRoute({ kind: 'library' })}
        onOpenSave={(save: NovelSaveSummary) =>
          setRoute({ kind: 'play', novelId: route.novelId, saveId: save.save_id })
        }
        onDeleted={() => setRoute({ kind: 'library' })}
      />
    );
  }

  return (
    <div
      data-testid="novel-library-screen"
      className="relative flex h-full min-h-0 flex-1 flex-col min-w-0 overflow-hidden"
    >
      <div className="flex-1 overflow-y-auto">
        <SafeArea
          minimum={{
            top: CHROME_TOP_EXPR,
            left: 16,
            right: 16,
            bottom: 36,
          }}
        >
          <div className="mx-auto flex w-full max-w-3xl flex-col gap-5 pt-2">
            {!loading && continueNovels.length > 0 && (
              <GlassSection variant="card" data-testid="novel-continue-card">
                <GlassSectionHeader title={t('novelContinueSection')} />
                {continueNovels.map(({ novel, latestSave }) => (
                  <button
                    key={novel.id}
                    type="button"
                    data-testid={`novel-continue-item-${novel.id}`}
                    onClick={() =>
                      setRoute({ kind: 'play', novelId: novel.id, saveId: latestSave.save_id })
                    }
                    className="ride-pressable-row flex min-h-[56px] w-full cursor-pointer items-center gap-3 px-4 py-3 text-left outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring/50"
                  >
                    <span className="inline-flex size-10 shrink-0 items-center justify-center rounded-xl bg-primary/14 text-primary">
                      <Play size={16} strokeWidth={2} aria-hidden="true" />
                    </span>
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="truncate text-sm font-semibold text-foreground">
                          {novel.title}
                        </span>
                        {novel.genre && (
                          <Badge variant="secondary" className="text-[11px]">
                            {novel.genre}
                          </Badge>
                        )}
                      </div>
                      <div className="mt-0.5 flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
                        {latestSave.chapter_title && (
                          <span className="truncate">{latestSave.chapter_title}</span>
                        )}
                        <span className="font-mono text-[11px] tabular-nums">
                          {latestSave.turn_count > 0
                            ? formatCjkSpacing(t('novelTurnLabel', { count: latestSave.turn_count }))
                            : t('novelNotStarted')}
                        </span>
                        {novel.save_count > 1 && (
                          <span className="font-mono text-[11px] tabular-nums">
                            {formatCjkSpacing(t('novelProgressCount', { count: novel.save_count }))}
                          </span>
                        )}
                      </div>
                    </div>
                    <ChevronRight size={15} className="shrink-0 text-muted-foreground" />
                  </button>
                ))}
              </GlassSection>
            )}

            <GlassSection variant="card" data-testid="novel-library-card">
              <GlassSectionHeader
                title={t('novelShelfSection')}
                count={novels.length}
                description={formatCjkSpacing(t('novelLibrarySubtitle'))}
              />

              {error && (
                <div className="px-4 py-3">
                  <div
                    role="alert"
                    className="glass-mosaic-rose flex items-start gap-2 rounded-xl px-3.5 py-2.5 text-xs text-destructive"
                  >
                    <AlertCircle size={14} className="mt-0.5 shrink-0" />
                    <span>{error}</span>
                  </div>
                </div>
              )}

              {loading ? (
                <div className="flex items-center justify-center gap-2 py-12 text-xs text-muted-foreground">
                  <ProgressRing size={16} />
                </div>
              ) : novels.length === 0 ? (
                <GlassSectionEmpty>{formatCjkSpacing(t('novelEmpty'))}</GlassSectionEmpty>
              ) : (
                novels.map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    data-testid={`novel-item-${item.id}`}
                    onClick={() => setRoute({ kind: 'detail', novelId: item.id })}
                    className="ride-pressable-row flex w-full cursor-pointer items-start gap-3.5 px-4 py-3.5 text-left outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring/50"
                  >
                    <span className="mt-0.5 inline-flex size-11 shrink-0 items-center justify-center rounded-2xl bg-primary/12 text-primary">
                      <BookOpen size={19} strokeWidth={1.75} aria-hidden="true" />
                    </span>
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="truncate text-[15px] font-semibold tracking-tight text-foreground">
                          {item.title}
                        </span>
                        {item.genre && (
                          <Badge variant="secondary" className="text-[11px]">
                            {item.genre}
                          </Badge>
                        )}
                      </div>
                      {item.tagline && (
                        <p className="mt-1 line-clamp-2 text-xs leading-relaxed text-muted-foreground">
                          {item.tagline}
                        </p>
                      )}
                      <div className="mt-2 flex flex-wrap items-center gap-2 text-[11px] text-muted-foreground">
                        <span className="font-mono tabular-nums">
                          {formatCjkSpacing(
                            t('novelMetaChaptersChars', {
                              chapters: item.chapter_count,
                              characters: item.character_count,
                            }),
                          )}
                        </span>
                        {item.save_count > 0 && (
                          <Badge variant="glass" className="text-[10.5px] font-mono tabular-nums">
                            {formatCjkSpacing(
                              t('novelProgressCount', { count: item.save_count }),
                            )}
                          </Badge>
                        )}
                      </div>
                    </div>
                    <ChevronRight size={15} className="mt-3 shrink-0 text-muted-foreground" />
                  </button>
                ))
              )}
            </GlassSection>
          </div>
        </SafeArea>
      </div>

      <L2TopBar
        title={t('novelTitle')}
        onBack={() => void sdk.navigation.goBack()}
      />
    </div>
  );
}
