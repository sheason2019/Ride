import { useMemo, useState } from 'react';
import { Monitor, Moon, Server, Sun } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Button, Card, Segmented } from '@ride/ui';
import type { ThemePreference } from '@ride/tokens';
import type {
  BundleSyncState,
  BundleView,
  RideModuleContext,
  RideModuleSdk,
  RideThemeSnapshot,
  SyncedUiModule,
} from '@ride/sdk';
import { EngineRequiredNotice } from '../../components/EngineRequiredNotice';
import type { LocalePreference } from '../../i18n';
import type { HostBridge } from '../../state/hostBridge';
import { ModuleMountView, type LoadedEsmModule } from '../../microfrontends/ModuleMountView';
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
  ready?: boolean;
  engineReady?: boolean;
  bundleSync?: BundleSyncState;
  onOpenDaemonManager: () => void;
  onOpenDaemonPage?: () => void;
  themeSnapshot: RideThemeSnapshot;
  isCompact: boolean;
  createSdkForModule: (moduleId: string) => RideModuleSdk;
  moduleContext: RideModuleContext;
  loadL1Module?: (url: string) => Promise<LoadedEsmModule>;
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
  ready = true,
  engineReady = true,
  bundleSync = { phase: 'ready', has_engine: true, module_count: 0 },
  onOpenDaemonManager,
  onOpenDaemonPage,
  themeSnapshot,
  isCompact,
  createSdkForModule,
  moduleContext,
  loadL1Module,
}: SettingsScreenProps) {
  const { t } = useTranslation();
  const [activeTab, setActiveTab] = useState<SettingsTabId>('general');

  const settingsTabs = useMemo(() => {
    const extTabs = uiModules.flatMap((m) =>
      m.ui.routes
        .filter((r) => r.placement === 'settings_tab')
        .map((r) => ({
          value: `ext:${m.bundle}/${m.module}` as SettingsTabId,
          label: r.title,
          mod: m,
          route: r,
        })),
    );
    return {
      options: [
        { value: 'general' as SettingsTabId, label: t('appearance') },
        { value: 'models' as SettingsTabId, label: t('models') },
        { value: 'bundles' as SettingsTabId, label: t('bundlesTitle') },
        { value: 'daemon' as SettingsTabId, label: t('navDaemon') },
        ...extTabs.map((item) => ({ value: item.value, label: item.label })),
      ],
      extTabs,
    };
  }, [t, uiModules]);

  const activeExt = settingsTabs.extTabs.find((item) => item.value === activeTab);

  return (
    <div data-testid="settings-screen" className="min-h-0 flex-1 overflow-y-auto p-4 sm:p-6">
      <div className="mx-auto flex w-full max-w-[760px] flex-col gap-5">
        <div className="flex flex-wrap items-center justify-between gap-3">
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
                options={[
                  { value: 'system', label: t('followSystem'), icon: <Monitor size={14} /> },
                  { value: 'light', label: t('themeLight'), icon: <Sun size={14} /> },
                  { value: 'dark', label: t('themeDark'), icon: <Moon size={14} /> },
                ]}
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
                options={[
                  { value: 'system', label: t('followSystem') },
                  { value: 'en', label: t('languageEnglish') },
                  { value: 'zh', label: t('languageChinese') },
                ]}
              />
            </Card>
          </div>
        )}

        {activeTab === 'models' &&
          (engineReady ? (
            <ModelsTab bridge={bridge} />
          ) : (
            <EngineRequiredNotice
              ready={ready}
              bundleSync={bundleSync}
              description={t('modelsUnavailableDescription')}
              onOpenDaemonPage={onOpenDaemonPage ?? onOpenDaemonManager}
              testId="models-engine-unavailable"
            />
          ))}

        {activeTab === 'bundles' &&
          (ready ? (
            <BundlesTab
              bridge={bridge}
              bundles={bundles}
              uiModules={uiModules}
              onRefreshBundles={onRefreshBundles}
            />
          ) : (
            <Card variant="glass" className="p-5 text-sm text-muted-foreground">
              {t('daemonConnectBundlesHint')}
            </Card>
          ))}

        {activeTab === 'daemon' && (
          <Card
            variant="glass"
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
              {onOpenDaemonPage && (
                <Button variant="filled" onClick={onOpenDaemonPage}>
                  {t('openDaemonPage')}
                </Button>
              )}
              <Button variant="tonal" onClick={onOpenDaemonManager}>
                {t('switchDaemon')}
              </Button>
            </div>
          </Card>
        )}

        {activeExt && (
          <ModuleMountView
            mod={activeExt.mod}
            sdk={createSdkForModule(activeExt.mod.module)}
            context={moduleContext}
            themeSnapshot={themeSnapshot}
            isCompact={isCompact}
            subPath={activeExt.route.path}
            loadL1Module={loadL1Module}
          />
        )}
      </div>
    </div>
  );
}
