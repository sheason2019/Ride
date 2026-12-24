import { useEffect, useRef, useState } from 'react';
import { AlertCircle, ChevronRight, Package, Plus, RefreshCw, Store } from 'lucide-react';
import { AnimatePresence } from 'motion/react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import {
  Button,
  Dialog,
  IconButton,
  ProgressRing,
  SPRING_DISCLOSURE,
  TextField,
  cn,
} from '@ride/ui';
import type { ModuleSyncState, ModuleView } from '../../state/hostTypes';
import { getModuleStatus } from '../../components/ModuleManagement';
import {
  hasPendingApprovals,
  type ModuleManagerState,
} from '../../state/useModuleManager';
import { useBackHandler } from '../../state/backStack';
import { findPendingDependencies } from './ModuleDetailView';

export const INCOMPATIBLE_MESSAGE_PATTERN =
  /abi|mismatch|version|incompatib|protocol|state format|outdated/i;

export function findIncompatibleModuleNames(
  modules: ModuleView[],
  ready: boolean,
  moduleSync: ModuleSyncState,
): Set<string> {
  const incompatible = new Set<string>();
  for (const module of modules) {
    if (module.last_error && INCOMPATIBLE_MESSAGE_PATTERN.test(module.last_error)) {
      incompatible.add(module.id);
    }
  }
  if (!ready || moduleSync.phase !== 'error' || !INCOMPATIBLE_MESSAGE_PATTERN.test(moduleSync.message)) {
    return incompatible;
  }
  const msg = moduleSync.message.toLowerCase();
  let matchedByName = false;
  for (const module of modules) {
    if (
      msg.includes(module.id.toLowerCase()) ||
      (module.provides ?? []).some((p) => msg.includes(p.toLowerCase()))
    ) {
      incompatible.add(module.id);
      matchedByName = true;
    }
  }
  if (!matchedByName) {
    for (const module of modules) {
      if (module.enabled && module.has_wasm) {
        incompatible.add(module.id);
      }
    }
  }
  return incompatible;
}

export function CentralExtensionsSection({
  ready,
  modules,
  moduleSync,
  canRemove,
  actionBusy,
  manager,
  onSelectModule,
  onOpenCandidates,
  onRefreshModules,
  onRetrySync,
}: {
  ready: boolean;
  modules: ModuleView[];
  moduleSync: ModuleSyncState;
  canRemove: boolean;
  actionBusy: boolean;
  manager: ModuleManagerState;
  onSelectModule: (id: string) => void;
  onOpenCandidates?: () => void;
  onRefreshModules: () => Promise<void>;
  onRetrySync: () => Promise<void>;
}) {
  const { t } = useTranslation();
  const [incompatibleModuleName, setIncompatibleModuleName] = useState<string | null>(null);
  const [incompatibleDetailsOpen, setIncompatibleDetailsOpen] = useState(false);
  const [installOpen, setInstallOpen] = useState(false);
  const installInputRef = useRef<HTMLInputElement | null>(null);
  const installBusy = manager.busyName === '__install__';
  const installEmpty = !manager.specInput.trim();
  const explicitModules = modules.filter((b) => b.explicit !== false);
  const hiddenDepsCount = Math.max(0, modules.length - explicitModules.length);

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

  const syncErrorMessage = moduleSync.phase === 'error' ? moduleSync.message : '';
  const incompatibleModules = findIncompatibleModuleNames(modules, ready, moduleSync);
  const incompatibleModule = incompatibleModuleName
    ? (modules.find(
        (b) => b.id === incompatibleModuleName && incompatibleModules.has(b.id),
      ) ?? null)
    : null;
  const incompatibleDetailText = incompatibleModule
    ? incompatibleModule.last_error || syncErrorMessage
    : '';
  const isIncompatibleBusy = incompatibleModule
    ? manager.busyName === incompatibleModule.id
    : false;

  const openIncompatibleDialog = (moduleName: string) => {
    setIncompatibleDetailsOpen(false);
    setIncompatibleModuleName(moduleName);
  };

  const closeIncompatibleDialog = () => {
    setIncompatibleModuleName(null);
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
    incompatibleModule !== null,
  );

  return (
    <>
      <section
        aria-label={t('modulesTitle')}
        data-testid="central-extensions-card"
        className="glass-pane-card min-w-0 divide-y divide-glass-lead-line-subtle overflow-hidden rounded-2xl"
      >
        <div
          data-testid="central-extensions-header"
          className="flex min-w-0 flex-wrap items-center justify-between gap-2 px-4 py-3"
        >
          <div className="flex min-w-0 items-baseline gap-2">
            <h2 className="m-0 text-sm font-medium text-foreground">{t('modulesTitle')}</h2>
            {ready && (
              <span className="font-mono text-xs text-muted-foreground tabular-nums">
                {explicitModules.length}
                {hiddenDepsCount > 0 ? ` · ${t('moduleDepsCount', { count: hiddenDepsCount })}` : ''}
              </span>
            )}
          </div>
          {ready && (
            <div className="flex shrink-0 flex-wrap items-center gap-x-1 gap-y-3">
              <IconButton
                variant="tonal"
                size="sm"
                label={t('modulesRefresh')}
                data-testid="central-modules-refresh-btn"
                onClick={() => void onRefreshModules()}
              >
                <RefreshCw size={14} />
              </IconButton>
              {onOpenCandidates && (
                <Button
                  variant="tonal"
                  size="sm"
                  data-testid="central-candidates-open-btn"
                  onClick={onOpenCandidates}
                >
                  <Store size={13} />
                  <span>{t('candidateStoreTrigger')}</span>
                </Button>
              )}
              <Button
                variant="cobalt"
                size="sm"
                data-testid="central-install-toggle-btn"
                onClick={openInstallDialog}
              >
                <Plus size={13} />
                <span>{t('moduleInstallTrigger')}</span>
              </Button>
            </div>
          )}
        </div>

        {!ready ? (
          <div className="px-4 py-6 text-xs text-muted-foreground">
            {t('centralConnectModulesHint')}
          </div>
        ) : (
          <>
            {explicitModules.length === 0 ? (
              <div className="flex flex-col items-center gap-3 px-4 py-7 text-center">
                <span className="text-xs text-muted-foreground">{t('modulesEmpty')}</span>
                <Button
                  variant="cobalt"
                  size="sm"
                  data-testid="central-install-empty-btn"
                  onClick={openInstallDialog}
                >
                  <Plus size={13} />
                  <span>{t('moduleInstallTrigger')}</span>
                </Button>
              </div>
            ) : (
              explicitModules.map((module) => {
                const isBusy = manager.busyName === module.id;
                const isIncompatible = incompatibleModules.has(module.id);
                const status = getModuleStatus(t, module, isIncompatible);
                const pendingDeps = findPendingDependencies(module, modules);
                const approvalTarget = hasPendingApprovals(module)
                  ? module
                  : (pendingDeps[0] ?? null);
                const rowStatus =
                  !isIncompatible &&
                  !hasPendingApprovals(module) &&
                  !module.last_error &&
                  pendingDeps.length > 0
                    ? { ...status, dotClass: 'bg-amber-500', label: t('moduleApprovalNeeded') }
                    : status;

                return (
                  <div
                    key={module.id}
                    data-testid={`central-module-row-${module.id}`}
                    className="flex flex-col"
                  >
                    <div className="ride-pressable-row relative flex min-h-[52px] min-w-0 flex-wrap items-center justify-between gap-x-3 gap-y-2 px-4 py-2.5">
                      <button
                        type="button"
                        data-testid={`central-module-toggle-${module.id}`}
                        onClick={() => onSelectModule(module.id)}
                        className="flex min-w-0 flex-1 items-center gap-2.5 text-left outline-none cursor-pointer after:absolute after:inset-0 after:content-[''] focus-visible:outline-none focus-visible:after:ring-2 focus-visible:after:ring-inset focus-visible:after:ring-ring"
                      >
                        <ChevronRight size={14} className="shrink-0 text-muted-foreground" />
                        <Package size={15} className="shrink-0 text-muted-foreground" />
                        <span className="min-w-0 truncate text-sm font-medium text-foreground">
                          {module.id}
                        </span>
                        <span className="shrink-0 font-mono text-xs text-muted-foreground tabular-nums">
                          {module.version}
                        </span>
                      </button>

                      <div className="pointer-events-none relative z-10 flex min-w-0 max-w-full flex-wrap items-center justify-end gap-x-2 gap-y-3">
                        {isIncompatible ? (
                          <button
                            type="button"
                            data-testid={`module-incompatible-btn-${module.id}`}
                            aria-label={t('moduleIncompatibleActionLabel', { name: module.id })}
                            onClick={() => openIncompatibleDialog(module.id)}
                            className="pointer-events-auto ride-pressable inline-flex items-center gap-1.5 rounded-md px-2 py-1 text-xs font-medium text-amber-600 dark:text-amber-400 cursor-pointer outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
                          >
                            <span
                              aria-hidden="true"
                              className={cn('size-1.5 rounded-full', rowStatus.dotClass)}
                            />
                            <span>{rowStatus.label}</span>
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
                              className={cn('size-1.5 rounded-full', rowStatus.dotClass)}
                            />
                            <span>{rowStatus.label}</span>
                          </span>
                        )}
                        {approvalTarget && (
                          <Button
                            variant="cobalt"
                            size="sm"
                            data-testid={`module-approve-row-btn-${module.id}`}
                            className="pointer-events-auto"
                            onClick={() => manager.setApprovalModule(approvalTarget)}
                          >
                            {t('moduleApprove')}
                          </Button>
                        )}
                        {isIncompatible && !module.enabled ? (
                          canRemove && (
                            <Button
                              variant="destructive"
                              size="sm"
                              disabled={isBusy}
                              data-testid={`module-remove-row-btn-${module.id}`}
                              className="pointer-events-auto"
                              onClick={() => manager.setRemoveTarget(module)}
                            >
                              {t('moduleRemove')}
                            </Button>
                          )
                        ) : (
                          <Button
                            variant="tonal"
                            size="sm"
                            disabled={isBusy}
                            className="pointer-events-auto text-muted-foreground"
                            onClick={() => void manager.handleToggle(module)}
                          >
                            {module.enabled ? t('moduleDisable') : t('moduleEnable')}
                          </Button>
                        )}
                      </div>
                    </div>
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
        title={t('moduleInstallTrigger')}
        description={t('modulesDescription')}
        actions={
          <>
            <Button
              variant="tonal"
              disabled={installBusy}
              data-testid="central-module-install-cancel-btn"
              onClick={() => setInstallOpen(false)}
            >
              {t('cancel')}
            </Button>
            <Button
              variant="default"
              size="default"
              disabled={installEmpty || installBusy}
              data-testid="module-install-url-btn"
              leadingIcon={installBusy ? <ProgressRing size={14} /> : undefined}
              onClick={() => void submitInstall()}
            >
              {t('moduleInstallAction')}
            </Button>
          </>
        }
      >
        <div
          data-testid="central-module-install-dialog"
          className="flex w-full min-w-0 flex-col gap-3"
        >
          <TextField
            ref={installInputRef}
            label={t('moduleInstallSpecLabel')}
            placeholder={t('moduleInstallSpecHint')}
            data-testid="central-module-install-input"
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
            data-testid="central-module-install-archive-btn"
            className="w-full"
            onClick={() => void pickInstallArchive()}
          >
            {t('moduleChooseLocalArchive')}
          </Button>
        </div>
      </Dialog>

      <Dialog
        open={incompatibleModule !== null}
        onOpenChange={(open) => {
          if (!open) closeIncompatibleDialog();
        }}
        icon={<AlertCircle size={22} className="text-amber-600 dark:text-amber-400" />}
        title={
          incompatibleModule
            ? t('moduleIncompatibleDialogTitle', { name: incompatibleModule.id })
            : ''
        }
        description={
          incompatibleModule
            ? t('moduleIncompatibleTitle', { name: incompatibleModule.id })
            : undefined
        }
        actions={
          incompatibleModule ? (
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
                  data-testid="central-remove-incompatible-module-btn"
                  disabled={isIncompatibleBusy || actionBusy}
                  onClick={() => {
                    closeIncompatibleDialog();
                    manager.setRemoveTarget(incompatibleModule);
                  }}
                >
                  {t('moduleRemove')}
                </Button>
              )}
              {onOpenCandidates && (
                <Button
                  variant="cobalt"
                  size="default"
                  data-testid="central-open-candidates-upgrade-btn"
                  disabled={isIncompatibleBusy || actionBusy}
                  onClick={() => {
                    closeIncompatibleDialog();
                    onOpenCandidates();
                  }}
                >
                  {t('candidateOpenStoreUpgrade')}
                </Button>
              )}
            </>
          ) : undefined
        }
      >
        {incompatibleModule && (
          <div data-testid="module-incompatible-dialog" className="flex flex-col gap-2.5">
            <div className="flex items-center justify-between rounded-xl bg-glass-inset px-3 py-2 text-xs">
              <span className="font-medium text-foreground">{incompatibleModule.id}</span>
              <span className="font-mono text-muted-foreground tabular-nums">
                {incompatibleModule.version}
              </span>
            </div>

            {incompatibleDetailText && (
              <div className="flex flex-col">
                <button
                  type="button"
                  data-testid="central-details-toggle"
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
                      data-testid="central-sync-detail"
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
