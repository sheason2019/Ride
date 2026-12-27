import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useToast } from '@ride/ui';
import type {
  DefaultPermission,
  ModuleView,
  PermissionDecision,
  PermissionDefinitionView,
  PermissionGrantView,
} from './hostTypes';
import { asHostFailure, type HostBridge } from './hostBridge';

export interface ApprovalPermissionDetail {
  description?: string;
  reason?: string;
  provider?: string;
  default_permission?: DefaultPermission;
}

export interface ApprovalRequest {
  id: string;
  version: string;
  pendingPermissions: string[];
  permissionDetails?: Record<string, ApprovalPermissionDetail>;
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

export function moduleRequiredPermissions(module: ModuleView): PermissionGrantView[] {
  return module.required_permissions ?? [];
}

export function moduleDefinedPermissions(module: ModuleView): PermissionDefinitionView[] {
  return module.defined_permissions ?? [];
}

function errorMessage(err: unknown): string {
  return asHostFailure(err).message;
}

export function describeModulePermission(
  t: (k: string, opts?: Record<string, unknown>) => string,
  perm: string,
  description?: string,
): string {
  switch (perm) {
    case 'kernel/host/fs':
      return t('modulePermissionHostFs');
    case 'kernel/host/exec':
      return t('modulePermissionHostExec');
    case 'kernel/host/env':
      return t('modulePermissionHostEnv');
    case 'kernel/modules':
      return t('modulePermissionKernelModules');
    case 'kernel/modules/install':
      return t('modulePermissionKernelModulesInstall');
    case 'kernel/clipboard/read':
      return t('modulePermissionClipboardRead');
    case 'kernel/clipboard/write':
      return t('modulePermissionClipboardWrite');
    case 'kernel/config/reload':
      return t('modulePermissionConfigReload');
    default:
      if (perm.startsWith('kernel/config/')) {
        return t('modulePermissionConfigSection', {
          section: perm.slice('kernel/config/'.length),
        });
      }
      if (perm.startsWith('kernel/state/write/')) {
        return t('modulePermissionStateKey', {
          key: perm.slice('kernel/state/write/'.length),
        });
      }
      if (perm.startsWith('kernel/state/')) {
        return t('modulePermissionStateKey', {
          key: perm.slice('kernel/state/'.length),
        });
      }
      if (description && description.trim().length > 0) {
        return description.trim();
      }
      return perm;
  }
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
  return !/\.(oci|oci\.tar|oci\.tar\.gz|tar|tar\.gz|tgz|zip)$/i.test(s);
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
      if (bridge.moduleInspectRemote && looksLikeOciSpec(spec)) {
        const preview = await bridge.moduleInspectRemote(spec);
        const perms = preview.permissions ?? [];
        if (perms.length > 0) {
          const permissionDetails: Record<string, ApprovalPermissionDetail> = {};
          for (const def of preview.defines ?? []) {
            permissionDetails[def.id] = {
              description: def.description,
              default_permission: def.default_permission,
            };
          }
          openApprovalRequest({
            id: preview.id,
            version: preview.version,
            pendingPermissions: perms,
            permissionDetails,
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

  const permissionDetailsFromModule = (
    module: ModuleView,
  ): Record<string, ApprovalPermissionDetail> => {
    const details: Record<string, ApprovalPermissionDetail> = {};
    for (const grant of module.required_permissions ?? []) {
      details[grant.permission] = {
        description: grant.description,
        reason: grant.reason,
        provider: grant.provider,
        default_permission: grant.default_permission,
      };
    }
    return details;
  };

  const handleToggle = async (module: ModuleView) => {
    const nextEnabled = isModuleUserDisabled(module);
    if (nextEnabled && hasPendingApprovals(module)) {
      openApprovalRequest({
        id: module.id,
        version: module.version,
        pendingPermissions: module.pending_permissions ?? [],
        permissionDetails: permissionDetailsFromModule(module),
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

  const handleSetPermissionGrant = async (
    moduleId: string,
    permission: string,
    decision: PermissionDecision,
  ) => {
    if (!bridge.permissionSetGrant) return;
    setBusyName(moduleId);
    try {
      const report = await bridge.permissionSetGrant(moduleId, permission, decision);
      if (report.last_error) {
        showToast(report.last_error, 'error');
      } else {
        showToast(t('modulePermissionUpdatedNotice', { permission }), 'success');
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
        permissionDetails: permissionDetailsFromModule(module),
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
    handleSetPermissionGrant,
    handleApprove,
    handleRollback,
    handleRemove,
  };
}

export type ModuleManagerState = ReturnType<typeof useModuleManager>;
