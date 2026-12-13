import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { Server } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Button, Card, PageTransition, Segmented } from '@ride/ui';
import type { ThemePreference } from '@ride/tokens';
import type {
  BundleView,
  RideModuleContext,
  RideModuleSdk,
  RideThemeSnapshot,
  SyncedUiModule,
} from '@ride/sdk';
import { getLocaleOptions, getThemeOptions } from '../../components/PreferenceMenus';
import type { LocalePreference } from '../../i18n';
import { L2SandboxHost } from '../../microfrontends/L2SandboxHost';
import type { HostBridge } from '../../state/hostBridge';
import { collectSortedModuleRoutes, resolveLocalizedTitle } from '../../state/moduleRoutes';
import { BundlesTab } from './BundlesTab';

export type SettingsTabId = 'general' | 'bundles' | 'daemon' | `ext:${string}`;

export interface SettingsScreenProps {
  bridge: HostBridge;
  theme: ThemePreference;
  onChangeTheme: (theme: ThemePreference) => Promise<void>;
  locale: LocalePreference;
  onChangeLocale: (locale: LocalePreference) => Promise<void>;
  bundles: BundleView[];
  bundleAliases?: Record<string, string>;
  uiModules: SyncedUiModule[];
  onRefreshBundles: () => Promise<void>;
  daemonUrl: string;
  remoteUrl: string;
  onOpenDaemonPage: () => void;
  themeSnapshot: RideThemeSnapshot;
  isCompact: boolean;
  createSdkForModule: (
    moduleId: string,
    capabilities?: string[],
    bundleId?: string,
    sharedContextTopics?: string[],
    routePath?: string,
    routeParams?: Record<string, unknown>,
    scope?: string,
  ) => RideModuleSdk;
  moduleContext: RideModuleContext;
  requestedTab?: { tab: SettingsTabId; seq: number };
  chromeTopPx?: number;
}

export function SettingsScreen({
  bridge,
  theme,
  onChangeTheme,
  locale,
  onChangeLocale,
  bundles,
  bundleAliases,
  uiModules,
  onRefreshBundles,
  daemonUrl,
  remoteUrl,
  onOpenDaemonPage,
  themeSnapshot,
  isCompact,
  createSdkForModule,
  moduleContext,
  requestedTab,
  chromeTopPx,
}: SettingsScreenProps) {
  const { t, i18n } = useTranslation();
  const [activeTab, setActiveTab] = useState<SettingsTabId>(requestedTab?.tab ?? 'general');
  const scrollerRef = useRef<HTMLDivElement>(null);

  // Tab switches start at the top, before the new tab paints: the
  // entering tab defines the scroller's height from the first frame
  // (PageTransition popLayout), so any leftover deep scrollTop would
  // otherwise clamp mid-animation and visibly snap the content.
  const prevTabRef = useRef(activeTab);
  useLayoutEffect(() => {
    if (prevTabRef.current !== activeTab) {
      prevTabRef.current = activeTab;
      if (scrollerRef.current) scrollerRef.current.scrollTop = 0;
    }
  }, [activeTab]);

  useEffect(() => {
    if (requestedTab) {
      setActiveTab(requestedTab.tab);
    }
  }, [requestedTab]);

  const pendingBundleCount = bundles.filter((b) => !b.enabled && b.pending.length > 0).length;

  const settingsTabs = useMemo(() => {
    const extTabs = collectSortedModuleRoutes(uiModules, 'settings_tab').map((r) => ({
      value: r.settingsTabKey as SettingsTabId,
      label: resolveLocalizedTitle(r.title, r.titleI18n, i18n.language),
      mod: r.mod,
      route: r,
    }));
    return {
      options: [
        { value: 'general' as SettingsTabId, label: t('appearance') },
        {
          value: 'bundles' as SettingsTabId,
          label:
            pendingBundleCount > 0
              ? `${t('bundlesTitle')} (${pendingBundleCount})`
              : t('bundlesTitle'),
        },
        { value: 'daemon' as SettingsTabId, label: t('navDaemon') },
        ...extTabs.map((item) => ({ value: item.value, label: item.label })),
      ],
      extTabs,
    };
  }, [t, i18n.language, uiModules, pendingBundleCount]);

  useEffect(() => {
    if (
      activeTab.startsWith('ext:') &&
      !settingsTabs.extTabs.some((item) => item.value === activeTab)
    ) {
      setActiveTab('general');
    }
  }, [activeTab, settingsTabs.extTabs]);

  const activeExt = settingsTabs.extTabs.find((item) => item.value === activeTab);

  return (
    <div
      ref={scrollerRef}
      data-testid="settings-screen"
      className={
        activeExt
          ? 'flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden'
          : 'flex min-h-0 min-w-0 flex-1 flex-col overflow-x-hidden overflow-y-auto'
      }
      style={{
        paddingTop: 'calc(var(--ride-chrome-top, 72px) + var(--inset-top, 0px) + 1rem)',
        paddingBottom: activeExt
          ? '0px'
          : 'calc(var(--inset-bottom, 0px) + var(--keyboard-height, 0px) + 2rem)',
        paddingLeft: 'calc(var(--inset-left, 0px) + 1rem)',
        paddingRight: 'calc(var(--inset-right, 0px) + 1rem)',
      }}
    >
      <div className="flex min-h-0 w-full flex-1 flex-col gap-5">
        <div
          data-testid="settings-header"
          className="mx-auto flex w-full max-w-[760px] shrink-0 flex-wrap items-center justify-between gap-3"
        >
          <h1 className="m-0 text-xl font-semibold tracking-tight text-foreground">
            {t('settingsTitle')}
          </h1>
          <Segmented
            ariaLabel={t('settingsTitle')}
            value={activeTab}
            onValueChange={setActiveTab}
            options={settingsTabs.options}
          />
        </div>

        <PageTransition
          transitionKey={activeTab}
          variant="view"
          className={activeExt ? 'flex min-h-0 flex-1 flex-col' : 'mx-auto w-full max-w-[760px]'}
        >
          {activeTab === 'general' && (
          <div data-testid="settings-general-tab" className="flex flex-col gap-3.5">
            <Card variant="glass" className="flex flex-col gap-3.5 p-5">
              <div>
                <div className="text-sm font-semibold text-foreground">{t('colorTheme')}</div>
                <div className="mt-0.5 text-xs text-muted-foreground">
                  {t('colorThemeDescription')}
                </div>
              </div>
              <Segmented
                ariaLabel={t('colorTheme')}
                value={theme}
                onValueChange={(next) => void onChangeTheme(next)}
                options={getThemeOptions(t).map(({ value, label, Icon }) => ({
                  value,
                  label,
                  icon: <Icon size={14} />,
                }))}
              />
            </Card>

            <Card variant="glass" className="flex flex-col gap-3.5 p-5">
              <div>
                <div className="text-sm font-semibold text-foreground">{t('language')}</div>
                <div className="mt-0.5 text-xs text-muted-foreground">
                  {t('languageDescription')}
                </div>
              </div>
              <Segmented
                ariaLabel={t('language')}
                value={locale}
                onValueChange={(next) => void onChangeLocale(next)}
                options={[...getLocaleOptions(t, true)]}
              />
            </Card>
          </div>
        )}

        {activeTab === 'bundles' && (
          <BundlesTab
            bridge={bridge}
            bundles={bundles}
            bundleAliases={bundleAliases}
            uiModules={uiModules}
            onRefreshBundles={onRefreshBundles}
          />
        )}

        {activeTab === 'daemon' && (
          <Card
            variant="cobalt"
            data-testid="settings-daemon-tab"
            className="flex flex-col gap-4 p-5"
          >
            <div className="flex items-center gap-3">
              <div className="flex size-10 items-center justify-center rounded-xl bg-primary/12 text-primary">
                <Server size={18} />
              </div>
              <div>
                <div className="text-sm font-semibold text-foreground select-text">
                  {remoteUrl || t('daemonLocal')}
                </div>
                <div className="font-mono text-xs text-muted-foreground select-text">{daemonUrl}</div>
              </div>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <Button variant="cobalt" size="sm" onClick={onOpenDaemonPage}>
                {t('openDaemonPage')}
              </Button>
            </div>
          </Card>
        )}

        {activeExt && (
          <L2SandboxHost
            scope="settings"
            className="-mx-4 -mt-2 min-h-0 w-[calc(100%+2rem)] flex-1"
            mod={activeExt.mod}
            sdk={createSdkForModule(
              activeExt.mod.module,
              activeExt.mod.ui.capabilities,
              activeExt.mod.bundle,
              activeExt.mod.ui.shared_context_topics,
              activeExt.route.path,
              {},
              'settings',
            )}
            context={moduleContext}
            themeSnapshot={themeSnapshot}
            isCompact={isCompact}
            chromeTopPx={chromeTopPx}
            subPath={activeExt.route.path}
          />
          )}
        </PageTransition>
      </div>
    </div>
  );
}
