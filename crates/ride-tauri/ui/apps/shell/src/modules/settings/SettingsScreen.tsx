import { useEffect, useMemo, useState } from 'react';
import { Monitor, Moon, Server, Sun } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Button, Card, Segmented } from '@ride/ui';
import type { ThemePreference } from '@ride/tokens';
import type {
  BundleView,
  RideModuleContext,
  RideModuleSdk,
  RideThemeSnapshot,
  SyncedUiModule,
} from '@ride/sdk';
import type { LocalePreference } from '../../i18n';
import type { HostBridge } from '../../state/hostBridge';
import { collectSortedModuleRoutes, resolveLocalizedTitle } from '../../state/moduleRoutes';
import { ModuleMountView } from '../../microfrontends/ModuleMountView';
import { BundlesTab } from './BundlesTab';
import { ModelsTab } from './ModelsTab';

export type SettingsTabId = 'general' | 'models' | 'bundles' | 'daemon' | `ext:${string}`;

export interface SettingsScreenProps {
  bridge: HostBridge;
  theme: ThemePreference;
  onChangeTheme: (theme: ThemePreference) => Promise<void>;
  locale: LocalePreference;
  onChangeLocale: (locale: LocalePreference) => Promise<void>;
  bundles: BundleView[];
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
  ) => RideModuleSdk;
  moduleContext: RideModuleContext;
  legacyBridgeActive?: boolean;
  requestedTab?: SettingsTabId;
}

export function SettingsScreen({
  bridge,
  theme,
  onChangeTheme,
  locale,
  onChangeLocale,
  bundles,
  uiModules,
  onRefreshBundles,
  daemonUrl,
  remoteUrl,
  onOpenDaemonPage,
  themeSnapshot,
  isCompact,
  createSdkForModule,
  moduleContext,
  legacyBridgeActive = true,
  requestedTab,
}: SettingsScreenProps) {
  const { t, i18n } = useTranslation();
  const [activeTab, setActiveTab] = useState<SettingsTabId>(requestedTab ?? 'general');

  useEffect(() => {
    if (requestedTab) {
      setActiveTab(requestedTab);
    }
  }, [requestedTab]);

  useEffect(() => {
    if (!legacyBridgeActive && activeTab === 'models') {
      setActiveTab('general');
    }
  }, [legacyBridgeActive, activeTab]);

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
        ...(legacyBridgeActive
          ? [{ value: 'models' as SettingsTabId, label: t('models') }]
          : []),
        { value: 'bundles' as SettingsTabId, label: t('bundlesTitle') },
        { value: 'daemon' as SettingsTabId, label: t('navDaemon') },
        ...extTabs.map((item) => ({ value: item.value, label: item.label })),
      ],
      extTabs,
    };
  }, [t, i18n.language, uiModules, legacyBridgeActive]);

  const activeExt = settingsTabs.extTabs.find((item) => item.value === activeTab);

  return (
    <div data-testid="settings-screen" className="min-h-0 flex-1 overflow-y-auto p-4 sm:p-6">
      <div className="mx-auto flex w-full max-w-[760px] flex-col gap-5">
        <div
          data-testid="settings-header"
          className="flex flex-wrap items-center justify-between gap-3"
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

        {activeTab === 'general' && (
          <div data-testid="settings-general-tab" className="flex flex-col gap-3.5">
            <Card variant="vellum" className="flex flex-col gap-3.5 p-5">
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
                options={[
                  { value: 'system', label: t('followSystem'), icon: <Monitor size={14} /> },
                  { value: 'light', label: t('themeLight'), icon: <Sun size={14} /> },
                  { value: 'dark', label: t('themeDark'), icon: <Moon size={14} /> },
                ]}
              />
            </Card>

            <Card variant="vellum" className="flex flex-col gap-3.5 p-5">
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
                options={[
                  { value: 'system', label: t('followSystem') },
                  { value: 'en', label: t('languageEnglish') },
                  { value: 'zh', label: t('languageChinese') },
                ]}
              />
            </Card>
          </div>
        )}

        {legacyBridgeActive && activeTab === 'models' && <ModelsTab bridge={bridge} />}

        {activeTab === 'bundles' && (
          <BundlesTab
            bridge={bridge}
            bundles={bundles}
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
                <div className="text-sm font-semibold text-foreground">
                  {remoteUrl || t('daemonLocal')}
                </div>
                <div className="font-mono text-xs text-muted-foreground">{daemonUrl}</div>
              </div>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <Button variant="filled" onClick={onOpenDaemonPage}>
                {t('openDaemonPage')}
              </Button>
            </div>
          </Card>
        )}

        {activeExt && (
          <ModuleMountView
            scope="settings"
            mod={activeExt.mod}
            sdk={createSdkForModule(
              activeExt.mod.module,
              activeExt.mod.ui.capabilities,
              activeExt.mod.bundle,
              activeExt.mod.ui.shared_context_topics,
              activeExt.route.path,
            )}
            context={moduleContext}
            themeSnapshot={themeSnapshot}
            isCompact={isCompact}
            subPath={activeExt.route.path}
          />
        )}
      </div>
    </div>
  );
}
