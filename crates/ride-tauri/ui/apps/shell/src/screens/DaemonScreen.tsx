import { useMemo, useRef, useState } from 'react';
import {
  ArrowRight,
  ChevronLeft,
  ChevronRight,
  Plus,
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
  EASE_OUT_QUINT,
  IconButton,
  ProgressRing,
  SPRING_DISCLOSURE,
  TextField,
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
import { formatFailureSummary } from '../state/hostFailure';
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

const ADD_FORM_TRANSITION = {
  enter: {
    duration: 0.22,
    ease: EASE_OUT_QUINT,
  },
  exit: {
    duration: 0.18,
    ease: EASE_OUT_QUINT,
  },
} as const;

const ADD_FORM_GLASS_FIELD_CLASS =
  '[&>[data-invalid]]:border-foreground/[0.10] [&>[data-invalid]]:bg-white/35 dark:[&>[data-invalid]]:bg-white/[0.05] [&>[data-invalid]]:shadow-[inset_0_1px_0_rgb(255_255_255/0.40)] dark:[&>[data-invalid]]:shadow-[inset_0_1px_0_rgb(255_255_255/0.06)]';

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
  const [addOpen, setAddOpen] = useState(false);
  const [addUrl, setAddUrl] = useState('');
  const [addSecret, setAddSecret] = useState('');
  const [addBusy, setAddBusy] = useState(false);
  const [addFailure, setAddFailure] = useState<HostFailure | null>(null);
  const addFormRef = useRef<HTMLFormElement | null>(null);
  const addUrlInputRef = useRef<HTMLInputElement | null>(null);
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
    setAddOpen(false);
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

  const toggleAddForm = () => {
    setAddOpen((prev) => {
      const next = !prev;
      if (next) {
        setAddFailure(null);
      }
      return next;
    });
  };

  const handleAddSubmit = async () => {
    const trimmed = addUrl.trim();
    if (!trimmed || addBusy || switchingUrl !== null) return;
    setAddBusy(true);
    setAddFailure(null);
    const err = await onSwitchDaemon(trimmed, addSecret || null);
    setAddBusy(false);
    if (!err) {
      setAddOpen(false);
      setAddUrl('');
      setAddSecret('');
      openDetail();
      return;
    }
    setAddFailure(err);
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
          className="absolute inset-x-0 top-0 z-20 flex h-[38px] items-center justify-end px-3 select-none"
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
              custom={drillDirection}
              variants={drillVariants}
              initial="initial"
              animate="animate"
              exit="exit"
              className="mx-auto grid min-h-full w-full max-w-[460px] grid-rows-[1fr_auto_1fr] px-6 py-12"
            >
              <div className="flex flex-col items-center justify-end pb-5">
                <h1
                  data-testid="daemon-list-title"
                  className="text-center text-[22px] font-medium tracking-tight text-foreground"
                >
                  {t('daemonConnectionsTitle')}
                </h1>
              </div>

              <div
                role="region"
                aria-label={t('daemonConnectionsTitle')}
                data-testid="daemon-server-card"
                className="glass-pane-card divide-y divide-foreground/[0.06] overflow-hidden rounded-2xl"
              >
                <div data-testid="daemon-add-item" className="flex flex-col">
                  <button
                    type="button"
                    data-testid="daemon-add-connection-btn"
                    aria-expanded={addOpen}
                    disabled={switchingUrl !== null}
                    onClick={toggleAddForm}
                    className="group flex min-h-[58px] w-full items-center gap-3 px-4 py-2.5 text-left transition-colors hover:bg-foreground/[0.035] active:bg-foreground/[0.06] outline-none cursor-pointer focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring/50"
                  >
                    <span className="inline-flex size-4 shrink-0 items-center justify-center text-muted-foreground transition-colors group-hover:text-foreground">
                      <Plus
                        size={15}
                        aria-hidden="true"
                        className={cn(
                          'transition-transform duration-200 ease-out motion-reduce:transition-none',
                          addOpen && 'rotate-45 text-foreground',
                        )}
                      />
                    </span>
                    <span className="min-w-0 flex-1 truncate text-[14px] font-medium text-foreground">
                      {t('daemonAddConnection')}
                    </span>
                    <ChevronRight
                      size={15}
                      aria-hidden="true"
                      className={cn(
                        'shrink-0 text-muted-foreground/70 transition-transform duration-200 ease-out motion-reduce:transition-none group-hover:text-foreground',
                        addOpen && 'rotate-90 text-foreground',
                      )}
                    />
                  </button>

                  <AnimatePresence initial={false}>
                    {addOpen && (
                      <m.div
                        key="daemon-add-form"
                        initial={{ height: 0, opacity: 0 }}
                        animate={{
                          height: 'auto',
                          opacity: 1,
                          transition: ADD_FORM_TRANSITION.enter,
                        }}
                        exit={{
                          height: 0,
                          opacity: 0,
                          transition: ADD_FORM_TRANSITION.exit,
                        }}
                        onAnimationComplete={() => {
                          if (addOpen && !addFormRef.current?.contains(document.activeElement)) {
                            addUrlInputRef.current?.focus({ preventScroll: true });
                          }
                        }}
                        className="overflow-hidden"
                      >
                        <m.form
                          ref={addFormRef}
                          data-testid="daemon-add-form"
                          initial={{ opacity: 0, y: -6 }}
                          animate={{
                            opacity: 1,
                            y: 0,
                            transition: ADD_FORM_TRANSITION.enter,
                          }}
                          exit={{
                            opacity: 0,
                            y: -4,
                            transition: ADD_FORM_TRANSITION.exit,
                          }}
                          onKeyDown={(e) => {
                            if (e.key === 'Escape') {
                              e.stopPropagation();
                              setAddOpen(false);
                            }
                          }}
                          onSubmit={(e) => {
                            e.preventDefault();
                            void handleAddSubmit();
                          }}
                        >
                          <div className="flex flex-col gap-2.5 border-t border-foreground/[0.07] bg-foreground/[0.02] px-4 py-3.5">
                            <TextField
                              ref={addUrlInputRef}
                              label="URL"
                              placeholder="https://ride.example.com"
                              data-testid="daemon-add-url-input"
                              aria-invalid={addFailure ? true : undefined}
                              containerClassName={cn(
                                ADD_FORM_GLASS_FIELD_CLASS,
                                addFailure &&
                                  '[&>[data-invalid]]:border-destructive [&>[data-invalid]]:focus-within:border-destructive [&>[data-invalid]]:focus-within:ring-destructive/25',
                              )}
                              value={addUrl}
                              disabled={addBusy}
                              onChange={(e) => {
                                setAddUrl(e.target.value);
                                if (addFailure) setAddFailure(null);
                              }}
                            />
                            <AnimatePresence initial={false}>
                              {addFailure && (
                                <m.div
                                  key="daemon-add-error"
                                  data-testid="daemon-add-error"
                                  role="alert"
                                  initial={{ height: 0, opacity: 0 }}
                                  animate={{
                                    height: 'auto',
                                    opacity: 1,
                                    transition: ADD_FORM_TRANSITION.enter,
                                  }}
                                  exit={{
                                    height: 0,
                                    opacity: 0,
                                    transition: ADD_FORM_TRANSITION.exit,
                                  }}
                                  className="overflow-hidden"
                                >
                                  <p className="m-0 text-xs text-destructive">
                                    {formatFailureSummary(t, addFailure)}
                                  </p>
                                </m.div>
                              )}
                            </AnimatePresence>
                            <TextField
                              label={t('daemonSecretHint')}
                              type="password"
                              data-testid="daemon-add-secret-input"
                              containerClassName={ADD_FORM_GLASS_FIELD_CLASS}
                              value={addSecret}
                              disabled={addBusy}
                              onChange={(e) => setAddSecret(e.target.value)}
                            />
                            <div className="mt-0.5 flex items-center justify-end gap-2">
                              <Button
                                type="button"
                                variant="ghost"
                                size="xs"
                                disabled={addBusy}
                                data-testid="daemon-add-cancel-btn"
                                className="h-7 rounded-lg px-2.5 text-xs"
                                onClick={() => setAddOpen(false)}
                              >
                                {t('cancel')}
                              </Button>
                              <Button
                                type="submit"
                                variant="filled"
                                size="xs"
                                disabled={addBusy || !addUrl.trim()}
                                data-testid="daemon-add-submit-btn"
                                className="h-7 rounded-lg px-3 text-xs"
                                leadingIcon={addBusy ? <ProgressRing size={12} /> : undefined}
                              >
                                {t('connect')}
                              </Button>
                            </div>
                          </div>
                        </m.form>
                      </m.div>
                    )}
                  </AnimatePresence>
                </div>

                {daemonItems.map((item) => {
                  const isSelected = item.url === remoteUrl;
                  const isSwitching = switchingUrl === item.url;
                  const canForget = !item.isLocal && !isSelected;

                  return (
                    <div
                      key={item.key}
                      className={cn(
                        'group relative flex min-h-[58px] items-center transition-colors hover:bg-foreground/[0.035] active:bg-foreground/[0.06]',
                        canForget && 'pr-4',
                      )}
                    >
                      <button
                        type="button"
                        data-testid={`daemon-item-${item.key}`}
                        disabled={switchingUrl !== null}
                        onClick={() => void handleSelectDaemon(item.url)}
                        className={cn(
                          'flex min-h-[58px] min-w-0 flex-1 items-center gap-3 py-2.5 text-left outline-none cursor-pointer focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring/50',
                          canForget ? 'pl-4' : 'px-4',
                        )}
                      >
                        <span className="inline-flex size-4 shrink-0 items-center justify-center">
                          {isSwitching ? (
                            <ProgressRing size={13} />
                          ) : (
                            renderStatusDot(isSelected ? activeDotTone : 'slate')
                          )}
                        </span>

                        <div className="min-w-0 flex-1">
                          <div className="truncate text-[14px] font-medium text-foreground">
                            {item.name}
                          </div>
                          <div className="mt-0.5 truncate font-mono text-[11.5px] text-muted-foreground tabular-nums">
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
                          className="shrink-0 text-muted-foreground/70 transition-colors duration-150 group-hover:text-foreground"
                        />
                      </button>

                      {canForget && (
                        <div
                          data-testid={`daemon-item-trash-wrap-${item.key}`}
                          className="ml-0 flex w-0 shrink-0 items-center justify-end overflow-hidden opacity-0 pointer-events-none transition-[width,margin-left,opacity] duration-[160ms] ease-out motion-reduce:transition-none group-hover:ml-1.5 group-hover:w-7 group-hover:opacity-100 group-hover:pointer-events-auto group-focus-within:ml-1.5 group-focus-within:w-7 group-focus-within:opacity-100 group-focus-within:pointer-events-auto"
                        >
                          <IconButton
                            label={t('delete')}
                            data-testid={`daemon-forget-item-${item.key}`}
                            disabled={switchingUrl !== null}
                            onClick={(e) => {
                              e.stopPropagation();
                              void onForgetDaemon(item.url);
                            }}
                            className="size-7 shrink-0 rounded-md text-muted-foreground hover:bg-destructive/12 hover:text-destructive"
                          >
                            <Trash2 size={13} />
                          </IconButton>
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>

              <div className="flex flex-col items-center justify-start pt-4" />
            </m.section>
          ) : (
            <m.section
              key="detail"
              data-testid="daemon-detail-view"
              custom={drillDirection}
              variants={drillVariants}
              initial="initial"
              animate="animate"
              exit="exit"
              className="mx-auto flex w-full max-w-[620px] flex-col gap-7 px-5 pt-12 pb-20 sm:px-8 sm:pt-14"
            >
              <nav className="flex items-center justify-between gap-3">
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

                {(engineReady || !ready) && (
                  <div className="flex shrink-0 items-center gap-2">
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
                        data-testid="daemon-connect-btn"
                        disabled={actionBusy || booting}
                        className="h-8 rounded-lg"
                        leadingIcon={
                          actionBusy || booting ? <ProgressRing size={13} /> : undefined
                        }
                        onClick={() => void runAction(onRetryBoot)}
                      >
                        {t('daemonConnect')}
                      </Button>
                    )}
                  </div>
                )}
              </nav>

              <div
                data-testid="daemon-identity-card"
                className="glass-pane-mosaic overflow-hidden rounded-2xl"
              >
                <header
                  data-testid="daemon-header"
                  className="glass-mosaic-card flex flex-wrap items-start justify-between gap-4 px-4 py-3.5"
                >
                  <div className="min-w-0">
                    <h1 className="m-0 truncate text-[22px] leading-snug font-medium tracking-tight text-foreground">
                      {selectedDaemonName}
                    </h1>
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

                <AnimatePresence initial={false}>
                  {!(ready && engineReady) && (
                    <m.div
                      key="daemon-status-pane"
                      initial={{ height: 0, opacity: 0 }}
                      animate={{
                        height: 'auto',
                        opacity: 1,
                        transition: SPRING_DISCLOSURE.enter,
                      }}
                      exit={{
                        height: 0,
                        opacity: 0,
                        transition: SPRING_DISCLOSURE.exit,
                      }}
                      className="overflow-hidden"
                    >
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
                    </m.div>
                  )}
                </AnimatePresence>
              </div>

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
