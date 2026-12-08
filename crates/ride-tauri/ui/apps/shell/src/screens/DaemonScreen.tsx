import { useMemo, useRef, useState } from 'react';
import {
  ArrowRight,
  ChevronLeft,
  ChevronRight,
  Plus,
  RefreshCw,
  Trash2,
} from 'lucide-react';
import { AnimatePresence } from 'motion/react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import type {
  BundleSyncState,
  BundleView,
  DaemonEntry,
  HostFailure,
  SyncedUiModule,
} from '@ride/sdk';
import type { ThemePreference } from '@ride/tokens';
import {
  Button,
  DRILL_DOWN_TRANSITION,
  IconButton,
  ProgressRing,
  cn,
  useToast,
} from '@ride/ui';
import { BundleDialogs } from '../components/BundleDialogs';
import { DaemonAppSettingsButton } from '../components/DaemonAppSettingsButton';
import { DaemonConnectDialog } from '../components/DaemonConnectDialog';
import type { LocalePreference } from '../i18n';
import { DesktopWindowControls, useDesktopWindowChrome } from '../layout/DesktopWindowChrome';
import { useBundleManager } from '../modules/settings/useBundleManager';
import type { HostBridge } from '../state/hostBridge';
import { DaemonExtensionsSection } from './daemon/DaemonExtensionsSection';
import { DaemonStatusStrip } from './daemon/DaemonStatusStrip';

export interface DaemonScreenProps {
  bridge: HostBridge;
  booting: boolean;
  ready: boolean;
  engineReady: boolean;
  hasEnteredWorkspace: boolean;
  url: string;
  remoteUrl: string;
  daemons: DaemonEntry[];
  bundles: BundleView[];
  uiModules: SyncedUiModule[];
  bundleSync: BundleSyncState;
  error: HostFailure | null;
  theme: ThemePreference;
  locale: LocalePreference;
  onChangeTheme: (theme: ThemePreference) => void;
  onChangeLocale: (locale: LocalePreference) => void;
  onRetryBoot: () => Promise<void>;
  onRetrySync: () => Promise<void>;
  onReconnectDaemon: () => Promise<void>;
  onSwitchDaemon: (url: string, secret?: string | null) => Promise<HostFailure | null>;
  onForgetDaemon: (url: string) => Promise<void>;
  onRefreshBundles: () => Promise<void>;
  onEnterWorkspace: () => void;
}

type DaemonSubView = 'list' | 'detail';

const drillVariants = {
  initial: (dir: number) => ({ opacity: 0, x: dir >= 0 ? 16 : -16 }),
  animate: {
    opacity: 1,
    x: 0,
    transition: DRILL_DOWN_TRANSITION.enter,
  },
  exit: (dir: number) => ({
    opacity: 0,
    x: dir >= 0 ? -12 : 12,
    transition: DRILL_DOWN_TRANSITION.exit,
  }),
};

function formatEndpoint(rawUrl: string): string {
  if (!rawUrl) return '127.0.0.1';
  return rawUrl.replace(/^https?:\/\//i, '').replace(/\/+$/, '');
}

export function DaemonScreen({
  bridge,
  booting,
  ready,
  engineReady,
  hasEnteredWorkspace,
  url,
  remoteUrl,
  daemons,
  bundles,
  uiModules,
  bundleSync,
  error,
  theme,
  locale,
  onChangeTheme,
  onChangeLocale,
  onRetryBoot,
  onRetrySync,
  onReconnectDaemon,
  onSwitchDaemon,
  onForgetDaemon,
  onRefreshBundles,
  onEnterWorkspace,
}: DaemonScreenProps) {
  const { t } = useTranslation();
  const { showToast } = useToast();
  const { platform, isCustomChrome, windowState } = useDesktopWindowChrome();
  const isMobile = platform === 'ios' || platform === 'android';
  const mgr = useBundleManager({ bridge, uiModules, onRefreshBundles });

  const [subView, setSubView] = useState<DaemonSubView>('list');
  const [drillDirection, setDrillDirection] = useState(1);
  const [actionBusy, setActionBusy] = useState(false);
  const [switchingUrl, setSwitchingUrl] = useState<string | null>(null);
  const [connectDialogOpen, setConnectDialogOpen] = useState(false);
  const [connectDialogUrl, setConnectDialogUrl] = useState('');
  const [connectDialogFailure, setConnectDialogFailure] = useState<HostFailure | null>(null);
  const [installOpen, setInstallOpen] = useState(false);
  const installInputRef = useRef<HTMLInputElement | null>(null);

  const rideStdBundle = useMemo(
    () =>
      bundles.find((b) => b.name === 'ride-std' || b.modules.includes('ride-std-client')) ?? null,
    [bundles],
  );

  const syncProgress = useMemo(() => {
    switch (bundleSync.phase) {
      case 'connecting':
        return { label: t('bundleSyncConnecting'), value: null as number | null };
      case 'fetching_manifest':
        return { label: t('bundleSyncFetchingManifest'), value: null as number | null };
      case 'downloading': {
        const value =
          bundleSync.bytes_total > 0
            ? Math.round((bundleSync.bytes_done / bundleSync.bytes_total) * 100)
            : bundleSync.total > 0
              ? Math.round((bundleSync.completed / bundleSync.total) * 100)
              : null;
        return {
          label: t('bundleSyncDownloading', {
            current: bundleSync.current,
            completed: bundleSync.completed,
            total: bundleSync.total,
          }),
          value,
        };
      }
      case 'mounting': {
        const value =
          bundleSync.total > 0
            ? Math.round((bundleSync.completed / bundleSync.total) * 100)
            : null;
        return {
          label: t('bundleSyncMounting', {
            current: bundleSync.current,
            completed: bundleSync.completed,
            total: bundleSync.total,
          }),
          value,
        };
      }
      default:
        return null;
    }
  }, [bundleSync, t]);

  const activeDotTone = !ready
    ? booting
      ? 'amber-pulse'
      : 'slate'
    : engineReady
      ? 'green'
      : syncProgress
        ? 'amber-pulse'
        : 'amber';

  const activeStatusShort = !ready
    ? booting
      ? t('daemonStatusSyncing')
      : t('daemonOfflineShort')
    : engineReady
      ? t('daemonStatusReady')
      : syncProgress
        ? t('daemonStatusSyncing')
        : bundleSync.phase === 'error'
          ? t('daemonStatusNeedsUpdate')
          : t('daemonStatusNeedsEngine');

  const workspaceActionLabel = hasEnteredWorkspace
    ? t('returnToWorkspace')
    : t('enterWorkspace');

  const selectedDaemonKey = remoteUrl || '__local__';
  const selectedDaemonName = remoteUrl ? formatEndpoint(remoteUrl) : t('daemonLocal');
  const displayEndpoint = formatEndpoint(url || remoteUrl);

  const daemonItems = useMemo(() => {
    const items: Array<{
      key: string;
      url: string;
      name: string;
      endpoint: string;
      isLocal: boolean;
    }> = [
      {
        key: '__local__',
        url: '',
        name: t('daemonLocal'),
        endpoint: remoteUrl === '' && url ? formatEndpoint(url) : '127.0.0.1',
        isLocal: true,
      },
    ];
    for (const d of daemons) {
      items.push({
        key: d.url,
        url: d.url,
        name: formatEndpoint(d.url),
        endpoint: d.url,
        isLocal: false,
      });
    }
    return items;
  }, [daemons, remoteUrl, t, url]);

  const runAction = async (task: () => Promise<void>) => {
    if (actionBusy) return;
    setActionBusy(true);
    try {
      await task();
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setActionBusy(false);
    }
  };

  const openDetail = () => {
    setDrillDirection(1);
    setSubView('detail');
  };

  const backToList = () => {
    setDrillDirection(-1);
    setSubView('list');
  };

  const handleSelectDaemon = async (targetUrl: string) => {
    if (switchingUrl !== null) return;
    if (targetUrl === remoteUrl) {
      openDetail();
      return;
    }
    setSwitchingUrl(targetUrl);
    const err = await onSwitchDaemon(targetUrl, null);
    setSwitchingUrl(null);
    if (err) {
      setConnectDialogUrl(targetUrl);
      setConnectDialogFailure(err);
      setConnectDialogOpen(true);
      return;
    }
    openDetail();
  };

  const openAddDialog = () => {
    setConnectDialogUrl('');
    setConnectDialogFailure(null);
    setConnectDialogOpen(true);
  };

  const handleForgetActive = async () => {
    if (!remoteUrl || actionBusy) return;
    await runAction(async () => {
      const target = remoteUrl;
      await onForgetDaemon(target);
      await onSwitchDaemon('', null);
      backToList();
    });
  };

  const handleEnableEngineBundle = () => {
    if (!rideStdBundle) return;
    const target = rideStdBundle;
    void runAction(async () => {
      const approved = Array.from(new Set([...target.approved, ...target.pending]));
      await bridge.bundleSetEnabled(target.name, true, approved);
      showToast(t('bundleEnabledNotice', { name: target.name }), 'success');
      await onRefreshBundles();
    });
  };

  const handleUpgradeEngineBundle = () => {
    if (!rideStdBundle || !bridge.bundleUpgrade) return;
    const target = rideStdBundle;
    void runAction(async () => {
      const report = await bridge.bundleUpgrade!(target.name, target.approved);
      if (report?.warnings?.some((w) => w.includes('up to date'))) {
        showToast(t('bundleAlreadyUpToDate', { name: target.name }), 'info');
      } else {
        showToast(t('bundleUpgradedNotice', { name: target.name }), 'success');
      }
      await onRefreshBundles();
    });
  };

  const renderStatusDot = (tone: 'green' | 'amber' | 'amber-pulse' | 'slate') => (
    <span className="relative inline-flex size-1.5 shrink-0 items-center justify-center">
      {tone === 'amber-pulse' && (
        <span
          aria-hidden="true"
          className="ride-status-pulse absolute inset-0 rounded-full bg-amber-500"
        />
      )}
      <span
        aria-hidden="true"
        className={cn(
          'relative size-1.5 rounded-full',
          tone === 'green' && 'bg-emerald-500',
          (tone === 'amber' || tone === 'amber-pulse') && 'bg-amber-500',
          tone === 'slate' && 'bg-slate-400 dark:bg-slate-500',
        )}
      />
    </span>
  );

  return (
    <div
      data-testid="daemon-screen"
      data-fullscreen={windowState.fullscreen ? 'true' : 'false'}
      className="relative z-10 flex h-full w-full flex-col overflow-hidden text-foreground"
    >
      {isMobile ? (
        <div className="shrink-0" style={{ paddingTop: 'var(--inset-top, 0px)' }} />
      ) : (
        <div
          data-tauri-drag-region
          data-testid="daemon-drag-region"
          className="flex h-10 w-full shrink-0 items-center justify-end px-3 select-none"
          style={{ paddingTop: 'var(--inset-top, 0px)' }}
        >
          {isCustomChrome && <DesktopWindowControls windowState={windowState} />}
        </div>
      )}

      <main
        className="relative min-h-0 flex-1 overflow-y-auto"
        style={{ paddingBottom: 'var(--inset-bottom, 0px)' }}
      >
        <AnimatePresence mode="wait" initial={false} custom={drillDirection}>
          {subView === 'list' ? (
            <m.section
              key="list"
              data-testid="daemon-list-view"
              data-tauri-drag-region
              custom={drillDirection}
              variants={drillVariants}
              initial="initial"
              animate="animate"
              exit="exit"
              className="flex min-h-full w-full flex-col justify-center px-6 py-10"
            >
              <div data-tauri-drag-region className="mx-auto flex w-full max-w-[460px] flex-col">
                <div
                  data-tauri-drag-region
                  className="mb-5 flex items-center gap-2.5 px-1 select-none"
                >
                  <img
                    src="/ride-mark.png"
                    alt=""
                    aria-hidden="true"
                    className="pointer-events-none size-7 shrink-0 rounded-lg bg-white object-cover shadow-xs ring-1 ring-border/70"
                  />
                  <h1 className="pointer-events-none m-0 text-[22px] font-medium tracking-tight text-foreground">
                    Daemon
                  </h1>
                </div>

                <div
                  role="listbox"
                  aria-label={t('daemonConnectionsTitle')}
                  className="glass-pane-vellum divide-y divide-border/60 overflow-hidden rounded-xl"
                >
                  {daemonItems.map((item) => {
                    const isSelected = item.url === remoteUrl;
                    const isSwitching = switchingUrl === item.url;

                    return (
                      <div
                        key={item.key}
                        className={cn(
                          'group relative flex min-h-[58px] items-center transition-colors',
                          isSelected
                            ? 'bg-primary/[0.075] dark:bg-primary/[0.11] hover:bg-primary/[0.10] dark:hover:bg-primary/[0.14]'
                            : 'hover:bg-foreground/[0.035]',
                        )}
                      >
                        <button
                          type="button"
                          role="option"
                          aria-selected={isSelected}
                          data-testid={`daemon-item-${item.key}`}
                          disabled={switchingUrl !== null}
                          onClick={() => void handleSelectDaemon(item.url)}
                          className="flex min-h-[58px] min-w-0 flex-1 items-center gap-3 px-4 py-2.5 text-left outline-none cursor-pointer focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring/50"
                        >
                          {isSwitching ? (
                            <ProgressRing size={13} />
                          ) : (
                            renderStatusDot(isSelected ? activeDotTone : 'slate')
                          )}

                          <div className="min-w-0 flex-1">
                            <div className="truncate text-[14px] font-medium text-foreground">
                              {item.name}
                            </div>
                            <div className="mt-0.5 truncate font-mono text-[11.5px] text-muted-foreground/85 tabular-nums">
                              {item.endpoint}
                            </div>
                          </div>

                          {isSelected && (
                            <span className="shrink-0 text-[12px] text-muted-foreground">
                              {activeStatusShort}
                            </span>
                          )}

                          <ChevronRight
                            size={15}
                            aria-hidden="true"
                            className="shrink-0 text-muted-foreground/70 transition-transform duration-150 group-hover:translate-x-0.5 group-hover:text-foreground"
                          />
                        </button>

                        {!item.isLocal && !isSelected && (
                          <IconButton
                            label={t('delete')}
                            disabled={switchingUrl !== null}
                            onClick={(e) => {
                              e.stopPropagation();
                              void onForgetDaemon(item.url);
                            }}
                            className="mr-2 size-7 shrink-0 rounded-md text-muted-foreground opacity-0 transition-opacity hover:bg-destructive/12 hover:text-destructive group-hover:opacity-100 focus-visible:opacity-100"
                          >
                            <Trash2 size={13} />
                          </IconButton>
                        )}
                      </div>
                    );
                  })}
                </div>

                <div data-tauri-drag-region className="mt-3 flex justify-start">
                  <Button
                    variant="ghost"
                    size="sm"
                    data-testid="daemon-add-connection-btn"
                    className="h-9 rounded-lg px-2.5 text-[13px] font-medium text-muted-foreground hover:text-foreground"
                    onClick={openAddDialog}
                  >
                    <Plus size={14} />
                    <span>{t('daemonAddConnection')}</span>
                  </Button>
                </div>
              </div>
            </m.section>
          ) : (
            <m.section
              key="detail"
              data-testid="daemon-detail-view"
              data-tauri-drag-region
              custom={drillDirection}
              variants={drillVariants}
              initial="initial"
              animate="animate"
              exit="exit"
              className="flex min-h-full w-full flex-col"
            >
              <div
                data-tauri-drag-region
                className="mx-auto flex w-full max-w-[620px] flex-col gap-7 px-5 pt-3 pb-20 sm:px-8 sm:pt-6"
              >
                <nav data-tauri-drag-region className="flex items-center justify-between gap-3">
                  <Button
                    variant="ghost"
                    size="sm"
                    data-testid="daemon-back-btn"
                    className="-ml-2 h-8 rounded-lg px-2 text-[13px] font-medium text-muted-foreground hover:text-foreground"
                    onClick={backToList}
                  >
                    <ChevronLeft size={15} />
                    <span>{t('backLabel')}</span>
                  </Button>

                  <div className="flex shrink-0 items-center gap-2">
                    {ready && engineReady && (
                      <Button
                        variant="ghost"
                        size="sm"
                        disabled={actionBusy}
                        className="h-8 rounded-lg text-muted-foreground hover:text-foreground"
                        leadingIcon={<RefreshCw size={13} />}
                        onClick={() => void runAction(onReconnectDaemon)}
                      >
                        {t('daemonReconnect')}
                      </Button>
                    )}
                    {engineReady ? (
                      <Button
                        variant="cobalt"
                        size="sm"
                        data-testid="daemon-enter-workspace-btn"
                        className="h-8 rounded-lg"
                        onClick={onEnterWorkspace}
                      >
                        <span>{workspaceActionLabel}</span>
                        <ArrowRight size={14} />
                      </Button>
                    ) : (
                      <Button
                        variant="cobalt"
                        size="sm"
                        disabled={actionBusy || booting}
                        className="h-8 rounded-lg"
                        leadingIcon={<RefreshCw size={13} />}
                        onClick={() => void runAction(ready ? onReconnectDaemon : onRetryBoot)}
                      >
                        {t('daemonReconnect')}
                      </Button>
                    )}
                  </div>
                </nav>

                <header
                  data-testid="daemon-header"
                  data-tauri-drag-region
                  className="glass-pane-vellum flex flex-wrap items-start justify-between gap-4 rounded-xl px-4 py-3.5"
                >
                  <div className="min-w-0">
                    <div className="flex items-center gap-2.5">
                      <h1 className="m-0 truncate text-[22px] leading-snug font-medium tracking-tight text-foreground">
                        {selectedDaemonName}
                      </h1>
                      <span
                        className={cn(
                          'inline-flex items-center gap-1.5 rounded-full px-2 py-0.5 text-[11px] font-medium text-foreground/85',
                          activeDotTone === 'green'
                            ? 'glass-pane-emerald'
                            : activeDotTone === 'slate'
                              ? 'glass-pane-canvas'
                              : 'glass-pane-amber',
                        )}
                      >
                        {renderStatusDot(activeDotTone)}
                        <span>{activeStatusShort}</span>
                      </span>
                    </div>
                    <div className="mt-1.5 flex flex-wrap items-center gap-1.5 font-mono text-[12px] text-muted-foreground tabular-nums">
                      <span>{displayEndpoint}</span>
                      {mgr.versionInfo && (
                        <>
                          <span aria-hidden="true">·</span>
                          <span>{mgr.versionInfo}</span>
                        </>
                      )}
                    </div>
                  </div>

                  {remoteUrl !== '' && (
                    <Button
                      variant="ghost"
                      size="xs"
                      data-testid="daemon-forget-btn"
                      disabled={actionBusy}
                      className="h-8 rounded-lg px-2.5 text-xs text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                      leadingIcon={<Trash2 size={13} />}
                      onClick={() => void handleForgetActive()}
                    >
                      {t('daemonForget')}
                    </Button>
                  )}
                </header>

                <DaemonStatusStrip
                  booting={booting}
                  ready={ready}
                  engineReady={engineReady}
                  url={url}
                  remoteUrl={remoteUrl}
                  error={error}
                  bundleSync={bundleSync}
                  syncProgress={syncProgress}
                  rideStdBundle={rideStdBundle}
                  canUpgrade={Boolean(bridge.bundleUpgrade)}
                  actionBusy={actionBusy}
                  selectedDaemonKey={selectedDaemonKey}
                  onRetryBoot={() => runAction(onRetryBoot)}
                  onRetrySync={() => runAction(onRetrySync)}
                  onSwitchToLocal={() =>
                    runAction(async () => {
                      await onSwitchDaemon('', null);
                    })
                  }
                  onEnableEngineBundle={handleEnableEngineBundle}
                  onUpgradeEngineBundle={handleUpgradeEngineBundle}
                  onOpenInstallBar={() => {
                    setInstallOpen(true);
                    setTimeout(() => installInputRef.current?.focus(), 40);
                  }}
                />

                <DaemonExtensionsSection
                  ready={ready}
                  bundles={bundles}
                  bundleSync={bundleSync}
                  canUpgrade={Boolean(bridge.bundleUpgrade)}
                  canRemove={Boolean(bridge.bundleRemove)}
                  installOpen={installOpen}
                  onToggleInstallOpen={() => {
                    setInstallOpen((prev) => {
                      const next = !prev;
                      if (next) setTimeout(() => installInputRef.current?.focus(), 40);
                      return next;
                    });
                  }}
                  installInputRef={installInputRef}
                  manager={mgr}
                  onRefreshBundles={onRefreshBundles}
                />
              </div>
            </m.section>
          )}
        </AnimatePresence>
      </main>

      <DaemonAppSettingsButton
        theme={theme}
        locale={locale}
        onChangeTheme={onChangeTheme}
        onChangeLocale={onChangeLocale}
      />

      <DaemonConnectDialog
        open={connectDialogOpen}
        initialUrl={connectDialogUrl}
        initialFailure={connectDialogFailure}
        onOpenChange={setConnectDialogOpen}
        onConnect={async (target, secret) => {
          const err = await onSwitchDaemon(target, secret);
          if (!err) {
            openDetail();
          }
          return err;
        }}
      />

      <BundleDialogs manager={mgr} />
    </div>
  );
}
