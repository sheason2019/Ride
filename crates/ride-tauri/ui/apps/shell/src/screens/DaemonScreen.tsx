import { useMemo, useRef, useState } from 'react';
import {
  ArrowLeft,
  ChevronRight,
  LogIn,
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
  SafeArea,
  TextField,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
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
import { useBackHandler } from '../state/backStack';
import { formatFailureSummary } from '../state/hostFailure';
import {
  DaemonExtensionsSection,
  INCOMPATIBLE_MESSAGE_PATTERN,
  findIncompatibleBundleNames,
} from './daemon/DaemonExtensionsSection';
import { DaemonStatusStrip } from './daemon/DaemonStatusStrip';

export interface DaemonScreenProps {
  bridge: HostBridge;
  booting: boolean;
  ready: boolean;
  connectionReady: boolean;
  hasAvailableRoutes: boolean;
  url: string;
  remoteUrl: string;
  daemons: DaemonEntry[];
  bundles: BundleView[];
  bundleAliases?: Record<string, string>;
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
  '[&>[data-invalid]]:border-foreground/[0.10] [&>[data-invalid]]:bg-white/35 dark:[&>[data-invalid]]:bg-white/[0.05]';

function formatEndpoint(rawUrl: string): string {
  if (!rawUrl) return '127.0.0.1';
  return rawUrl.replace(/^https?:\/\//i, '').replace(/\/+$/, '');
}

export function DaemonScreen({
  bridge,
  booting,
  ready,
  connectionReady,
  hasAvailableRoutes,
  url,
  remoteUrl,
  daemons,
  bundles,
  bundleAliases,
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
  const mgr = useBundleManager({
    bridge,
    uiModules,
    aliases: bundleAliases,
    onRefreshBundles,
    versionKey: remoteUrl || url,
  });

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

  const incompatibleBundleNames = useMemo(
    () => findIncompatibleBundleNames(bundles, ready, bundleSync),
    [bundles, ready, bundleSync],
  );
  const isSyncIncompatible =
    ready &&
    bundleSync.phase === 'error' &&
    INCOMPATIBLE_MESSAGE_PATTERN.test(bundleSync.message);
  const hasIncompatibleBundle = incompatibleBundleNames.size > 0 || isSyncIncompatible;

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
    : connectionReady
      ? 'green'
      : syncProgress
        ? 'amber-pulse'
        : 'amber';

  const activeStatusShort = !ready
    ? booting
      ? t('daemonStatusSyncing')
      : t('daemonOfflineShort')
    : connectionReady
      ? t('daemonStatusReady')
      : syncProgress
        ? t('daemonStatusSyncing')
        : hasIncompatibleBundle
          ? t('daemonStatusNeedsUpdate')
          : t('daemonStatusConnected');

  const showDaemonStatusPane =
    !ready ||
    Boolean(syncProgress) ||
    (bundleSync.phase === 'error' && incompatibleBundleNames.size === 0);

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

  useBackHandler(
    () => {
      setAddOpen(false);
      return true;
    },
    addOpen,
  );

  useBackHandler(
    () => {
      backToList();
      return true;
    },
    subView === 'detail',
  );

  const handleSelectDaemon = async (targetUrl: string) => {
    if (switchingUrl !== null) return;
    setAddOpen(false);
    if (targetUrl === remoteUrl) {
      openDetail();
      return;
    }
    setSwitchingUrl(targetUrl);
    try {
      const err = await onSwitchDaemon(targetUrl, null);
      if (err) {
        setConnectDialogUrl(targetUrl);
        setConnectDialogFailure(err);
        setConnectDialogOpen(true);
        return;
      }
      openDetail();
    } finally {
      setSwitchingUrl(null);
    }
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
    try {
      const err = await onSwitchDaemon(trimmed, addSecret || null);
      if (!err) {
        setAddOpen(false);
        setAddUrl('');
        setAddSecret('');
        openDetail();
        return;
      }
      setAddFailure(err);
    } finally {
      setAddBusy(false);
    }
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
        <SafeArea top right={false} bottom={false} left={false} className="shrink-0" />
      ) : (
        <div
          data-tauri-drag-region
          data-testid="daemon-drag-region"
          className="absolute inset-x-0 top-0 z-20 flex h-[38px] items-center justify-end px-3 select-none"
          style={{
            paddingTop: 'var(--inset-top, 0px)',
            paddingLeft: 'var(--inset-left, 0px)',
            paddingRight: 'var(--inset-right, 0px)',
          }}
        >
          {isCustomChrome && <DesktopWindowControls windowState={windowState} />}
        </div>
      )}

      <main
        className="relative flex min-h-0 flex-1 flex-col overflow-x-hidden overflow-y-auto"
        style={{
          paddingLeft: 'var(--inset-left, 0px)',
          paddingRight: 'var(--inset-right, 0px)',
          paddingBottom: 'calc(var(--inset-bottom, 0px) + var(--keyboard-height, 0px))',
        }}
      >
        {/* Spacer/drag strip consumed top (mobile) and the scroller above
            consumes left/right/bottom/keyboard; zero all for the subtree. */}
        <div className="contents ride-consume-top ride-consume-right ride-consume-bottom ride-consume-left ride-consume-keyboard">
        {/* Clip viewport for the drill's sideways slide: the sections'
            x-translate otherwise expands this scroller's scrollable
            overflow region by the slide distance (measured +16px
            mid-drill), inviting a transient horizontal bar that eats
            clientHeight. overflow-x: clip on the wrapper keeps x from
            ever computing to a scroll container (unlike hidden/auto on
            the scroller); relative makes the wrapper popLayout's
            containing block so even the exiting overlay's x-overflow
            is clipped here instead of reaching <main>. The wrapper is
            a min-h-full flex column (not h-full): it grows with
            overflowing content so <main>'s bottom inset/keyboard
            padding always lands after the last row and stays
            scrollable into view. */}
        <div className="relative flex min-h-full shrink-0 flex-col overflow-x-clip">
        {/* popLayout, not wait: the entering view defines this scroller's
            height immediately while the exiting view slides out as an
            absolute overlay — no empty gap collapsing scrollHeight (and
            snapping scrollTop) mid-drill. */}
        <AnimatePresence mode="popLayout" initial={false} custom={drillDirection}>
          {subView === 'list' ? (
            <m.section
              key="list"
              data-testid="daemon-list-view"
              custom={drillDirection}
              variants={drillVariants}
              initial="initial"
              animate="animate"
              exit="exit"
              className="mx-auto grid w-full max-w-[460px] flex-1 grid-cols-[minmax(0,1fr)] grid-rows-[1fr_auto_1fr] px-6 pt-12 pb-20 sm:pt-14"
            >
              <div className="flex min-w-0 flex-col items-center justify-end pb-5">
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
                className="glass-pane-card min-w-0 divide-y divide-glass-lead-line-subtle overflow-hidden rounded-2xl"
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
                        'shrink-0 text-muted-foreground transition-transform duration-200 ease-out motion-reduce:transition-none group-hover:text-foreground',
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
                          <div className="flex flex-col gap-2.5 border-t border-glass-lead-line-subtle bg-foreground/[0.02] px-4 py-3.5">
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
                            <ProgressRing size={13} className="text-primary" />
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
                          className="shrink-0 text-muted-foreground transition-colors duration-150 group-hover:text-foreground"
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
              className="mx-auto grid w-full max-w-[620px] flex-1 grid-cols-[minmax(0,1fr)] grid-rows-[1fr_auto_1fr] px-5 pt-12 pb-20 sm:px-8 sm:pt-14"
            >
              <div className="flex min-w-0 flex-col justify-end gap-5 pb-6">
                <header
                  data-testid="daemon-header"
                  className="flex min-w-0 flex-wrap items-start justify-between gap-4 px-1"
                >
                  <div className="min-w-0 max-w-full flex-1">
                    <h1 className="m-0 truncate text-[24px] leading-snug font-medium tracking-tight text-foreground">
                      {selectedDaemonName}
                    </h1>
                    <div className="mt-1 flex min-w-0 flex-wrap items-center gap-1.5 font-mono text-[12px] text-muted-foreground tabular-nums select-text">
                      <span className="min-w-0 break-all">{displayEndpoint}</span>
                      {mgr.daemonVersion && (
                        <>
                          <span aria-hidden="true">·</span>
                          <span>
                            {t('daemonVersionLabel', { version: mgr.daemonVersion })}
                          </span>
                        </>
                      )}
                    </div>
                    {mgr.versionMismatch && mgr.daemonVersion && mgr.clientVersion && (
                      <p
                        data-testid="daemon-version-mismatch"
                        className="mt-1.5 text-xs text-amber-600 dark:text-amber-400 select-text"
                      >
                        {t('daemonVersionMismatch', {
                          daemon: mgr.daemonVersion,
                          client: mgr.clientVersion,
                        })}
                      </p>
                    )}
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
                  {showDaemonStatusPane && (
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
                      className="glass-pane-mosaic overflow-hidden rounded-2xl"
                    >
                      <DaemonStatusStrip
                        booting={booting}
                        ready={ready}
                        url={url}
                        remoteUrl={remoteUrl}
                        error={error}
                        bundleSync={bundleSync}
                        syncProgress={syncProgress}
                        actionBusy={actionBusy}
                        selectedDaemonKey={selectedDaemonKey}
                        onRetryBoot={() => runAction(onRetryBoot)}
                        onRetrySync={() => runAction(onRetrySync)}
                        onSwitchToLocal={() =>
                          runAction(async () => {
                            await onSwitchDaemon('', null);
                          })
                        }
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
                actionBusy={actionBusy}
                manager={mgr}
                onRefreshBundles={onRefreshBundles}
                onRetrySync={() => runAction(onRetrySync)}
              />

              <div className="flex min-w-0 flex-col justify-start pt-5">
                <div
                  data-testid="daemon-detail-actions"
                  className="flex min-w-0 flex-wrap items-center justify-between gap-3"
                >
                  <Tooltip>
                    <TooltipTrigger
                      render={
                        <button
                          type="button"
                          aria-label={t('backLabel')}
                          data-testid="daemon-back-btn"
                          onClick={backToList}
                          className="glass-pane-card ride-pressable inline-flex size-9 shrink-0 items-center justify-center rounded-xl text-muted-foreground transition-colors hover:text-foreground cursor-pointer outline-none focus-visible:ring-[3px] focus-visible:ring-ring/40"
                        >
                          <ArrowLeft size={16} strokeWidth={1.75} aria-hidden="true" />
                        </button>
                      }
                    />
                    <TooltipContent side="top">{t('backLabel')}</TooltipContent>
                  </Tooltip>

                  <Button
                    variant="cobalt"
                    size="sm"
                    data-testid="daemon-enter-workspace-btn"
                    disabled={!connectionReady || !hasAvailableRoutes}
                    title={
                      connectionReady && !hasAvailableRoutes
                        ? t('enterServerNoRoutes')
                        : undefined
                    }
                    className="h-9 rounded-xl px-4"
                    leadingIcon={<LogIn size={15} />}
                    onClick={onEnterWorkspace}
                  >
                    <span>{t('enterServer')}</span>
                  </Button>
                </div>
              </div>
            </m.section>
          )}
        </AnimatePresence>
        </div>
        </div>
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
