import { useEffect, useRef, useState } from 'react';
import { AlertCircle, ChevronRight, Package, Plus, RefreshCw } from 'lucide-react';
import { AnimatePresence } from 'motion/react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import {
  Button,
  Dialog,
  IconButton,
  ProgressRing,
  SPRING_DISCLOSURE,
  SPRING_SNAP,
  TextField,
  cn,
} from '@ride/ui';
import type { BundleSyncState, BundleView } from '@ride/sdk';
import {
  BundleExpandedDetails,
  BundleModuleSwitchList,
  getBundleStatus,
} from '../../components/BundleManagement';
import {
  bundleApprovedPermissions,
  hasPendingModules,
  type BundleManagerState,
} from '../../modules/settings/useBundleManager';
import { useBackHandler } from '../../state/backStack';

export const INCOMPATIBLE_MESSAGE_PATTERN =
  /abi|mismatch|version|incompatib|protocol|state format|outdated/i;

export function findIncompatibleBundleNames(
  bundles: BundleView[],
  ready: boolean,
  bundleSync: BundleSyncState,
): Set<string> {
  const incompatible = new Set<string>();
  for (const bundle of bundles) {
    if (bundle.last_error && INCOMPATIBLE_MESSAGE_PATTERN.test(bundle.last_error)) {
      incompatible.add(bundle.name);
    }
  }
  if (!ready || bundleSync.phase !== 'error' || !INCOMPATIBLE_MESSAGE_PATTERN.test(bundleSync.message)) {
    return incompatible;
  }
  const msg = bundleSync.message.toLowerCase();
  let matchedByName = false;
  for (const bundle of bundles) {
    if (
      msg.includes(bundle.name.toLowerCase()) ||
      bundle.modules.some((m) => msg.includes(m.toLowerCase()))
    ) {
      incompatible.add(bundle.name);
      matchedByName = true;
    }
  }
  if (!matchedByName) {
    for (const bundle of bundles) {
      if (bundle.enabled && bundle.modules.length > 0) {
        incompatible.add(bundle.name);
      }
    }
  }
  return incompatible;
}

export function DaemonExtensionsSection({
  ready,
  bundles,
  bundleSync,
  canUpgrade,
  canRemove,
  actionBusy,
  manager,
  onRefreshBundles,
  onRetrySync,
}: {
  ready: boolean;
  bundles: BundleView[];
  bundleSync: BundleSyncState;
  canUpgrade: boolean;
  canRemove: boolean;
  actionBusy: boolean;
  manager: BundleManagerState;
  onRefreshBundles: () => Promise<void>;
  onRetrySync: () => Promise<void>;
}) {
  const { t } = useTranslation();
  const [expandedBundles, setExpandedBundles] = useState<Record<string, boolean>>({});
  const [incompatibleBundleName, setIncompatibleBundleName] = useState<string | null>(null);
  const [incompatibleDetailsOpen, setIncompatibleDetailsOpen] = useState(false);
  const [installOpen, setInstallOpen] = useState(false);
  const installInputRef = useRef<HTMLInputElement | null>(null);
  const installBusy = manager.busyName === '__install__';
  const installEmpty = !manager.specInput.trim();

  useEffect(() => {
    if (!installOpen) return;
    const frame = requestAnimationFrame(() =>
      installInputRef.current?.focus({ preventScroll: true }),
    );
    return () => cancelAnimationFrame(frame);
  }, [installOpen]);

  const openInstallDialog = () => {
    manager.setInstallError('');
    setInstallOpen(true);
  };

  const submitInstall = async () => {
    if (installBusy || installEmpty) return;
    if (await manager.handleInstallUrl()) {
      setInstallOpen(false);
    }
  };

  const pickInstallArchive = async () => {
    if (installBusy) return;
    if (await manager.handlePickArchive()) {
      setInstallOpen(false);
    }
  };

  const syncErrorMessage = bundleSync.phase === 'error' ? bundleSync.message : '';
  const incompatibleBundles = findIncompatibleBundleNames(bundles, ready, bundleSync);
  const incompatibleBundle = incompatibleBundleName
    ? (bundles.find(
        (b) => b.name === incompatibleBundleName && incompatibleBundles.has(b.name),
      ) ?? null)
    : null;
  const incompatibleDetailText = incompatibleBundle
    ? incompatibleBundle.last_error || syncErrorMessage
    : '';
  const isIncompatibleBusy = incompatibleBundle
    ? manager.busyName === incompatibleBundle.name
    : false;

  const toggleBundleRow = (name: string) => {
    setExpandedBundles((prev) => ({ ...prev, [name]: !prev[name] }));
  };

  const openIncompatibleDialog = (bundleName: string) => {
    setIncompatibleDetailsOpen(false);
    setIncompatibleBundleName(bundleName);
  };

  const closeIncompatibleDialog = () => {
    setIncompatibleBundleName(null);
    setIncompatibleDetailsOpen(false);
  };

  useBackHandler(
    () => {
      if (!installBusy) {
        setInstallOpen(false);
      }
      return true;
    },
    installOpen,
  );

  useBackHandler(
    () => {
      closeIncompatibleDialog();
      return true;
    },
    incompatibleBundle !== null,
  );

  return (
    <>
      <section
        aria-label={t('bundlesTitle')}
        data-testid="daemon-extensions-card"
        className="glass-pane-card min-w-0 divide-y divide-glass-lead-line-subtle overflow-hidden rounded-2xl"
      >
        <div
          data-testid="daemon-extensions-header"
          className="flex min-w-0 flex-wrap items-center justify-between gap-2 px-4 py-3"
        >
          <div className="flex min-w-0 items-baseline gap-2">
            <h2 className="m-0 text-sm font-medium text-foreground">{t('bundlesTitle')}</h2>
            {ready && (
              <span className="font-mono text-xs text-muted-foreground tabular-nums">
                {bundles.length}
              </span>
            )}
          </div>
          {ready && (
            <div className="flex shrink-0 flex-wrap items-center gap-x-1 gap-y-3">
              <IconButton
                variant="tonal"
                size="sm"
                label={t('bundlesRefresh')}
                data-testid="daemon-bundles-refresh-btn"
                onClick={() => void onRefreshBundles()}
              >
                <RefreshCw size={14} />
              </IconButton>
              <Button
                variant="cobalt"
                size="sm"
                data-testid="daemon-install-toggle-btn"
                onClick={openInstallDialog}
              >
                <Plus size={13} />
                <span>{t('bundleInstallTrigger')}</span>
              </Button>
            </div>
          )}
        </div>

        {!ready ? (
          <div className="px-4 py-6 text-xs text-muted-foreground">
            {t('daemonConnectBundlesHint')}
          </div>
        ) : (
          <>
            {bundles.length === 0 ? (
              <div className="flex flex-col items-center gap-3 px-4 py-7 text-center">
                <span className="text-xs text-muted-foreground">{t('bundlesEmpty')}</span>
                <Button
                  variant="cobalt"
                  size="sm"
                  data-testid="daemon-install-empty-btn"
                  onClick={openInstallDialog}
                >
                  <Plus size={13} />
                  <span>{t('bundleInstallTrigger')}</span>
                </Button>
              </div>
            ) : (
              bundles.map((bundle) => {
                const isExpanded = Boolean(expandedBundles[bundle.name]);
                const isBusy = manager.busyName === bundle.name;
                const isIncompatible = incompatibleBundles.has(bundle.name);
                const status = getBundleStatus(t, bundle, isIncompatible);

                return (
                  <div
                    key={bundle.name}
                    data-testid={`daemon-bundle-row-${bundle.name}`}
                    className="flex flex-col"
                  >
                    <div className="ride-pressable-row relative flex min-h-[52px] min-w-0 flex-wrap items-center justify-between gap-x-3 gap-y-2 px-4 py-2.5">
                      <button
                        type="button"
                        data-testid={`daemon-bundle-toggle-${bundle.name}`}
                        aria-expanded={isExpanded}
                        onClick={() => toggleBundleRow(bundle.name)}
                        className="flex min-w-0 flex-1 items-center gap-2.5 text-left outline-none cursor-pointer after:absolute after:inset-0 after:content-[''] focus-visible:outline-none focus-visible:after:ring-2 focus-visible:after:ring-inset focus-visible:after:ring-ring"
                      >
                        <m.span
                          aria-hidden="true"
                          animate={{ rotate: isExpanded ? 90 : 0 }}
                          transition={SPRING_SNAP}
                          className="inline-flex shrink-0 text-muted-foreground"
                        >
                          <ChevronRight size={14} />
                        </m.span>
                        <Package size={15} className="shrink-0 text-muted-foreground" />
                        <span className="min-w-0 truncate text-sm font-medium text-foreground">
                          {bundle.name}
                        </span>
                        <span className="shrink-0 font-mono text-xs text-muted-foreground tabular-nums">
                          {bundle.version}
                          {bundle.modules.length > 0
                            ? ` · ${t('bundleModuleCountSummary', { count: bundle.modules.length })}`
                            : ''}
                        </span>
                      </button>

                      <div className="pointer-events-none relative z-10 flex min-w-0 max-w-full flex-wrap items-center justify-end gap-x-2 gap-y-3">
                        {isIncompatible ? (
                          <button
                            type="button"
                            data-testid={`bundle-incompatible-btn-${bundle.name}`}
                            aria-label={t('bundleIncompatibleActionLabel', { name: bundle.name })}
                            onClick={() => openIncompatibleDialog(bundle.name)}
                            className="pointer-events-auto ride-pressable inline-flex items-center gap-1.5 rounded-md px-2 py-1 text-xs font-medium text-amber-600 dark:text-amber-400 cursor-pointer outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
                          >
                            <span
                              aria-hidden="true"
                              className={cn('size-1.5 rounded-full', status.dotClass)}
                            />
                            <span>{status.label}</span>
                          </button>
                        ) : (
                          <span
                            className={cn(
                              'items-center gap-1.5 text-xs',
                              status.hasError
                                ? 'inline-flex font-medium text-destructive'
                                : 'hidden text-muted-foreground sm:inline-flex',
                            )}
                          >
                            <span
                              aria-hidden="true"
                              className={cn('size-1.5 rounded-full', status.dotClass)}
                            />
                            <span>{status.label}</span>
                          </span>
                        )}
                        {hasPendingModules(bundle.pending_modules) && (
                          <Button
                            variant="cobalt"
                            size="sm"
                            className="pointer-events-auto"
                            onClick={() => manager.setApprovalBundle(bundle)}
                          >
                            {t('bundleApprove')}
                          </Button>
                        )}
                        {isIncompatible && !bundle.enabled && bundle.modules.length === 0 ? (
                          canRemove && (
                            <Button
                              variant="destructive"
                              size="sm"
                              disabled={isBusy}
                              data-testid={`bundle-remove-row-btn-${bundle.name}`}
                              className="pointer-events-auto"
                              onClick={() => manager.setRemoveTarget(bundle)}
                            >
                              {t('bundleRemove')}
                            </Button>
                          )
                        ) : (
                          <Button
                            variant="tonal"
                            size="sm"
                            disabled={isBusy}
                            className="pointer-events-auto text-muted-foreground"
                            onClick={() => void manager.handleToggle(bundle)}
                          >
                            {bundle.enabled ? t('bundleDisable') : t('bundleEnable')}
                          </Button>
                        )}
                      </div>
                    </div>

                    <AnimatePresence initial={false}>
                      {isExpanded && (
                        <m.div
                          data-testid={`daemon-bundle-details-${bundle.name}`}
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
                          <div className="flex flex-col gap-4 border-t border-glass-lead-line-subtle bg-glass-inset px-4 py-3.5 text-xs">
                            {bundle.last_error && (
                              <div className="text-destructive select-text">{bundle.last_error}</div>
                            )}
                            <BundleExpandedDetails
                              permissions={bundleApprovedPermissions(bundle)}
                              modules={[]}
                            />
                            <BundleModuleSwitchList bundle={bundle} manager={manager} />
                            {((canUpgrade && !isIncompatible) || canRemove) && (
                              <div className="flex min-w-0 flex-wrap items-center justify-between gap-x-2 gap-y-3 pt-0.5">
                                <div className="flex min-w-0 flex-wrap items-center gap-x-1 gap-y-3">
                                  {canUpgrade && !isIncompatible && (
                                    <Button
                                      variant="tonal"
                                      size="sm"
                                      disabled={isBusy}
                                      className="text-muted-foreground"
                                      onClick={() => void manager.handleUpgrade(bundle)}
                                    >
                                      {t('bundleUpgrade')}
                                    </Button>
                                  )}
                                  {Boolean(
                                    bundle.source &&
                                    typeof bundle.source === 'object' &&
                                    'last_good_digest' in bundle.source &&
                                    (bundle.source as { last_good_digest?: string | null })
                                      .last_good_digest,
                                  ) && (
                                    <Button
                                      variant="tonal"
                                      size="sm"
                                      disabled={isBusy}
                                      className="text-muted-foreground"
                                      onClick={() => void manager.handleRollback(bundle)}
                                    >
                                      {t('bundleRollback')}
                                    </Button>
                                  )}
                                </div>
                                <div>
                                  {canRemove && (
                                    <Button
                                      variant="destructive"
                                      size="sm"
                                      disabled={isBusy}
                                      onClick={() => manager.setRemoveTarget(bundle)}
                                    >
                                      {t('bundleRemove')}
                                    </Button>
                                  )}
                                </div>
                              </div>
                            )}
                          </div>
                        </m.div>
                      )}
                    </AnimatePresence>
                  </div>
                );
              })
            )}
          </>
        )}
      </section>

      <Dialog
        open={installOpen}
        onOpenChange={(open) => {
          if (!open && installBusy) return;
          setInstallOpen(open);
        }}
        dismissible={!installBusy}
        title={t('bundleInstallTrigger')}
        description={t('bundlesDescription')}
        actions={
          <>
            <Button
              variant="tonal"
              disabled={installBusy}
              data-testid="daemon-bundle-install-cancel-btn"
              onClick={() => setInstallOpen(false)}
            >
              {t('cancel')}
            </Button>
            <Button
              variant="default"
              size="default"
              disabled={installEmpty || installBusy}
              data-testid="bundle-install-url-btn"
              leadingIcon={installBusy ? <ProgressRing size={14} /> : undefined}
              onClick={() => void submitInstall()}
            >
              {t('bundleInstallAction')}
            </Button>
          </>
        }
      >
        <div
          data-testid="daemon-bundle-install-dialog"
          className="flex w-full min-w-0 flex-col gap-3"
        >
          <TextField
            ref={installInputRef}
            label={t('bundleInstallSpecLabel')}
            placeholder={t('bundleInstallSpecHint')}
            data-testid="daemon-bundle-install-input"
            value={manager.specInput}
            disabled={installBusy}
            errorText={manager.installError || undefined}
            containerClassName="w-full min-w-0"
            onChange={(e) => {
              manager.setSpecInput(e.target.value);
              if (manager.installError) manager.setInstallError('');
            }}
            onKeyDown={(e) => {
              if (e.key === 'Enter') void submitInstall();
            }}
          />
          <Button
            variant="tonal"
            disabled={installBusy}
            data-testid="daemon-bundle-install-archive-btn"
            className="w-full"
            onClick={() => void pickInstallArchive()}
          >
            {t('bundleChooseLocalArchive')}
          </Button>
        </div>
      </Dialog>

      <Dialog
        open={incompatibleBundle !== null}
        onOpenChange={(open) => {
          if (!open) closeIncompatibleDialog();
        }}
        icon={<AlertCircle size={22} className="text-amber-600 dark:text-amber-400" />}
        title={
          incompatibleBundle
            ? t('bundleIncompatibleDialogTitle', { name: incompatibleBundle.name })
            : ''
        }
        description={
          incompatibleBundle
            ? t('bundleIncompatibleTitle', { name: incompatibleBundle.name })
            : undefined
        }
        actions={
          incompatibleBundle ? (
            <>
              <Button variant="tonal" onClick={closeIncompatibleDialog}>
                {t('close')}
              </Button>
              <Button
                variant="tonal"
                disabled={isIncompatibleBusy || actionBusy}
                onClick={() => void onRetrySync()}
              >
                {t('retrySync')}
              </Button>
              {canRemove && (
                <Button
                  variant="destructive"
                  size="sm"
                  data-testid="daemon-remove-incompatible-bundle-btn"
                  disabled={isIncompatibleBusy || actionBusy}
                  onClick={() => {
                    closeIncompatibleDialog();
                    manager.setRemoveTarget(incompatibleBundle);
                  }}
                >
                  {t('bundleRemove')}
                </Button>
              )}
              {canUpgrade && (
                <Button
                  variant="default"
                  size="default"
                  data-testid="daemon-upgrade-bundle-btn"
                  disabled={isIncompatibleBusy || actionBusy}
                  onClick={() => void manager.handleUpgrade(incompatibleBundle)}
                >
                  {t('bundleUpgradeNamed', { name: incompatibleBundle.name })}
                </Button>
              )}
            </>
          ) : undefined
        }
      >
        {incompatibleBundle && (
          <div data-testid="bundle-incompatible-dialog" className="flex flex-col gap-2.5">
            <div className="flex items-center justify-between rounded-xl bg-glass-inset px-3 py-2 text-xs">
              <span className="font-medium text-foreground">{incompatibleBundle.name}</span>
              <span className="font-mono text-muted-foreground tabular-nums">
                {incompatibleBundle.version}
              </span>
            </div>

            {incompatibleDetailText && (
              <div className="flex flex-col">
                <button
                  type="button"
                  data-testid="daemon-details-toggle"
                  aria-expanded={incompatibleDetailsOpen}
                  onClick={() => setIncompatibleDetailsOpen((prev) => !prev)}
                  className="ride-pressable inline-flex w-fit items-center gap-1.5 rounded-md py-1 text-xs font-medium text-muted-foreground cursor-pointer outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
                >
                  <ChevronRight
                    size={13}
                    aria-hidden="true"
                    className={cn(
                      'transition-transform duration-150',
                      incompatibleDetailsOpen && 'rotate-90',
                    )}
                  />
                  <span>{t('technicalDetails')}</span>
                </button>

                <AnimatePresence initial={false}>
                  {incompatibleDetailsOpen && (
                    <m.div
                      key="incompatible-detail"
                      data-testid="daemon-sync-detail"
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
                      <pre className="mt-1.5 mb-0 max-h-36 overflow-auto rounded-xl bg-glass-inset p-3 font-mono text-[11px] leading-relaxed whitespace-pre-wrap break-words text-foreground/85">
                        {incompatibleDetailText}
                      </pre>
                    </m.div>
                  )}
                </AnimatePresence>
              </div>
            )}
          </div>
        )}
      </Dialog>
    </>
  );
}
