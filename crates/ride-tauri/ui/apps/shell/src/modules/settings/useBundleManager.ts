import { useEffect, useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useToast } from '@ride/ui';
import type { BundleView, SyncedUiModule } from '@ride/sdk';
import { asHostFailure, type HostBridge } from '../../state/hostBridge';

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
  const [approvalBundle, setApprovalBundle] = useState<BundleView | null>(null);
  const [approveError, setApproveError] = useState('');
  const [pendingRemoteSpec, setPendingRemoteSpec] = useState<string | null>(null);
  const [remoteDownloadInfo, setRemoteDownloadInfo] = useState<{
    missingBytes: number;
    totalBytes: number;
  } | null>(null);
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

  const promptPendingApproval = (report: {
    name: string;
    version: string;
    pending: string[];
  }) => {
    if (report.pending && report.pending.length > 0) {
      setApproveError('');
      setApprovalBundle({
        name: report.name,
        version: report.version,
        enabled: false,
        declared: report.pending,
        approved: [],
        pending: report.pending,
        modules: [],
        essential: false,
        order: 0,
        source: null,
        installed_at: '',
        last_error: null,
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
        if (preview.dangerous_permissions.length > 0) {
          setApproveError('');
          setPendingRemoteSpec(spec);
          setRemoteDownloadInfo({
            missingBytes: preview.missing_layer_bytes,
            totalBytes: preview.total_layer_bytes,
          });
          setApprovalBundle({
            name: preview.name,
            version: preview.version,
            enabled: false,
            declared: preview.dangerous_permissions,
            approved: [],
            pending: preview.dangerous_permissions,
            modules: preview.modules,
            essential: false,
            order: 0,
            source: { kind: 'oci', reference: preview.reference, digest: preview.digest },
            installed_at: '',
            last_error: null,
          });
          return true;
        }
      }
      const report = await bridge.bundleInstallUrl(spec, []);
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
          ? await bridge.bundleInstallPath(picked.path, [])
          : picked.bytes
            ? await bridge.bundleInstallBytes(picked.bytes, [])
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
    if (!bundle.enabled && bundle.pending.length > 0) {
      setApprovalBundle(bundle);
      return;
    }
    setBusyName(bundle.name);
    try {
      const report = await bridge.bundleSetEnabled(bundle.name, !bundle.enabled, bundle.approved);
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
    setBusyModuleKey(`${bundle.name}::${moduleName}`);
    try {
      await bridge.bundleSetModuleEnabled(bundle.name, moduleName, enabled);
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
    setApproveError('');
    setBusyName(approvalBundle.name);
    try {
      const all = Array.from(new Set([...approvalBundle.approved, ...approvalBundle.pending]));
      if (pendingRemoteSpec) {
        const report = await bridge.bundleInstallUrl(pendingRemoteSpec, all);
        setPendingRemoteSpec(null);
        setRemoteDownloadInfo(null);
        setSpecInput('');
        showToast(t('bundleInstalledNotice', { name: report.name }), 'success');
      } else {
        const report = await bridge.bundleSetEnabled(approvalBundle.name, true, all);
        if (report.last_error) {
          showToast(report.last_error, 'error');
        } else {
          showToast(t('bundleEnabledNotice', { name: approvalBundle.name }), 'success');
        }
      }
      setApprovalBundle(null);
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
      const report = await bridge.bundleUpgrade(bundle.name, bundle.approved);
      if (report?.warnings?.some((w) => w.includes('up to date'))) {
        showToast(t('bundleAlreadyUpToDate', { name: bundle.name }), 'info');
      } else {
        showToast(t('bundleUpgradedNotice', { name: bundle.name }), 'success');
      }
      await onRefreshBundles();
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
    approveError,
    remoteDownloadInfo,
    setApprovalBundle: (bundle: BundleView | null) => {
      setApproveError('');
      if (!bundle) {
        setPendingRemoteSpec(null);
        setRemoteDownloadInfo(null);
      }
      setApprovalBundle(bundle);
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
