import { useCallback, useEffect, useRef, useState } from 'react';
import { AlertCircle, ChevronRight, LayoutGrid } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  GlassSection,
  GlassSectionEmpty,
  GlassSectionHeader,
  ProgressRing,
  SafeArea,
  formatCjkSpacing,
  useToast,
} from '@ride/ui';
import type { RideModuleSdk } from '@ride/sdk';
import { fetchMiniApps, makeMiniAppRoute } from '../shared/api';
import { L2TopBar } from '../shared/L2TopBar';
import { resolveI18nLabel, type MiniAppEntry } from '../shared/types';
import { useReactiveModuleSync } from '../shared/useReactiveModuleSync';

export interface MiniAppsViewProps {
  sdk: RideModuleSdk;
  onBack: () => void;
  externalRevision?: string;
}

const CHROME_TOP_EXPR = 'calc(var(--ride-chrome-top, 72px) + var(--inset-top, 0px))';

export function MiniAppsView({ sdk, onBack, externalRevision }: MiniAppsViewProps) {
  const { t, i18n } = useTranslation();
  const { showToast } = useToast();
  const [miniApps, setMiniApps] = useState<MiniAppEntry[]>([]);
  const [loading, setLoading] = useState(true);
  const [openingKey, setOpeningKey] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const tRef = useRef(t);
  tRef.current = t;

  const load = useCallback(async (silent = false) => {
    if (!silent) setLoading(true);
    setError(null);
    try {
      const list = await fetchMiniApps();
      setMiniApps(list);
    } catch (err) {
      setError(
        formatCjkSpacing(
          tRef.current('loadMiniAppsFailed', {
            error: err instanceof Error ? err.message : String(err),
          }),
        ),
      );
    } finally {
      if (!silent) setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load(false);
  }, [load]);

  useReactiveModuleSync(sdk, externalRevision, () => void load(true));

  const handleOpen = useCallback(
    async (entry: MiniAppEntry) => {
      const key = `${entry.module_id}:${entry.id}`;
      setOpeningKey(key);
      try {
        const rawTitle = resolveI18nLabel(entry.title, entry.title_i18n, i18n.language).trim();
        const title = rawTitle ? formatCjkSpacing(rawTitle) : entry.module_id;
        await sdk.navigation.navigateApp(makeMiniAppRoute(entry.module_id, entry.path), {
          push: true,
          title,
        });
      } catch (err) {
        showToast(
          formatCjkSpacing(
            t('openMiniAppFailed', {
              error: err instanceof Error ? err.message : String(err),
            }),
          ),
          'error',
        );
      } finally {
        setOpeningKey((prev) => (prev === key ? null : prev));
      }
    },
    [sdk, showToast, t, i18n.language],
  );

  return (
    <div
      data-testid="miniapps-screen"
      className="relative flex h-full min-h-0 flex-1 flex-col min-w-0 overflow-hidden"
    >
      <div data-testid="miniapps-scroll-viewport" className="flex-1 overflow-y-auto">
        <SafeArea
          minimum={{
            top: CHROME_TOP_EXPR,
            left: 16,
            right: 16,
            bottom: 32,
          }}
        >
          <div className="mx-auto flex w-full max-w-2xl flex-col gap-5 pt-2">
            {loading ? (
              <div className="flex items-center justify-center gap-2.5 py-12 text-sm text-muted-foreground">
                <ProgressRing size={20} />
                <span>{formatCjkSpacing(t('loadingMiniApps'))}</span>
              </div>
            ) : (
              <GlassSection
                variant="card"
                aria-label={t('miniAppsTitle')}
                data-testid="miniapps-section"
              >
                <GlassSectionHeader title={t('miniAppsTitle')} count={miniApps.length} />

                {error && (
                  <div className="px-4 py-3">
                    <div
                      role="alert"
                      data-testid="miniapps-error-banner"
                      className="glass-mosaic-rose flex items-start gap-2 rounded-xl px-3.5 py-2.5 text-xs text-destructive"
                    >
                      <AlertCircle size={14} className="mt-0.5 shrink-0" />
                      <span className="select-text">{error}</span>
                    </div>
                  </div>
                )}

                {miniApps.length === 0 ? (
                  !error ? (
                    <GlassSectionEmpty>
                      <span data-testid="miniapps-empty">{formatCjkSpacing(t('noMiniApps'))}</span>
                    </GlassSectionEmpty>
                  ) : null
                ) : (
                  miniApps.map((entry) => {
                    const key = `${entry.module_id}:${entry.id}`;
                    const title = formatCjkSpacing(
                      resolveI18nLabel(entry.title, entry.title_i18n, i18n.language),
                    );
                    const description = entry.description
                      ? formatCjkSpacing(
                          resolveI18nLabel(
                            entry.description,
                            entry.description_i18n,
                            i18n.language,
                          ),
                        )
                      : null;
                    const busy = openingKey === key;

                    return (
                      <button
                        key={key}
                        type="button"
                        disabled={busy}
                        data-testid={`miniapp-item-${entry.id}`}
                        onClick={() => void handleOpen(entry)}
                        className="ride-pressable-row flex min-h-[52px] w-full cursor-pointer items-center gap-3 px-4 py-2.5 text-left outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring/50 disabled:opacity-60"
                      >
                        <span className="inline-flex size-8 shrink-0 items-center justify-center rounded-xl bg-primary/12 text-primary">
                          <LayoutGrid size={16} strokeWidth={1.75} aria-hidden="true" />
                        </span>

                        <div className="min-w-0 flex-1">
                          <div className="truncate text-sm leading-snug font-medium text-foreground">
                            {title}
                          </div>
                          {description && (
                            <div className="mt-0.5 truncate text-xs text-muted-foreground">
                              {description}
                            </div>
                          )}
                          <div className="mt-0.5 flex flex-wrap items-center gap-1.5 font-mono text-[11px] text-muted-foreground">
                            <span className="break-all">{entry.module_id}</span>
                            {entry.path !== '/' && (
                              <span className="shrink-0 rounded-full bg-muted/60 px-2 py-0.5 text-[10.5px]">
                                {entry.path}
                              </span>
                            )}
                          </div>
                        </div>

                        <ChevronRight
                          size={15}
                          aria-hidden="true"
                          className="shrink-0 text-muted-foreground"
                        />
                      </button>
                    );
                  })
                )}
              </GlassSection>
            )}
          </div>
        </SafeArea>
      </div>

      <L2TopBar
        title={t('miniAppsTitle')}
        onBack={onBack}
        backLabel={t('back')}
      />
    </div>
  );
}
