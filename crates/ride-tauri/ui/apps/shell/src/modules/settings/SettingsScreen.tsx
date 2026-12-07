import { useMemo, useState } from 'react';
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
  onOpenDaemonManager: () => void;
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
  onOpenDaemonManager,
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
    <div
      data-testid="settings-screen"
      style={{
        maxWidth: '920px',
        width: '100%',
        marginInline: 'auto',
        display: 'flex',
        flexDirection: 'column',
        gap: '20px',
      }}
    >
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', flexWrap: 'wrap', gap: '12px' }}>
        <h1 style={{ margin: 0, fontSize: 'var(--md-sys-typescale-headline-small-size)', fontWeight: 500 }}>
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
        <div data-testid="settings-general-tab" style={{ display: 'flex', flexDirection: 'column', gap: '14px' }}>
          <Card variant="filled" style={{ display: 'flex', flexDirection: 'column', gap: '14px' }}>
            <div>
              <div style={{ fontWeight: 500 }}>{t('colorTheme')}</div>
              <div style={{ fontSize: '13px', color: 'var(--md-sys-color-on-surface-variant)' }}>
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

          <Card variant="filled" style={{ display: 'flex', flexDirection: 'column', gap: '14px' }}>
            <div>
              <div style={{ fontWeight: 500 }}>{t('language')}</div>
              <div style={{ fontSize: '13px', color: 'var(--md-sys-color-on-surface-variant)' }}>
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

      {activeTab === 'models' && <ModelsTab bridge={bridge} />}

      {activeTab === 'bundles' && (
        <BundlesTab
          bridge={bridge}
          bundles={bundles}
          uiModules={uiModules}
          onRefreshBundles={onRefreshBundles}
        />
      )}

      {activeTab === 'daemon' && (
        <Card variant="filled" data-testid="settings-daemon-tab" style={{ display: 'flex', flexDirection: 'column', gap: '12px' }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: '10px' }}>
            <Server size={20} />
            <div>
              <div style={{ fontWeight: 500 }}>{remoteUrl || t('daemonLocal')}</div>
              <div style={{ fontSize: '13px', color: 'var(--md-sys-color-on-surface-variant)' }}>
                {daemonUrl}
              </div>
            </div>
          </div>
          <div>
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
  );
}
