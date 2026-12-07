import { useRef, useState, type ChangeEvent } from 'react';
import { FolderOpen, PackagePlus, Server, ShieldAlert } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type { BundleReport, BundleView } from '@ride/sdk';
import { Badge, Button, Card, Dialog, ProgressRing, TextField } from '@ride/ui';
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
      className="flex flex-1 items-center justify-center p-6"
    >
      <Card
        variant="glass"
        className="flex w-full max-w-lg flex-col gap-4 rounded-[24px] p-6"
      >
        <div className="flex items-start gap-3">
          <div className="flex size-10 shrink-0 items-center justify-center rounded-xl bg-primary/12 text-primary">
            <PackagePlus className="size-5" />
          </div>
          <div>
            <h2 className="m-0 text-base font-semibold text-foreground">
              {t('engineBootstrapTitle')}
            </h2>
            <p className="mt-1 mb-0 text-sm text-muted-foreground">
              {t('engineBootstrapDescription')}
            </p>
          </div>
        </div>

        {error && (
          <div
            role="alert"
            className="rounded-xl border border-destructive/30 bg-destructive/10 p-3 text-sm text-destructive"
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
          className="hidden"
          onChange={onFileSelected}
        />

        <div className="flex flex-wrap items-center gap-2 pt-1">
          <Button
            variant="filled"
            disabled={busy || spec.trim().length === 0}
            leadingIcon={<PackagePlus size={15} />}
            onClick={installSpec}
          >
            {t('bundleInstallAction')}
          </Button>
          <Button
            variant="glass"
            disabled={busy}
            leadingIcon={<FolderOpen size={15} />}
            onClick={() => void chooseLocalZip()}
          >
            {t('bundleChooseLocalZip')}
          </Button>
          <Button
            variant="tonal"
            disabled={busy}
            leadingIcon={<Server size={15} />}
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
          {busy && <ProgressRing size={18} />}
        </div>
      </Card>

      <Dialog
        open={approvalTarget != null}
        onOpenChange={(next) => {
          if (!next) setApprovalTarget(null);
        }}
        icon={<ShieldAlert size={24} />}
        title={approvalTarget ? t('bundleApprovalTitle', { name: approvalTarget.name }) : ''}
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
            <Button variant="ghost" disabled={busy} onClick={() => setApprovalTarget(null)}>
              {t('bundleCancel')}
            </Button>
            <Button variant="filled" disabled={busy} onClick={approveAndEnable}>
              {t('bundleApproveAndEnable')}
            </Button>
          </>
        }
      >
        {approvalTarget && (
          <div className="flex flex-wrap gap-2">
            {approvalTarget.pending.map((perm) => (
              <Badge key={perm} variant="glass">
                {describePermission(t, perm)}
              </Badge>
            ))}
          </div>
        )}
      </Dialog>
    </div>
  );
}
