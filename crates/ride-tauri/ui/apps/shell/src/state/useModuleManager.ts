import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useToast } from '@ride/ui';
import type { ModuleView } from './hostTypes';
import { asHostFailure, type HostBridge } from './hostBridge';

export interface ApprovalRequest {
  id: string;
  version: string;
  pendingPermissions: string[];
  remoteSpec?: string;
  downloadInfo?: { missingBytes: number; totalBytes: number };
}

export function hasPendingApprovals(
  module?: { pending_permissions?: string[] } | null,
): boolean {
  return Boolean(module?.pending_permissions && module.pending_permissions.length > 0);
}

export function isModuleUserDisabled(module: ModuleView): boolean {
  return module.disabled ?? !module.enabled;
}

export function moduleApprovedPermissions(module: ModuleView): string[] {
  return module.approved_permissions ?? [];
}

function errorMessage(err: unknown): string {
  return asHostFailure(err).message;
}

export function describeModulePermission(t: (k: string) => string, perm: string): string {
  switch (perm) {
    case 'host_fs':
    case 'HostFs':
      return t('modulePermissionHostFs');
    case 'host_exec':
    case 'HostExec':
      return t('modulePermissionHostExec');
    case 'host_env':
    case 'HostEnv':
      return t('modulePermissionHostEnv');
    default:
      return perm;
  }
}

export function looksLikeLiveUrl(raw: string): boolean {
  const s = raw.trim();
  return /^(?:https?|live):\/\/[^\s/]+/i.test(s);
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

export function useModuleManager({
  bridge,
  onRefreshModules,
  versionKey,
}: {
  bridge: HostBridge;
  onRefreshModules: () => Promise<void>;
  versionKey?: string;
}) {
  const { t } = useTranslation();
  const { showToast } = useToast();

  const [specInput, setSpecInput] = useState('');
  const [installError, setInstallError] = useState('');
  const [busyName, setBusyName] = useState<string | null>(null);
  const [approvalModule, setApprovalModule] = useState<ApprovalRequest | null>(null);
  const [approveError, setApproveError] = useState('');
  const [removeTarget, setRemoveTarget] = useState<ModuleView | null>(null);
  const [purgeData, setPurgeData] = useState(false);
  const [centralVersion, setCentralVersion] = useState<string | null>(null);
  const [peerVersion, setPeerVersion] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setCentralVersion(null);
    setPeerVersion(null);
    void bridge
      .moduleVersion?.()
      .then((info) => {
        if (cancelled) return;
        const peer = info?.peer as { version?: string } | undefined;
        const central = info?.central as { version?: string } | null | undefined;
        setPeerVersion(
          peer?.version ? normalizeVersion(peer.version) || null : null,
        );
        setCentralVersion(
          central?.version ? normalizeVersion(central.version) || null : null,
        );
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [bridge, versionKey]);

  const versionMismatch = Boolean(
    centralVersion && peerVersion && centralVersion !== peerVersion,
  );

  const openApprovalRequest = (req: ApprovalRequest | null) => {
    setApproveError('');
    setApprovalModule(req);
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
    const spec = rawSpec.trim();
    if (!spec) return false;
    setInstallError('');
    setBusyName('__install__');
    try {
      if (bridge.moduleInspectRemote && (looksLikeOciSpec(spec) || looksLikeLiveUrl(spec))) {
        const preview = await bridge.moduleInspectRemote(spec);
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
      const report = await bridge.moduleInstallUrl(spec, []);
      setSpecInput('');
      showToast(t('moduleInstalledNotice', { name: report.id }), 'success');
      await onRefreshModules();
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
      const picked = await bridge.pickModuleArchive();
      if (!picked) return false;
      const report =
        picked.path && bridge.moduleInstallPath
          ? await bridge.moduleInstallPath(picked.path, [])
          : picked.bytes
            ? await bridge.moduleInstallBytes(picked.bytes, [])
            : null;
      if (report) {
        showToast(t('moduleInstalledNotice', { name: report.id }), 'success');
        await onRefreshModules();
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

  const handleToggle = async (module: ModuleView) => {
    const nextEnabled = isModuleUserDisabled(module);
    if (nextEnabled && hasPendingApprovals(module)) {
      openApprovalRequest({
        id: module.id,
        version: module.version,
        pendingPermissions: module.pending_permissions ?? [],
      });
      return;
    }
    setBusyName(module.id);
    try {
      const report = await bridge.moduleSetEnabled(module.id, nextEnabled, []);
      if (report.last_error) {
        showToast(report.last_error, 'error');
      } else if (nextEnabled && !report.enabled && report.warnings && report.warnings.length > 0) {
        showToast(report.warnings[0], 'warning');
      } else {
        showToast(
          report.enabled
            ? t('moduleEnabledNotice', { name: module.id })
            : t('moduleDisabledNotice', { name: module.id }),
          'info',
        );
      }
      await onRefreshModules();
    } catch (err) {
      showToast(errorMessage(err), 'error');
    } finally {
      setBusyName(null);
    }
  };

  const handleApprove = async () => {
    if (!approvalModule || busyName) return;
    setApproveError('');
    setBusyName(approvalModule.id);
    try {
      if (approvalModule.remoteSpec) {
        const report = await bridge.moduleInstallUrl(
          approvalModule.remoteSpec,
          approvalModule.pendingPermissions,
        );
        setSpecInput('');
        showToast(t('moduleInstalledNotice', { name: report.id }), 'success');
      } else {
        const report = await bridge.moduleSetEnabled(
          approvalModule.id,
          true,
          approvalModule.pendingPermissions,
        );
        if (report.last_error) {
          showToast(report.last_error, 'error');
        } else {
          showToast(t('moduleEnabledNotice', { name: approvalModule.id }), 'success');
        }
      }
      openApprovalRequest(null);
      await onRefreshModules();
    } catch (err) {
      const message = errorMessage(err);
      setApproveError(message);
      showToast(message, 'error');
    } finally {
      setBusyName(null);
    }
  };

  const handleRollback = async (module: ModuleView) => {
    if (!bridge.moduleRollback) return;
    setBusyName(module.id);
    try {
      await bridge.moduleRollback(module.id);
      showToast(t('moduleRolledBackNotice', { name: module.id }), 'success');
      await onRefreshModules();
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
      await bridge.moduleRemove?.(removeTarget.id, purgeData);
      showToast(t('moduleRemovedNotice', { name: removeTarget.id }), 'info');
      setRemoveTarget(null);
      setPurgeData(false);
      await onRefreshModules();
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
    approvalModule,
    approveError,
    setApprovalModule: (module: ModuleView | ApprovalRequest | null) => {
      if (!module) {
        openApprovalRequest(null);
        return;
      }
      if ('pendingPermissions' in module) {
        openApprovalRequest(module);
        return;
      }
      openApprovalRequest({
        id: module.id,
        version: module.version,
        pendingPermissions: module.pending_permissions ?? [],
      });
    },
    removeTarget,
    setRemoveTarget,
    purgeData,
    setPurgeData,
    centralVersion,
    peerVersion,
    versionMismatch,
    handleInstallSpec,
    handleInstallUrl,
    handlePickArchive,
    handleToggle,
    handleApprove,
    handleRollback,
    handleRemove,
  };
}

export type ModuleManagerState = ReturnType<typeof useModuleManager>;
