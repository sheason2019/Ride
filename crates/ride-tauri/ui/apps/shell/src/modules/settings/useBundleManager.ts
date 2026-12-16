import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useToast } from '@ride/ui';
import type { BundleView } from '@ride/sdk';
import { asHostFailure, type HostBridge } from '../../state/hostBridge';

export interface ApprovalRequest {
  id: string;
  version: string;
  pendingPermissions: string[];
  remoteSpec?: string;
  downloadInfo?: { missingBytes: number; totalBytes: number };
}

export function hasPendingApprovals(
  bundle?: { pending_permissions?: string[]; pending_channel_approvals?: unknown[] } | null,
): boolean {
  return (
    Boolean(bundle?.pending_permissions && bundle.pending_permissions.length > 0) ||
    Boolean(bundle?.pending_channel_approvals && bundle.pending_channel_approvals.length > 0)
  );
}

export function bundleApprovedPermissions(bundle: BundleView): string[] {
  return bundle.approved_permissions ?? [];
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
  aliases,
  onRefreshBundles,
  versionKey,
}: {
  bridge: HostBridge;
  aliases?: Record<string, string>;
  onRefreshBundles: () => Promise<void>;
  versionKey?: string;
}) {
  const { t } = useTranslation();
  const { showToast } = useToast();

  const [specInput, setSpecInput] = useState('');
  const [installError, setInstallError] = useState('');
  const [busyName, setBusyName] = useState<string | null>(null);
  const [approvalBundle, setApprovalBundle] = useState<ApprovalRequest | null>(null);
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

  const openApprovalRequest = (req: ApprovalRequest | null) => {
    setApproveError('');
    setApprovalBundle(req);
  };

  const promptPendingApproval = (report: {
    id: string;
    version: string;
    pending?: string[];
  }) => {
    if (report.pending && report.pending.length > 0) {
      openApprovalRequest({
        id: report.id,
        version: report.version,
        pendingPermissions: report.pending,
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
        const perms = preview.permissions ?? [];
        if (perms.length > 0) {
          openApprovalRequest({
            id: preview.id,
            version: preview.version,
            pendingPermissions: perms,
            remoteSpec: spec,
            downloadInfo: {
              missingBytes: preview.missing_layer_bytes,
              totalBytes: preview.total_layer_bytes,
            },
          });
          return true;
        }
      }
      const report = await bridge.bundleInstallUrl(spec, []);
      setSpecInput('');
      showToast(t('bundleInstalledNotice', { name: report.id }), 'success');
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
        showToast(t('bundleInstalledNotice', { name: report.id }), 'success');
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
    if (!bundle.enabled && hasPendingApprovals(bundle)) {
      openApprovalRequest({
        id: bundle.id,
        version: bundle.version,
        pendingPermissions: bundle.pending_permissions ?? [],
      });
      return;
    }
    setBusyName(bundle.id);
    try {
      const report = await bridge.bundleSetEnabled(bundle.id, !bundle.enabled, []);
      if (report.last_error) {
        showToast(report.last_error, 'error');
      } else {
        showToast(
          report.enabled
            ? t('bundleEnabledNotice', { name: bundle.id })
            : t('bundleDisabledNotice', { name: bundle.id }),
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

  const handleApprove = async () => {
    if (!approvalBundle || busyName) return;
    setApproveError('');
    setBusyName(approvalBundle.id);
    try {
      if (approvalBundle.remoteSpec) {
        const report = await bridge.bundleInstallUrl(
          approvalBundle.remoteSpec,
          approvalBundle.pendingPermissions,
        );
        setSpecInput('');
        showToast(t('bundleInstalledNotice', { name: report.id }), 'success');
      } else {
        const report = await bridge.bundleSetEnabled(
          approvalBundle.id,
          true,
          approvalBundle.pendingPermissions,
        );
        if (report.last_error) {
          showToast(report.last_error, 'error');
        } else {
          showToast(t('bundleEnabledNotice', { name: approvalBundle.id }), 'success');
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
    setBusyName(bundle.id);
    try {
      const report = await bridge.bundleUpgrade(bundle.id, []);
      if (report?.warnings?.some((w) => w.includes('up to date'))) {
        showToast(t('bundleAlreadyUpToDate', { name: bundle.id }), 'info');
      } else {
        showToast(t('bundleUpgradedNotice', { name: bundle.id }), 'success');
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
    setBusyName(bundle.id);
    try {
      await bridge.bundleRollback(bundle.id);
      showToast(t('bundleRolledBackNotice', { name: bundle.id }), 'success');
      await onRefreshBundles();
    } catch (err) {
      showToast(errorMessage(err), 'error');
    } finally {
      setBusyName(null);
    }
  };

  const handleRemove = async () => {
    if (!removeTarget) return;
    setBusyName(removeTarget.id);
    try {
      await bridge.bundleRemove?.(removeTarget.id, purgeData);
      showToast(t('bundleRemovedNotice', { name: removeTarget.id }), 'info');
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
    setApprovalBundle: (bundle: BundleView | ApprovalRequest | null) => {
      if (!bundle) {
        openApprovalRequest(null);
        return;
      }
      if ('pendingPermissions' in bundle) {
        openApprovalRequest(bundle);
        return;
      }
      openApprovalRequest({
        id: bundle.id,
        version: bundle.version,
        pendingPermissions: bundle.pending_permissions ?? [],
      });
    },
    removeTarget,
    setRemoveTarget,
    purgeData,
    setPurgeData,
    daemonVersion,
    clientVersion,
    versionMismatch,
    handleInstallSpec,
    handleInstallUrl,
    handlePickArchive,
    handleToggle,
    handleApprove,
    handleUpgrade,
    handleRollback,
    handleRemove,
  };
}

export type BundleManagerState = ReturnType<typeof useBundleManager>;
