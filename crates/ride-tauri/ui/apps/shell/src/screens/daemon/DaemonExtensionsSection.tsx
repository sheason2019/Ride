import { type RefObject, useEffect, useState } from 'react';
import { ChevronRight, Package, Plus, RefreshCw } from 'lucide-react';
import { AnimatePresence } from 'motion/react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import {
  Button,
  IconButton,
  SPRING_DISCLOSURE,
  SPRING_SNAP,
  TextField,
  cn,
} from '@ride/ui';
import type { BundleSyncState, BundleView } from '@ride/sdk';
import {
  describeBundlePermission,
  type BundleManagerState,
} from '../../modules/settings/useBundleManager';
import { StatusMosaicPane } from './StatusMosaicPane';

const INCOMPATIBLE_PATTERN = /abi|mismatch|version|incompatib|protocol/i;

export function findIncompatibleBundleNames(
  bundles: BundleView[],
  ready: boolean,
  bundleSync: BundleSyncState,
): Set<string> {
  const incompatible = new Set<string>();
  for (const bundle of bundles) {
    if (bundle.last_error && INCOMPATIBLE_PATTERN.test(bundle.last_error)) {
      incompatible.add(bundle.name);
    }
  }
  if (!ready || bundleSync.phase !== 'error' || !INCOMPATIBLE_PATTERN.test(bundleSync.message)) {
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
  installOpen,
  onToggleInstallOpen,
  installInputRef,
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
  installOpen: boolean;
  onToggleInstallOpen: () => void;
  installInputRef: RefObject<HTMLInputElement | null>;
  manager: BundleManagerState;
  onRefreshBundles: () => Promise<void>;
  onRetrySync: () => Promise<void>;
}) {
  const { t } = useTranslation();
  const [expandedBundles, setExpandedBundles] = useState<Record<string, boolean>>({});
  const [incompatibleDetailsOpen, setIncompatibleDetailsOpen] = useState(false);

  const syncErrorMessage = bundleSync.phase === 'error' ? bundleSync.message : '';
  const incompatibleBundles = findIncompatibleBundleNames(bundles, ready, bundleSync);

  useEffect(() => {
    setIncompatibleDetailsOpen(false);
  }, [bundleSync.phase, syncErrorMessage]);

  const toggleBundleRow = (name: string) => {
    setExpandedBundles((prev) => ({ ...prev, [name]: !prev[name] }));
  };

  return (
    <section aria-label={t('bundlesTitle')} className="flex flex-col">
      <div className="flex items-center justify-between gap-2 pb-2.5">
        <div className="flex items-baseline gap-2">
          <h2 className="m-0 text-sm font-medium text-foreground">{t('bundlesTitle')}</h2>
          {ready && (
            <span className="font-mono text-xs text-muted-foreground tabular-nums">
              {bundles.length}
            </span>
          )}
        </div>
        {ready && (
          <div className="flex items-center gap-1">
            <IconButton
              label={t('bundlesRefresh')}
              onClick={() => void onRefreshBundles()}
              className="size-8 rounded-lg"
            >
              <RefreshCw size={14} />
            </IconButton>
            <Button
              variant="outline"
              size="xs"
              data-testid="daemon-install-toggle-btn"
              className="h-8 rounded-lg px-2.5 text-xs"
              onClick={onToggleInstallOpen}
            >
              <Plus size={13} />
              <span>{t('bundleInstallTrigger')}</span>
            </Button>
          </div>
        )}
      </div>

      {!ready ? (
        <div className="glass-pane-card rounded-2xl px-4 py-6 text-xs text-muted-foreground">
          {t('daemonConnectBundlesHint')}
        </div>
      ) : (
        <>
          <AnimatePresence initial={false}>
            {installOpen && (
              <m.div
                data-testid="daemon-install-bar"
                initial={{ opacity: 0, y: -6 }}
                animate={{ opacity: 1, y: 0, transition: SPRING_DISCLOSURE.enter }}
                exit={{ opacity: 0, y: -4, transition: SPRING_DISCLOSURE.exit }}
                className="glass-pane-cobalt mb-3 flex flex-wrap items-center gap-2 rounded-2xl p-2.5"
              >
                <TextField
                  ref={installInputRef}
                  placeholder={t('bundleInstallSpecHint')}
                  aria-label={t('bundleInstallSpecLabel')}
                  value={manager.specInput}
                  onChange={(e) => manager.setSpecInput(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' && manager.specInput.trim()) {
                      void manager.handleInstallUrl();
                    }
                  }}
                  containerClassName="min-w-[200px] flex-1"
                />
                <Button
                  variant="filled"
                  size="sm"
                  disabled={!manager.specInput.trim() || manager.busyName === '__install__'}
                  data-testid="bundle-install-url-btn"
                  className="h-9 rounded-lg"
                  onClick={() => void manager.handleInstallUrl()}
                >
                  {t('bundleInstallAction')}
                </Button>
                <Button
                  variant="outline"
                  size="sm"
                  disabled={manager.busyName === '__install__'}
                  className="h-9 rounded-lg"
                  onClick={() => void manager.handlePickZip()}
                >
                  {t('bundleChooseLocalZip')}
                </Button>
              </m.div>
            )}
          </AnimatePresence>

          {bundles.length === 0 ? (
            <div className="glass-pane-card rounded-2xl py-7 text-center text-xs text-muted-foreground">
              {t('bundlesEmpty')}
            </div>
          ) : (
            <div className="flex flex-col gap-3">
              {bundles.map((bundle) => {
                const isExpanded = Boolean(expandedBundles[bundle.name]);
                const isBusy = manager.busyName === bundle.name;
                const isIncompatible = incompatibleBundles.has(bundle.name);
                const dotColor =
                  isIncompatible || bundle.pending.length > 0 || bundle.last_error
                    ? 'bg-amber-500'
                    : bundle.enabled
                      ? 'bg-emerald-500'
                      : 'bg-slate-400 dark:bg-slate-500';
                const statusLabel = isIncompatible
                  ? t('bundleIncompatible')
                  : bundle.pending.length > 0
                    ? t('bundleApprovalNeeded')
                    : bundle.enabled
                      ? t('bundleRunning')
                      : t('bundleDisabled');

                return (
                  <div
                    key={bundle.name}
                    data-testid={`daemon-bundle-row-${bundle.name}`}
                    className="glass-pane-mosaic overflow-hidden rounded-2xl"
                  >
                    <div className="glass-mosaic-card flex flex-col">
                      <div className="ride-interactive-row flex min-h-[52px] items-center justify-between gap-3 px-4 py-2.5 hover:bg-foreground/[0.03]">
                        <button
                          type="button"
                          aria-expanded={isExpanded}
                          onClick={() => toggleBundleRow(bundle.name)}
                          className="flex min-w-0 flex-1 items-center gap-2.5 text-left outline-none cursor-pointer"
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
                          <span className="truncate text-sm font-medium text-foreground">
                            {bundle.name}
                          </span>
                          <span className="shrink-0 font-mono text-xs text-muted-foreground tabular-nums">
                            {bundle.version}
                            {bundle.modules.length > 0
                              ? ` · ${t('bundleModuleCountSummary', { count: bundle.modules.length })}`
                              : ''}
                          </span>
                        </button>

                        <div className="flex shrink-0 items-center gap-2.5">
                          <span
                            className={cn(
                              'items-center gap-1.5 text-xs',
                              isIncompatible
                                ? 'inline-flex font-medium text-amber-600 dark:text-amber-400'
                                : 'hidden text-muted-foreground sm:inline-flex',
                            )}
                          >
                            <span aria-hidden="true" className={cn('size-1.5 rounded-full', dotColor)} />
                            <span>{statusLabel}</span>
                          </span>
                          {bundle.pending.length > 0 && (
                            <Button
                              variant="outline"
                              size="xs"
                              className="h-7 rounded-lg px-2.5 text-xs"
                              onClick={(e) => {
                                e.stopPropagation();
                                manager.setApprovalBundle(bundle);
                              }}
                            >
                              {t('bundleApprove')}
                            </Button>
                          )}
                          <Button
                            variant="ghost"
                            size="xs"
                            disabled={isBusy}
                            className="h-7 rounded-lg px-2.5 text-xs text-muted-foreground hover:text-foreground"
                            onClick={(e) => {
                              e.stopPropagation();
                              void manager.handleToggle(bundle);
                            }}
                          >
                            {bundle.enabled ? t('bundleDisable') : t('bundleEnable')}
                          </Button>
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
                            <div className="flex flex-col gap-2 border-t border-foreground/[0.06] bg-foreground/[0.02] px-4 py-3 text-xs">
                              {bundle.last_error && (
                                <div className="text-destructive">{bundle.last_error}</div>
                              )}
                              <div className="leading-relaxed">
                                <span className="text-muted-foreground">{`${t('bundlePermissions')}: `}</span>
                                <span className="text-foreground/85">
                                  {bundle.approved.length > 0
                                    ? bundle.approved
                                        .map((perm) => describeBundlePermission(t, perm))
                                        .join(' · ')
                                    : t('bundleNoPermissions')}
                                </span>
                              </div>
                              {bundle.modules.length > 0 && (
                                <div className="leading-relaxed">
                                  <span className="text-muted-foreground">{`${t('bundleModules')}: `}</span>
                                  <span className="font-mono text-[11px] text-muted-foreground">
                                    {bundle.modules.join(', ')}
                                  </span>
                                </div>
                              )}
                              {((canUpgrade && !isIncompatible) || canRemove) && (
                                <div className="mt-0.5 flex items-center justify-between gap-2">
                                  <div>
                                    {canUpgrade && !isIncompatible && (
                                      <Button
                                        variant="ghost"
                                        size="xs"
                                        disabled={isBusy}
                                        className="h-7 rounded-lg px-2 text-xs text-muted-foreground hover:text-foreground"
                                        onClick={() => void manager.handleUpgrade(bundle)}
                                      >
                                        {t('bundleUpgrade')}
                                      </Button>
                                    )}
                                  </div>
                                  <div>
                                    {canRemove && (
                                      <Button
                                        variant="ghost"
                                        size="xs"
                                        disabled={isBusy}
                                        className="h-7 rounded-lg px-2 text-xs text-destructive/80 hover:bg-destructive/10 hover:text-destructive"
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

                    <AnimatePresence initial={false}>
                      {isIncompatible && (
                        <m.div
                          key={`bundle-incompatible-${bundle.name}`}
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
                          <StatusMosaicPane
                            tone="amber"
                            testId={`bundle-incompatible-banner-${bundle.name}`}
                            title={t('bundleIncompatibleTitle', { name: bundle.name })}
                            detailsOpen={incompatibleDetailsOpen}
                            detailTestId="daemon-sync-detail"
                            detailContent={bundle.last_error || syncErrorMessage}
                            actions={
                              <>
                                <Button
                                  variant="ghost"
                                  size="xs"
                                  data-testid="daemon-details-toggle"
                                  className="h-7 rounded-lg px-2.5 text-xs text-foreground/75 hover:text-foreground"
                                  onClick={() => setIncompatibleDetailsOpen((prev) => !prev)}
                                >
                                  {t('technicalDetails')}
                                </Button>
                                <Button
                                  variant="ghost"
                                  size="xs"
                                  disabled={isBusy || actionBusy}
                                  className="h-7 rounded-lg px-2.5 text-xs text-foreground/85 hover:text-foreground"
                                  onClick={() => void onRetrySync()}
                                >
                                  {t('retrySync')}
                                </Button>
                                {canUpgrade && (
                                  <Button
                                    variant="outline"
                                    size="xs"
                                    data-testid="daemon-upgrade-engine-btn"
                                    disabled={isBusy || actionBusy}
                                    className="h-7 rounded-lg px-2.5 text-xs"
                                    onClick={() => void manager.handleUpgrade(bundle)}
                                  >
                                    {t('bundleUpgradeNamed', { name: bundle.name })}
                                  </Button>
                                )}
                              </>
                            }
                          />
                        </m.div>
                      )}
                    </AnimatePresence>
                  </div>
                );
              })}
            </div>
          )}
        </>
      )}
    </section>
  );
}
