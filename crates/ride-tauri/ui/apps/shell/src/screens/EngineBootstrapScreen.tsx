import { useRef, useState, type ChangeEvent } from 'react';
import { FolderOpen, PackagePlus, Server, ShieldAlert } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type { BundleReport, BundleView } from '@ride/sdk';
import { Button, Card, Dialog, ProgressRing, TextField } from '@ride/ui';
import { asHostFailure, type HostBridge } from '../state/hostBridge';

export interface EngineBootstrapScreenProps {
  bridge: HostBridge;
  bundles: BundleView[];
  onInstalled: () => Promise<void>;
  onOpenDaemonManager: () => void;
}

function describePermission(t: (k: string) => string, perm: string): string {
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

export function EngineBootstrapScreen({
  bridge,
  bundles,
  onInstalled,
  onOpenDaemonManager,
}: EngineBootstrapScreenProps) {
  const { t } = useTranslation();
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [spec, setSpec] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [approvalTarget, setApprovalTarget] = useState<{
    name: string;
    version: string;
    pending: string[];
  } | null>(null);

  const pendingBundle = bundles.find((b) => b.pending.length > 0) ?? null;

  const finishReport = async (report: BundleReport) => {
    if (report.pending && report.pending.length > 0) {
      setApprovalTarget({
        name: report.name,
        version: report.version,
        pending: report.pending,
      });
    }
    await onInstalled();
  };

  const runTask = async (task: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await task();
    } catch (err) {
      setError(asHostFailure(err).message);
    } finally {
      setBusy(false);
    }
  };

  const installSpec = () => {
    const clean = spec.trim();
    if (!clean || busy) return;
    void runTask(async () => {
      const report = await bridge.bundleInstallUrl(clean);
      await finishReport(report);
    });
  };

  const chooseLocalZip = async () => {
    if (busy) return;
    const picked = await bridge.pickBundleZip();
    if (picked?.path && bridge.bundleInstallPath) {
      const filePath = picked.path;
      await runTask(async () => {
        const report = await bridge.bundleInstallPath!(filePath);
        await finishReport(report);
      });
      return;
    }
    if (picked?.bytes) {
      const bytes = picked.bytes;
      await runTask(async () => {
        const report = await bridge.bundleInstallBytes(bytes);
        await finishReport(report);
      });
      return;
    }
    fileInputRef.current?.click();
  };

  const onFileSelected = (e: ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = '';
    if (!file || busy) return;
    void runTask(async () => {
      const bytes = new Uint8Array(await file.arrayBuffer());
      const report = await bridge.bundleInstallBytes(bytes);
      await finishReport(report);
    });
  };

  const approveAndEnable = () => {
    if (!approvalTarget || busy) return;
    const target = approvalTarget;
    void runTask(async () => {
      await bridge.bundleSetEnabled(target.name, true, target.pending);
      setApprovalTarget(null);
      await onInstalled();
    });
  };

  return (
    <div
      data-testid="engine-bootstrap-screen"
      style={{
        flex: 1,
        display: 'flex',
        alignItems: 'center',
        justifyContent: 'center',
      }}
    >
      <Card
        variant="filled"
        style={{
          width: '100%',
          maxWidth: '560px',
          display: 'flex',
          flexDirection: 'column',
          gap: '16px',
          padding: '24px',
        }}
      >
        <div
          style={{
            fontSize: 'var(--md-sys-typescale-title-large-size)',
            fontWeight: 500,
          }}
        >
          {t('engineBootstrapTitle')}
        </div>
        <div style={{ color: 'var(--md-sys-color-on-surface-variant)' }}>
          {t('engineBootstrapDescription')}
        </div>

        {error && (
          <div
            role="alert"
            style={{
              padding: '12px',
              borderRadius: 'var(--md-sys-shape-corner-small)',
              background: 'var(--md-sys-color-error-container)',
              color: 'var(--md-sys-color-on-error-container)',
            }}
          >
            {error}
          </div>
        )}

        <TextField
          label={t('bundleInstallSpecLabel')}
          placeholder={t('bundleInstallSpecHint')}
          value={spec}
          disabled={busy}
          onChange={(e) => setSpec(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter') installSpec();
          }}
        />

        <input
          ref={fileInputRef}
          type="file"
          accept=".zip"
          style={{ display: 'none' }}
          onChange={onFileSelected}
        />

        <div style={{ display: 'flex', flexWrap: 'wrap', gap: '8px', alignItems: 'center' }}>
          <Button
            variant="filled"
            disabled={busy || spec.trim().length === 0}
            leadingIcon={<PackagePlus size={16} />}
            onClick={installSpec}
          >
            {t('bundleInstallAction')}
          </Button>
          <Button
            variant="outlined"
            disabled={busy}
            leadingIcon={<FolderOpen size={16} />}
            onClick={() => void chooseLocalZip()}
          >
            {t('bundleChooseLocalZip')}
          </Button>
          <Button
            variant="tonal"
            disabled={busy}
            leadingIcon={<Server size={16} />}
            onClick={onOpenDaemonManager}
          >
            {t('connectToDaemon')}
          </Button>
          {pendingBundle && (
            <Button
              variant="outlined"
              disabled={busy}
              onClick={() =>
                setApprovalTarget({
                  name: pendingBundle.name,
                  version: pendingBundle.version,
                  pending: pendingBundle.pending,
                })
              }
            >
              {`${t('bundleApprove')} (${pendingBundle.name})`}
            </Button>
          )}
          {busy && <ProgressRing size={20} />}
        </div>
      </Card>

      <Dialog
        open={approvalTarget != null}
        onOpenChange={(next) => {
          if (!next) setApprovalTarget(null);
        }}
        icon={<ShieldAlert size={24} />}
        title={
          approvalTarget
            ? t('bundleApprovalTitle', { name: approvalTarget.name })
            : ''
        }
        description={
          approvalTarget
            ? t('bundleApprovalBody', {
                name: approvalTarget.name,
                version: approvalTarget.version,
              })
            : undefined
        }
        actions={
          <>
            <Button variant="text" disabled={busy} onClick={() => setApprovalTarget(null)}>
              {t('bundleCancel')}
            </Button>
            <Button variant="filled" disabled={busy} onClick={approveAndEnable}>
              {t('bundleApproveAndEnable')}
            </Button>
          </>
        }
      >
        {approvalTarget && (
          <ul style={{ margin: 0, paddingLeft: '20px', display: 'flex', flexDirection: 'column', gap: '6px' }}>
            {approvalTarget.pending.map((perm) => (
              <li key={perm}>{describePermission(t, perm)}</li>
            ))}
          </ul>
        )}
      </Dialog>
    </div>
  );
}
