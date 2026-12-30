import { useEffect, useMemo, useRef, useState } from 'react';
import { useLocation, useNavigate } from 'react-router';
import { ArrowLeft, ChevronRight, Plus, Trash2 } from 'lucide-react';
import { AnimatePresence } from 'motion/react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import type {
  ModuleSyncState,
  ModuleView,
  CentralEntry,
  CentralStatusMap,
  HostFailure,
  SyncedUiModule,
} from '../state/hostTypes';
import type { ThemePreference } from '@ride/tokens';
import {
  Button,
  DRILL_SLIDE_VARIANTS,
  EASE_OUT_QUINT,
  GlassSection,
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
import { ModuleDialogs } from '../components/ModuleDialogs';
import { CentralAppSettingsButton } from '../components/CentralAppSettingsButton';
import { CentralConnectDialog } from '../components/CentralConnectDialog';
import type { LocalePreference } from '../i18n';
import { useDesktopWindowChrome } from '../layout/DesktopWindowChrome';
import { useModuleManager } from '../state/useModuleManager';
import type { AppUpdaterController } from '../state/useAppUpdater';
import type { HostBridge } from '../state/hostBridge';
import { useBackHandler } from '../state/backStack';
import { formatFailureSummary } from '../state/hostFailure';
import { safeDecodeUriComponent } from '../state/moduleRoutes';
import { CentralEntriesSection } from './central/CentralEntriesSection';
import {
  CentralExtensionsSection,
  INCOMPATIBLE_MESSAGE_PATTERN,
  findIncompatibleModuleNames,
} from './central/CentralExtensionsSection';
import { AboutView } from './central/AboutView';
import { CandidatesView } from './central/CandidatesView';
import {
  CentralStatusDot,
  CentralStatusStrip,
  computeSyncProgress,
} from './central/CentralStatusStrip';
import { ModuleDetailView } from './central/ModuleDetailView';
import { ResourceMonitorView } from './central/ResourceMonitorView';

export interface CentralScreenProps {
  bridge: HostBridge;
  updater?: AppUpdaterController;
  booting: boolean;
  ready: boolean;
  connectionReady: boolean;
  url: string;
  remoteUrl: string;
  centrals: CentralEntry[];
  centralStatuses?: CentralStatusMap;
  modules: ModuleView[];
  modulesLoaded?: boolean;
  entries: SyncedUiModule[];
  moduleSync: ModuleSyncState;
  error: HostFailure | null;
  theme: ThemePreference;
  locale: LocalePreference;
  onChangeTheme: (theme: ThemePreference) => void;
  onChangeLocale: (locale: LocalePreference) => void;
  onRetryBoot: () => Promise<void>;
  onRetrySync: () => Promise<void>;
  onSwitchCentral: (url: string, secret?: string | null) => Promise<HostFailure | null>;
  onForgetCentral: (url: string) => Promise<void>;
  onRefreshModules: () => Promise<void>;
  onOpenEntry: (moduleId: string) => void;
}

type CentralSubView = 'list' | 'detail' | 'module' | 'candidates' | 'about' | 'resources';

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

function formatEndpoint(rawUrl: string): string {
  if (!rawUrl) return '127.0.0.1';
  return rawUrl.replace(/^https?:\/\//i, '').replace(/\/+$/, '');
}

export function CentralScreen({
  bridge,
  updater,
  booting,
  ready,
  connectionReady,
  url,
  remoteUrl,
  centrals,
  centralStatuses = {},
  modules,
  modulesLoaded = true,
  entries,
  moduleSync,
  error,
  theme,
  locale,
  onChangeTheme,
  onChangeLocale,
  onRetryBoot,
  onRetrySync,
  onSwitchCentral,
  onForgetCentral,
  onRefreshModules,
  onOpenEntry,
}: CentralScreenProps) {
  const { t } = useTranslation();
  const { showToast } = useToast();
  const location = useLocation();
  const navigate = useNavigate();
  const { windowState } = useDesktopWindowChrome();
  const mgr = useModuleManager({
    bridge,
    onRefreshModules,
    versionKey: remoteUrl || url,
  });

  const { subView, activeModuleId } = useMemo(() => {
    const pathname = location.pathname;
    if (pathname.startsWith('/central/modules/')) {
      const rawId = pathname.slice('/central/modules/'.length);
      if (rawId) {
        return {
          subView: 'module' as CentralSubView,
          activeModuleId: safeDecodeUriComponent(rawId),
        };
      }
      return { subView: 'detail' as CentralSubView, activeModuleId: null };
    }
    if (pathname === '/central/about') {
      return { subView: 'about' as CentralSubView, activeModuleId: null };
    }
    if (pathname === '/central/resources') {
      return { subView: 'resources' as CentralSubView, activeModuleId: null };
    }
    if (pathname === '/central/candidates') {
      return { subView: 'candidates' as CentralSubView, activeModuleId: null };
    }
    if (pathname === '/central/detail') {
      return { subView: 'detail' as CentralSubView, activeModuleId: null };
    }
    return { subView: 'list' as CentralSubView, activeModuleId: null };
  }, [location.pathname]);

  const highlightPermission = useMemo(() => {
    if (subView !== 'module') return null;
    return new URLSearchParams(location.search).get('permission')?.trim() || null;
  }, [subView, location.search]);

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
  const aboutReturnPathRef = useRef('/central');
  const resourcesReturnPathRef = useRef('/central');

  const incompatibleModuleNames = useMemo(
    () => findIncompatibleModuleNames(modules, ready, moduleSync),
    [modules, ready, moduleSync],
  );
  const isSyncIncompatible =
    ready &&
    moduleSync.phase === 'error' &&
    INCOMPATIBLE_MESSAGE_PATTERN.test(moduleSync.message);
  const hasIncompatibleModule = incompatibleModuleNames.size > 0 || isSyncIncompatible;

  const syncProgress = useMemo(
    () => computeSyncProgress(moduleSync, t),
    [moduleSync, t],
  );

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
      ? t('centralStatusSyncing')
      : t('centralOfflineShort')
    : connectionReady
      ? t('centralStatusReady')
      : syncProgress
        ? t('centralStatusSyncing')
        : hasIncompatibleModule
          ? t('centralStatusNeedsUpdate')
          : t('centralStatusConnected');

  const showCentralStatusPane =
    !ready ||
    Boolean(syncProgress) ||
    (moduleSync.phase === 'error' && incompatibleModuleNames.size === 0);

  const selectedCentralKey = remoteUrl || '__local__';
  const selectedCentralName = remoteUrl ? formatEndpoint(remoteUrl) : t('centralLocal');

  const centralItems = useMemo(() => {
    const items: Array<{
      key: string;
      url: string;
      name: string;
      isLocal: boolean;
    }> = [
      {
        key: '__local__',
        url: '',
        name: t('centralLocal'),
        isLocal: true,
      },
    ];
    for (const d of centrals) {
      items.push({
        key: d.url,
        url: d.url,
        name: formatEndpoint(d.url),
        isLocal: false,
      });
    }
    return items;
  }, [centrals, t]);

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
    navigate('/central/detail');
  };

  const backToList = () => {
    setDrillDirection(-1);
    navigate('/central');
  };

  const openModule = (moduleId: string, permission?: string) => {
    const query = permission ? `?permission=${encodeURIComponent(permission)}` : '';
    const target = `/central/modules/${encodeURIComponent(moduleId)}${query}`;
    if (location.pathname + location.search === target) return;
    setDrillDirection(1);
    navigate(target, { state: { fromModule: subView === 'module' } });
  };

  const backFromModule = () => {
    setDrillDirection(-1);
    if ((location.state as { fromModule?: boolean } | null)?.fromModule) navigate(-1);
    else navigate('/central/detail');
  };

  const activeModule = useMemo(
    () => (activeModuleId ? (modules.find((b) => b.id === activeModuleId) ?? null) : null),
    [activeModuleId, modules],
  );
  const missingActiveModule = subView === 'module' && modulesLoaded && !activeModule;
  const effectiveDrillDirection = missingActiveModule ? -1 : drillDirection;

  useEffect(() => {
    if (missingActiveModule) {
      setDrillDirection(-1);
      navigate('/central/detail', { replace: true });
    }
  }, [missingActiveModule, navigate]);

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

  const openCandidates = () => {
    setDrillDirection(1);
    navigate('/central/candidates');
  };

  const backFromCandidates = () => {
    setDrillDirection(-1);
    navigate('/central/detail');
  };

  useBackHandler(
    () => {
      backFromModule();
      return true;
    },
    subView === 'module',
  );

  const openAbout = () => {
    if (location.pathname !== '/central/about') {
      aboutReturnPathRef.current = location.pathname;
    }
    setDrillDirection(1);
    navigate('/central/about');
  };

  const backFromAbout = () => {
    setDrillDirection(-1);
    navigate(aboutReturnPathRef.current || '/central');
  };

  const openResources = () => {
    if (location.pathname !== '/central/resources') {
      resourcesReturnPathRef.current = location.pathname;
    }
    setDrillDirection(1);
    navigate('/central/resources');
  };

  const backFromResources = () => {
    setDrillDirection(-1);
    navigate(resourcesReturnPathRef.current || '/central');
  };

  useBackHandler(
    () => {
      backFromAbout();
      return true;
    },
    subView === 'about',
  );

  useBackHandler(
    () => {
      backFromResources();
      return true;
    },
    subView === 'resources',
  );

  useBackHandler(
    () => {
      backFromCandidates();
      return true;
    },
    subView === 'candidates',
  );

  const handleSelectCentral = async (targetUrl: string) => {
    if (switchingUrl !== null) return;
    setAddOpen(false);
    if (targetUrl === remoteUrl) {
      openDetail();
      return;
    }
    setSwitchingUrl(targetUrl);
    try {
      const err = await onSwitchCentral(targetUrl, null);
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
      const err = await onSwitchCentral(trimmed, addSecret || null);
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
      await onForgetCentral(target);
      await onSwitchCentral('', null);
      backToList();
    });
  };

  return (
    <div
      data-testid="central-screen"
      data-fullscreen={windowState.fullscreen ? 'true' : 'false'}
      className="relative z-10 flex h-full w-full flex-col overflow-hidden text-foreground"
    >
      <SafeArea
        top
        right={false}
        bottom={false}
        left={false}
        minimum={{ top: 'var(--ride-window-chrome-top, 0px)' }}
        className="shrink-0"
      />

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
        <AnimatePresence mode="popLayout" initial={false} custom={effectiveDrillDirection}>
          {subView === 'list' ? (
            <m.section
              key="list"
              data-testid="central-list-view"
              custom={effectiveDrillDirection}
              variants={DRILL_SLIDE_VARIANTS}
              initial="initial"
              animate="animate"
              exit="exit"
              className="mx-auto grid w-full max-w-[460px] flex-1 grid-cols-[minmax(0,1fr)] grid-rows-[1fr_auto_1fr] px-6 pt-12 pb-20 sm:pt-14"
            >
              <div className="flex min-w-0 flex-col items-center justify-end pb-5">
                <h1
                  data-testid="central-list-title"
                  className="text-center text-[22px] font-medium tracking-tight text-foreground"
                >
                  {t('centralConnectionsTitle')}
                </h1>
              </div>

              <GlassSection
                variant="card"
                as="div"
                role="region"
                aria-label={t('centralConnectionsTitle')}
                data-testid="central-server-card"
              >
                <div data-testid="central-add-item" className="flex flex-col">
                  <button
                    type="button"
                    data-testid="central-add-connection-btn"
                    aria-expanded={addOpen}
                    disabled={switchingUrl !== null}
                    onClick={toggleAddForm}
                    className="ride-pressable-row group flex min-h-[58px] w-full items-center gap-3 px-4 py-2.5 text-left outline-none cursor-pointer focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring/50"
                  >
                    <span className="inline-flex size-4 shrink-0 items-center justify-center text-muted-foreground">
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
                      {t('centralAddConnection')}
                    </span>
                    <ChevronRight
                      size={15}
                      aria-hidden="true"
                      className={cn(
                        'shrink-0 text-muted-foreground transition-transform duration-200 ease-out motion-reduce:transition-none',
                        addOpen && 'rotate-90 text-foreground',
                      )}
                    />
                  </button>

                  <AnimatePresence initial={false}>
                    {addOpen && (
                      <m.div
                        key="central-add-form"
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
                          data-testid="central-add-form"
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
                          <div className="flex flex-col gap-2.5 border-t border-glass-lead-line-subtle bg-glass-inset px-4 py-3.5">
                            <TextField
                              ref={addUrlInputRef}
                              label="URL"
                              placeholder="https://ride.example.com"
                              data-testid="central-add-url-input"
                              aria-invalid={addFailure ? true : undefined}
                              containerClassName={cn(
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
                                  key="central-add-error"
                                  data-testid="central-add-error"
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
                              label={t('centralSecretHint')}
                              type="password"
                              data-testid="central-add-secret-input"
                              value={addSecret}
                              disabled={addBusy}
                              onChange={(e) => setAddSecret(e.target.value)}
                            />
                            <div className="mt-0.5 flex items-center justify-end gap-2">
                              <Button
                                type="button"
                                variant="tonal"
                                size="sm"
                                disabled={addBusy}
                                data-testid="central-add-cancel-btn"
                                onClick={() => setAddOpen(false)}
                              >
                                {t('cancel')}
                              </Button>
                              <Button
                                type="submit"
                                variant="cobalt"
                                size="sm"
                                disabled={addBusy || !addUrl.trim()}
                                data-testid="central-add-submit-btn"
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

                {centralItems.map((item) => {
                  const isSelected = item.url === remoteUrl;
                  const isSwitching = switchingUrl === item.url;
                  const canForget = !item.isLocal && !isSelected;
                  const presence = item.isLocal
                    ? (centralStatuses['__local__'] ?? 'online')
                    : centralStatuses[item.url];
                  let rowDotTone: 'green' | 'amber' | 'amber-pulse' | 'slate' = 'slate';
                  let rowStatusLabel: string | null = null;
                  if (isSelected) {
                    rowDotTone = activeDotTone;
                    rowStatusLabel = activeStatusShort;
                  } else if (presence === 'online') {
                    rowDotTone = 'green';
                    rowStatusLabel = t('centralStatusOnline');
                  } else if (presence === 'auth_required') {
                    rowDotTone = 'amber';
                    rowStatusLabel = t('centralStatusAuthRequired');
                  } else if (presence === 'checking') {
                    rowDotTone = 'amber-pulse';
                    rowStatusLabel = t('centralStatusChecking');
                  } else if (presence === 'offline') {
                    rowDotTone = 'slate';
                    rowStatusLabel = t('centralOfflineShort');
                  }

                  return (
                    <div
                      key={item.key}
                      className={cn(
                        'ride-pressable-row group relative flex min-h-[58px] items-center',
                        canForget && 'pr-4',
                      )}
                    >
                      <button
                        type="button"
                        data-testid={`central-item-${item.key}`}
                        disabled={switchingUrl !== null}
                        onClick={() => void handleSelectCentral(item.url)}
                        className={cn(
                          'flex min-h-[58px] min-w-0 flex-1 items-center gap-3 py-2.5 text-left outline-none cursor-pointer focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring/50',
                          canForget ? 'pl-4' : 'px-4',
                        )}
                      >
                        <span className="inline-flex size-4 shrink-0 items-center justify-center">
                          {isSwitching ? (
                            <ProgressRing size={13} className="text-primary" />
                          ) : (
                            <CentralStatusDot tone={rowDotTone} />
                          )}
                        </span>

                        <div className="min-w-0 flex-1">
                          <div className="truncate text-[14px] font-medium text-foreground">
                            {item.name}
                          </div>
                        </div>

                        {rowStatusLabel && (
                          <span className="shrink-0 text-[12px] text-muted-foreground">
                            {rowStatusLabel}
                          </span>
                        )}

                        <ChevronRight
                          size={15}
                          aria-hidden="true"
                          className="shrink-0 text-muted-foreground transition-transform duration-150 ease-out motion-reduce:transition-none"
                        />
                      </button>

                      {canForget && (
                        <div
                          data-testid={`central-item-trash-wrap-${item.key}`}
                          className="ml-0 flex w-0 shrink-0 items-center justify-end overflow-hidden py-[6px] -my-[6px] opacity-0 pointer-events-none transition-[width,margin-left,opacity] duration-[160ms] ease-out motion-reduce:transition-none group-hover:ml-1.5 group-hover:w-8 group-hover:opacity-100 group-hover:pointer-events-auto group-focus-within:ml-1.5 group-focus-within:w-8 group-focus-within:opacity-100 group-focus-within:pointer-events-auto"
                        >
                          <IconButton
                            variant="destructive"
                            size="xs"
                            label={t('delete')}
                            data-testid={`central-forget-item-${item.key}`}
                            disabled={switchingUrl !== null}
                            onClick={(e) => {
                              e.stopPropagation();
                              void onForgetCentral(item.url);
                            }}
                            className="shrink-0"
                          >
                            <Trash2 size={13} />
                          </IconButton>
                        </div>
                      )}
                    </div>
                  );
                })}
              </GlassSection>

              <div className="flex flex-col items-center justify-start pt-4" />
            </m.section>
          ) : subView === 'about' ? (
            <AboutView
              key="about"
              bridge={bridge}
              updater={updater}
              drillDirection={effectiveDrillDirection}
              onBack={backFromAbout}
            />
          ) : subView === 'resources' ? (
            <ResourceMonitorView
              key="resources"
              bridge={bridge}
              drillDirection={effectiveDrillDirection}
              centrals={centrals}
              centralStatuses={centralStatuses}
              activeRemoteUrl={remoteUrl}
              onBack={backFromResources}
            />
          ) : subView === 'candidates' ? (
            <CandidatesView
              key="candidates"
              bridge={bridge}
              drillDirection={effectiveDrillDirection}
              installedModules={modules}
              onBack={backFromCandidates}
              onRefreshModules={onRefreshModules}
            />
          ) : subView === 'module' && activeModule ? (
            <ModuleDetailView
              key={`module-${activeModule.id}`}
              module={activeModule}
              allModules={modules}
              drillDirection={effectiveDrillDirection}
              incompatibleModules={incompatibleModuleNames}
              canRemove={Boolean(bridge.moduleRemove)}
              actionBusy={actionBusy}
              highlightPermission={highlightPermission}
              manager={mgr}
              onSelectModule={openModule}
              onBack={backFromModule}
            />
          ) : (
            <m.section
              key="detail"
              data-testid="central-detail-view"
              custom={effectiveDrillDirection}
              variants={DRILL_SLIDE_VARIANTS}
              initial="initial"
              animate="animate"
              exit="exit"
              className="mx-auto grid w-full max-w-[620px] flex-1 grid-cols-[minmax(0,1fr)] grid-rows-[1fr_auto_1fr] px-5 pt-12 pb-20 sm:px-8 sm:pt-14"
            >
              <div className="flex min-w-0 flex-col justify-end gap-5 pb-6">
                <header
                  data-testid="central-header"
                  className="flex min-w-0 items-center gap-3 px-1"
                >
                  <Tooltip>
                    <TooltipTrigger
                      render={
                        <IconButton
                          variant="tonal"
                          size="default"
                          label={t('backLabel')}
                          title=""
                          data-testid="central-back-btn"
                          onClick={backToList}
                        >
                          <ArrowLeft size={16} strokeWidth={1.75} aria-hidden="true" />
                        </IconButton>
                      }
                    />
                    <TooltipContent side="top">{t('backLabel')}</TooltipContent>
                  </Tooltip>

                  <div className="min-w-0 flex-1">
                    <h1 className="m-0 truncate text-[22px] leading-snug font-medium tracking-tight text-foreground sm:text-[24px]">
                      {selectedCentralName}
                    </h1>
                    {mgr.centralVersion && (
                      <div
                        data-testid="central-endpoint-meta"
                        title={t('centralVersionLabel', { version: mgr.centralVersion })}
                        className="mt-0.5 truncate font-mono text-[12px] text-muted-foreground tabular-nums select-text"
                      >
                        {t('centralVersionLabel', { version: mgr.centralVersion })}
                      </div>
                    )}
                    {mgr.versionMismatch && mgr.centralVersion && mgr.peerVersion && (
                      <p
                        data-testid="central-version-mismatch"
                        className="mt-1.5 text-xs text-amber-600 dark:text-amber-400 select-text"
                      >
                        {t('centralVersionMismatch', {
                          central: mgr.centralVersion,
                          peer: mgr.peerVersion,
                        })}
                      </p>
                    )}
                  </div>
                </header>

                <AnimatePresence initial={false}>
                  {showCentralStatusPane && (
                    <m.div
                      key="central-status-pane"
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
                      <CentralStatusStrip
                        booting={booting}
                        ready={ready}
                        url={url}
                        remoteUrl={remoteUrl}
                        error={error}
                        moduleSync={moduleSync}
                        syncProgress={syncProgress}
                        actionBusy={actionBusy}
                        selectedCentralKey={selectedCentralKey}
                        onRetryBoot={() => runAction(onRetryBoot)}
                        onRetrySync={() => runAction(onRetrySync)}
                        onSwitchToLocal={() =>
                          runAction(async () => {
                            await onSwitchCentral('', null);
                          })
                        }
                      />
                    </m.div>
                  )}
                </AnimatePresence>
              </div>

              <div className="flex min-w-0 flex-col gap-5">
                <CentralEntriesSection
                  connectionReady={connectionReady}
                  entries={entries}
                  onOpenEntry={onOpenEntry}
                />

                <CentralExtensionsSection
                  ready={ready}
                  modules={modules}
                  moduleSync={moduleSync}
                  canRemove={Boolean(bridge.moduleRemove)}
                  actionBusy={actionBusy}
                  manager={mgr}
                  onSelectModule={openModule}
                  onOpenCandidates={bridge.candidateList ? openCandidates : undefined}
                  onRetrySync={() => runAction(onRetrySync)}
                />
              </div>

              <div className="flex flex-col items-stretch justify-start pt-5">
                {remoteUrl !== '' && (
                  <Button
                    variant="destructive"
                    size="lg"
                    data-testid="central-forget-btn"
                    disabled={actionBusy}
                    className="w-full"
                    leadingIcon={<Trash2 size={14} />}
                    onClick={() => void handleForgetActive()}
                  >
                    {t('centralForget')}
                  </Button>
                )}
              </div>
            </m.section>
          )}
        </AnimatePresence>
        </div>
        </div>
      </main>

      {subView !== 'candidates' && subView !== 'about' && subView !== 'resources' && (
        <CentralAppSettingsButton
          theme={theme}
          locale={locale}
          availableUpdateVersion={updater?.availableVersion}
          onChangeTheme={onChangeTheme}
          onChangeLocale={onChangeLocale}
          onOpenResources={bridge.subscribeResourceStats ? openResources : undefined}
          onOpenAbout={openAbout}
        />
      )}

      <CentralConnectDialog
        open={connectDialogOpen}
        initialUrl={connectDialogUrl}
        initialFailure={connectDialogFailure}
        onOpenChange={setConnectDialogOpen}
        onConnect={async (target, secret) => {
          const err = await onSwitchCentral(target, secret);
          if (!err) {
            openDetail();
          }
          return err;
        }}
      />

      <ModuleDialogs manager={mgr} />
    </div>
  );
}
