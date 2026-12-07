import { useState } from 'react';
import { CheckCircle2 } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Card, Chip, ToastProvider } from '@ride/ui';
import { ResponsiveScaffold } from './layout/ResponsiveScaffold';
import { BootScreen } from './screens/BootScreen';
import { BundleSyncScreen } from './screens/BundleSyncScreen';
import { DaemonManager } from './screens/DaemonManager';
import { EngineBootstrapScreen } from './screens/EngineBootstrapScreen';
import type { HostBridge } from './state/hostBridge';
import { useBreakpoint } from './state/useBreakpoint';
import { useHostShell } from './state/useHostShell';
import { useTheme } from './state/useTheme';

export function App({ bridge }: { bridge?: HostBridge }) {
  const { t } = useTranslation();
  const shell = useHostShell(bridge);
  const breakpoint = useBreakpoint();
  useTheme(shell.theme);
  const [forceBootstrap, setForceBootstrap] = useState(false);

  const daemonLabel = shell.remoteUrl || t('daemonLocal');
  const effectivePhase =
    forceBootstrap && !shell.engineReady && shell.ready ? 'bootstrap' : shell.phase;

  return (
    <ToastProvider>
      <ResponsiveScaffold
        breakpoint={breakpoint}
        activeNav={shell.activeNav}
        onSelectNav={shell.setActiveNav}
        sidebarExpanded={shell.sidebarExpanded}
        onToggleSidebar={() => void shell.toggleSidebar()}
        theme={shell.theme}
        onChangeTheme={(theme) => void shell.setTheme(theme)}
        locale={shell.locale}
        onChangeLocale={(locale) => void shell.setLocale(locale)}
        daemonLabel={daemonLabel}
        onOpenDaemonManager={() => shell.setDaemonDialogOpen(true)}
      >
        {effectivePhase === 'boot' && (
          <BootScreen
            error={shell.error}
            daemonUrl={shell.url}
            onRetry={() => void shell.boot()}
            onOpenDaemonManager={() => shell.setDaemonDialogOpen(true)}
          />
        )}

        {effectivePhase === 'sync' && (
          <BundleSyncScreen
            state={shell.bundleSync}
            onRetrySync={() => void shell.bridge.syncBundles()}
            onOpenDaemonManager={() => shell.setDaemonDialogOpen(true)}
            onOpenBootstrap={() => setForceBootstrap(true)}
          />
        )}

        {effectivePhase === 'bootstrap' && (
          <EngineBootstrapScreen
            bridge={shell.bridge}
            bundles={shell.bundles}
            onInstalled={async () => {
              await shell.refreshBundles();
              setForceBootstrap(false);
            }}
            onOpenDaemonManager={() => shell.setDaemonDialogOpen(true)}
          />
        )}

        {effectivePhase === 'ready' && (
          <div
            data-testid="host-ready-screen"
            style={{
              maxWidth: '760px',
              width: '100%',
              marginInline: 'auto',
              display: 'flex',
              flexDirection: 'column',
              gap: '16px',
            }}
          >
            <Card variant="filled" style={{ display: 'flex', flexDirection: 'column', gap: '12px' }}>
              <div style={{ display: 'flex', alignItems: 'center', gap: '10px' }}>
                <CheckCircle2 size={22} style={{ color: 'var(--ride-semantic-success)' }} />
                <span
                  style={{
                    fontSize: 'var(--md-sys-typescale-title-large-size)',
                    fontWeight: 500,
                  }}
                >
                  {t('engineReadyTitle')}
                </span>
              </div>
              <div style={{ color: 'var(--md-sys-color-on-surface-variant)' }}>
                {t('engineReadySubtitle', {
                  url: shell.url || t('daemonLocal'),
                  modules: shell.bundles.length,
                })}
              </div>
              <div style={{ display: 'flex', flexWrap: 'wrap', gap: '8px' }}>
                <Chip variant="assist" selected>
                  {`${t('agents')}: ${shell.agents.length}`}
                </Chip>
                <Chip variant="assist">
                  {`${t('models')}: ${shell.models.length}`}
                </Chip>
                <Chip variant="assist">
                  {`${t('bundlesTitle')}: ${shell.bundles.length}`}
                </Chip>
              </div>
            </Card>
          </div>
        )}
      </ResponsiveScaffold>

      <DaemonManager
        open={shell.daemonDialogOpen}
        onOpenChange={shell.setDaemonDialogOpen}
        currentRemoteUrl={shell.remoteUrl}
        daemons={shell.daemons}
        onSwitch={shell.switchDaemon}
        onForget={shell.forgetDaemon}
      />
    </ToastProvider>
  );
}

export default App;
