import type { TFunction } from 'i18next';
import { useEffect, useState } from 'react';
import { useToast } from '@ride/ui';
import type { ModuleView, PermissionDecision } from './hostTypes';
import { asHostFailure, type HostBridge } from './hostBridge';

export function isModuleUserDisabled(module: ModuleView): boolean {
  return module.disabled ?? !module.enabled;
}

export function shortModuleName(id: string): string {
  const clean = id.trim();
  const slash = clean.lastIndexOf('/');
  return slash >= 0 && slash + 1 < clean.length ? clean.slice(slash + 1) : clean;
}

function errorMessage(err: unknown): string {
  return asHostFailure(err).message;
}

export function describeModulePermission(
  t: TFunction,
  perm: string,
  description?: string,
): string {
  switch (perm) {
    case 'kernel/host/fs':
      return t('modulePermissionHostFs');
    case 'kernel/host/exec':
      return t('modulePermissionHostExec');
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
  const { showToast } = useToast();

  const [specInput, setSpecInput] = useState('');
  const [installError, setInstallError] = useState('');
  const [busyName, setBusyName] = useState<string | null>(null);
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

  const handleInstallSpec = async (rawSpec: string): Promise<boolean> => {
    const spec = rawSpec.trim();
    if (!spec) return false;
    setInstallError('');
    setBusyName('__install__');
    try {
      await bridge.moduleInstallUrl(spec);
      setSpecInput('');
      await onRefreshModules();
      return true;
    } catch (err) {
      setInstallError(errorMessage(err));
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
          ? await bridge.moduleInstallPath(picked.path)
          : picked.bytes
            ? await bridge.moduleInstallBytes(picked.bytes)
            : null;
      if (report) {
        await onRefreshModules();
        return true;
      }
      return false;
    } catch (err) {
      setInstallError(errorMessage(err));
      return false;
    } finally {
      setBusyName(null);
    }
  };

  const handleToggle = async (module: ModuleView) => {
    const nextEnabled = isModuleUserDisabled(module);
    setBusyName(module.id);
    try {
      const report = await bridge.moduleSetEnabled(module.id, nextEnabled);
      if (report.last_error) {
        showToast(report.last_error, 'error');
      } else if (nextEnabled && !report.enabled && report.warnings && report.warnings.length > 0) {
        showToast(report.warnings[0], 'warning');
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
      }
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
    handleRemove,
  };
}

export type ModuleManagerState = ReturnType<typeof useModuleManager>;
