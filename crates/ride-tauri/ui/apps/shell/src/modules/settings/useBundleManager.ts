import { useEffect, useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useToast } from '@ride/ui';
import type { BundleView, ModuleApprovalMap, SyncedUiModule } from '@ride/sdk';
import { asHostFailure, type HostBridge } from '../../state/hostBridge';

export interface ApprovalRequest {
  name: string;
  version: string;
  pendingModules: ModuleApprovalMap;
  singleModule?: string;
  remoteSpec?: string;
  downloadInfo?: { missingBytes: number; totalBytes: number };
}

export function bundlePendingEntries(
  pendingModules?: ModuleApprovalMap | null,
): Array<[string, string[]]> {
  return Object.entries(pendingModules ?? {})
    .filter(([, perms]) => perms.length > 0)
    .sort(([a], [b]) => a.localeCompare(b));
}

export function hasPendingModules(pendingModules?: ModuleApprovalMap | null): boolean {
  return bundlePendingEntries(pendingModules).length > 0;
}

export function bundleApprovedPermissions(bundle: BundleView): string[] {
  const out: string[] = [];
  for (const mod of bundle.module_views ?? []) {
    for (const perm of mod.approved ?? []) {
      if (!out.includes(perm)) out.push(perm);
    }
  }
  return out;
}

function errorMessage(err: unknown): string {
  return asHostFailure(err).message;
}

export function describeBundlePermission(t: (k: string) => string, perm: string): string {
  switch (perm) {
    case 'host_fs':
    case 'HostFs':
      return t('bundlePermissionHostFs');
    case 'host_exec':
    case 'HostExec':
      return t('bundlePermissionHostExec');
    case 'host_env':
    case 'HostEnv':
      return t('bundlePermissionHostEnv');
    case 'host_net':
    case 'HostNet':
      return t('bundlePermissionHostNet');
    default:
      return perm;
  }
}

export function resolveBundleAlias(
  raw: string,
  aliases: Record<string, string> = {},
): string {
  const s = raw.trim();
  if (!s) return '';
  if (aliases[s]) return aliases[s];
  const atSha = s.indexOf('@sha256:');
  if (atSha > 0) {
    const base = s.slice(0, atSha).trim();
    const digest = s.slice(atSha + 1);
    if (aliases[base]) {
      const target = aliases[base].split('@')[0].replace(/:[^/]+$/, '');
      return `${target}@${digest}`;
    }
  }
  const sepIdx = s.includes('@') ? s.indexOf('@') : s.indexOf(':');
  if (sepIdx > 0) {
    const base = s.slice(0, sepIdx).trim();
    const tag = s.slice(sepIdx + 1);
    if (tag && !tag.includes('/') && aliases[base]) {
      const target = aliases[base].split('@')[0].replace(/:[^/]+$/, '');
      return `${target}:${tag}`;
    }
  }
  return s;
}

export function looksLikeOciSpec(raw: string): boolean {
  const s = raw.trim();
  if (!s) return false;
  if (s.startsWith('oci://')) return true;
  if (
    s.includes('://') ||
    s.startsWith('.') ||
    s.startsWith('/') ||
    s.startsWith('~') ||
    s.includes('\\')
  ) {
    return false;
  }
  if (s.startsWith('github:') || s.startsWith('github.com/')) {
    const rest = s.replace(/^github:/, '').replace(/^github\.com\//, '');
    const slash = rest.indexOf('/');
    return slash > 0 && slash < rest.length - 1;
  }
  const slash = s.indexOf('/');
  if (slash <= 0 || slash === s.length - 1) return false;
  return !/\.(oci|oci\.tar|oci\.tar\.gz)$/i.test(s);
}

export function normalizeVersion(raw: string): string {
  return raw.trim().replace(/-debug$/i, '');
}

export function useBundleManager({
  bridge,
  uiModules,
  aliases,
  onRefreshBundles,
  versionKey,
}: {
  bridge: HostBridge;
  uiModules: SyncedUiModule[];
  aliases?: Record<string, string>;
  onRefreshBundles: () => Promise<void>;
  versionKey?: string;
}) {
  const { t } = useTranslation();
  const { showToast } = useToast();

  const [specInput, setSpecInput] = useState('');
  const [installError, setInstallError] = useState('');
  const [busyName, setBusyName] = useState<string | null>(null);
  const [busyModuleKey, setBusyModuleKey] = useState<string | null>(null);
  const [approvalBundle, setApprovalBundle] = useState<ApprovalRequest | null>(null);
  const [selectedApprovalModules, setSelectedApprovalModules] = useState<Record<string, boolean>>(
    {},
  );
  const [approveError, setApproveError] = useState('');
  const [removeTarget, setRemoveTarget] = useState<BundleView | null>(null);
  const [purgeData, setPurgeData] = useState(false);
  const [daemonVersion, setDaemonVersion] = useState<string | null>(null);
  const [clientVersion, setClientVersion] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setDaemonVersion(null);
    setClientVersion(null);
    void bridge
      .bundleVersion?.()
      .then((info) => {
        if (cancelled) return;
        const client = info?.client as { version?: string } | undefined;
        const daemon = info?.daemon as { version?: string } | null | undefined;
        setClientVersion(
          client?.version ? normalizeVersion(client.version) || null : null,
        );
        setDaemonVersion(
          daemon?.version ? normalizeVersion(daemon.version) || null : null,
        );
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [bridge, versionKey]);

  const versionMismatch = Boolean(
    daemonVersion && clientVersion && daemonVersion !== clientVersion,
  );

  const uiModuleNamesByBundle = useMemo(() => {
    const map = new Map<string, Set<string>>();
    for (const u of uiModules) {
      const set = map.get(u.bundle) ?? new Set<string>();
      set.add(u.module);
      map.set(u.bundle, set);
    }
    return map;
  }, [uiModules]);

  const openApprovalRequest = (req: ApprovalRequest | null) => {
    setApproveError('');
    if (!req) {
      setApprovalBundle(null);
      setSelectedApprovalModules({});
      return;
    }
    const nextSelected: Record<string, boolean> = {};
    for (const [moduleName] of bundlePendingEntries(req.pendingModules)) {
      nextSelected[moduleName] = true;
    }
    setSelectedApprovalModules(nextSelected);
    setApprovalBundle(req);
  };

  const toggleApprovalModule = (moduleName: string, checked: boolean) => {
    setApproveError('');
    setSelectedApprovalModules((prev) => ({ ...prev, [moduleName]: checked }));
  };

  const promptPendingApproval = (report: {
    name: string;
    version: string;
    pending: ModuleApprovalMap;
  }) => {
    if (hasPendingModules(report.pending)) {
      openApprovalRequest({
        name: report.name,
        version: report.version,
        pendingModules: report.pending,
      });
    }
  };

  const handleInstallSpec = async (rawSpec: string): Promise<boolean> => {
    const spec = resolveBundleAlias(rawSpec, aliases);
    if (!spec) return false;
    setInstallError('');
    setBusyName('__install__');
    try {
      if (bridge.bundleInspectRemote && looksLikeOciSpec(spec)) {
        const preview = await bridge.bundleInspectRemote(spec);
        if (hasPendingModules(preview.module_permissions)) {
          openApprovalRequest({
            name: preview.name,
            version: preview.version,
            pendingModules: preview.module_permissions,
            remoteSpec: spec,
            downloadInfo: {
              missingBytes: preview.missing_layer_bytes,
              totalBytes: preview.total_layer_bytes,
            },
          });
          return true;
        }
      }
      const report = await bridge.bundleInstallUrl(spec, {});
      setSpecInput('');
      showToast(t('bundleInstalledNotice', { name: report.name }), 'success');
      await onRefreshBundles();
      promptPendingApproval(report);
      return true;
    } catch (err) {
      const message = errorMessage(err);
      setInstallError(message);
      showToast(message, 'error');
      return false;
    } finally {
      setBusyName(null);
    }
  };

  const handleInstallUrl = async (): Promise<boolean> => handleInstallSpec(specInput);

  const handlePickArchive = async (): Promise<boolean> => {
    setInstallError('');
    setBusyName('__install__');
    try {
      const picked = await bridge.pickBundleArchive();
      if (!picked) return false;
      const report =
        picked.path && bridge.bundleInstallPath
          ? await bridge.bundleInstallPath(picked.path, {})
          : picked.bytes
            ? await bridge.bundleInstallBytes(picked.bytes, {})
            : null;
      if (report) {
        showToast(t('bundleInstalledNotice', { name: report.name }), 'success');
        await onRefreshBundles();
        promptPendingApproval(report);
        return true;
      }
      return false;
    } catch (err) {
      const message = errorMessage(err);
      setInstallError(message);
      showToast(message, 'error');
      return false;
    } finally {
      setBusyName(null);
    }
  };

  const handleToggle = async (bundle: BundleView) => {
    if (!bundle.enabled && hasPendingModules(bundle.pending_modules)) {
      openApprovalRequest({
        name: bundle.name,
        version: bundle.version,
        pendingModules: bundle.pending_modules,
      });
      return;
    }
    setBusyName(bundle.name);
    try {
      const report = await bridge.bundleSetEnabled(bundle.name, !bundle.enabled, {});
      if (report.last_error) {
        showToast(report.last_error, 'error');
      } else {
        showToast(
          report.enabled
            ? t('bundleEnabledNotice', { name: bundle.name })
            : t('bundleDisabledNotice', { name: bundle.name }),
          'info',
        );
      }
      await onRefreshBundles();
    } catch (err) {
      showToast(errorMessage(err), 'error');
    } finally {
      setBusyName(null);
    }
  };

  const handleToggleModule = async (bundle: BundleView, moduleName: string, enabled: boolean) => {
    if (!bridge.bundleSetModuleEnabled) return;
    const modView = bundle.module_views?.find((m) => m.name === moduleName);
    const pendingForModule = modView?.pending ?? bundle.pending_modules?.[moduleName] ?? [];
    if (enabled && pendingForModule.length > 0) {
      openApprovalRequest({
        name: bundle.name,
        version: bundle.version,
        pendingModules: { [moduleName]: pendingForModule },
        singleModule: moduleName,
      });
      return;
    }
    setBusyModuleKey(`${bundle.name}::${moduleName}`);
    try {
      await bridge.bundleSetModuleEnabled(bundle.name, moduleName, enabled, []);
      showToast(
        enabled
          ? t('bundleModuleEnabledNotice', { name: moduleName })
          : t('bundleModuleDisabledNotice', { name: moduleName }),
        'info',
      );
      await onRefreshBundles();
    } catch (err) {
      showToast(errorMessage(err), 'error');
    } finally {
      setBusyModuleKey(null);
    }
  };

  const handleApprove = async () => {
    if (!approvalBundle || busyName) return;
    const chosen: ModuleApprovalMap = {};
    for (const [moduleName, perms] of bundlePendingEntries(approvalBundle.pendingModules)) {
      if (selectedApprovalModules[moduleName] !== false) {
        chosen[moduleName] = perms;
      }
    }
    if (Object.keys(chosen).length === 0) {
      setApproveError(t('bundleApprovalSelectAtLeastOne'));
      return;
    }
    setApproveError('');
    setBusyName(approvalBundle.name);
    try {
      if (approvalBundle.singleModule && bridge.bundleSetModuleEnabled) {
        const modName = approvalBundle.singleModule;
        const report = await bridge.bundleSetModuleEnabled(
          approvalBundle.name,
          modName,
          true,
          chosen[modName] ?? [],
        );
        if (report.last_error) {
          showToast(report.last_error, 'error');
        } else {
          showToast(t('bundleModuleEnabledNotice', { name: modName }), 'success');
        }
      } else if (approvalBundle.remoteSpec) {
        const report = await bridge.bundleInstallUrl(approvalBundle.remoteSpec, chosen);
        setSpecInput('');
        showToast(t('bundleInstalledNotice', { name: report.name }), 'success');
      } else {
        const report = await bridge.bundleSetEnabled(approvalBundle.name, true, chosen);
        if (report.last_error) {
          showToast(report.last_error, 'error');
        } else {
          showToast(t('bundleEnabledNotice', { name: approvalBundle.name }), 'success');
        }
      }
      openApprovalRequest(null);
      await onRefreshBundles();
    } catch (err) {
      const message = errorMessage(err);
      setApproveError(message);
      showToast(message, 'error');
    } finally {
      setBusyName(null);
    }
  };

  const handleUpgrade = async (bundle: BundleView) => {
    if (!bridge.bundleUpgrade) return;
    setBusyName(bundle.name);
    try {
      const report = await bridge.bundleUpgrade(bundle.name, {});
      if (report?.warnings?.some((w) => w.includes('up to date'))) {
        showToast(t('bundleAlreadyUpToDate', { name: bundle.name }), 'info');
      } else {
        showToast(t('bundleUpgradedNotice', { name: bundle.name }), 'success');
      }
      await onRefreshBundles();
      if (report) {
        promptPendingApproval(report);
      }
    } catch (err) {
      showToast(errorMessage(err), 'error');
    } finally {
      setBusyName(null);
    }
  };

  const handleRollback = async (bundle: BundleView) => {
    if (!bridge.bundleRollback) return;
    setBusyName(bundle.name);
    try {
      await bridge.bundleRollback(bundle.name);
      showToast(t('bundleRolledBackNotice', { name: bundle.name }), 'success');
      await onRefreshBundles();
    } catch (err) {
      showToast(errorMessage(err), 'error');
    } finally {
      setBusyName(null);
    }
  };

  const handleRemove = async () => {
    if (!removeTarget) return;
    setBusyName(removeTarget.name);
    try {
      await bridge.bundleRemove?.(removeTarget.name, purgeData);
      showToast(t('bundleRemovedNotice', { name: removeTarget.name }), 'info');
      setRemoveTarget(null);
      setPurgeData(false);
      await onRefreshBundles();
    } catch (err) {
      showToast(errorMessage(err), 'error');
    } finally {
      setBusyName(null);
    }
  };

  return {
    specInput,
    setSpecInput,
    installError,
    setInstallError,
    busyName,
    approvalBundle,
    selectedApprovalModules,
    toggleApprovalModule,
    approveError,
    setApprovalBundle: (bundle: BundleView | ApprovalRequest | null) => {
      if (!bundle) {
        openApprovalRequest(null);
        return;
      }
      if ('pendingModules' in bundle) {
        openApprovalRequest(bundle);
        return;
      }
      openApprovalRequest({
        name: bundle.name,
        version: bundle.version,
        pendingModules: bundle.pending_modules,
      });
    },
    removeTarget,
    setRemoveTarget,
    purgeData,
    setPurgeData,
    daemonVersion,
    clientVersion,
    versionMismatch,
    uiModuleNamesByBundle,
    handleInstallSpec,
    handleInstallUrl,
    handlePickArchive,
    handleToggle,
    handleToggleModule,
    busyModuleKey,
    handleApprove,
    handleUpgrade,
    handleRollback,
    handleRemove,
  };
}

export type BundleManagerState = ReturnType<typeof useBundleManager>;
