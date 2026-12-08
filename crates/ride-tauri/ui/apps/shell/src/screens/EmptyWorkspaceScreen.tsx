import { Layers, Package, Server } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Button } from '@ride/ui';

export interface EmptyWorkspaceScreenProps {
  daemonLabel: string;
  onManageBundles: () => void;
  onOpenDaemonPage: () => void;
}

export function EmptyWorkspaceScreen({
  daemonLabel,
  onManageBundles,
  onOpenDaemonPage,
}: EmptyWorkspaceScreenProps) {
  const { t } = useTranslation();

  return (
    <div
      data-testid="empty-workspace-screen"
      className="flex min-h-0 flex-1 items-center justify-center overflow-y-auto p-6 sm:p-10"
    >
      <div className="glass-pane-card flex w-full max-w-[440px] flex-col items-center rounded-2xl px-7 py-8 text-center">
        <div className="glass-pane-cobalt mb-4 flex size-12 items-center justify-center rounded-2xl text-primary">
          <Layers size={22} strokeWidth={1.75} />
        </div>
        <h1 className="m-0 text-lg font-semibold tracking-tight text-foreground">
          {t('emptyWorkspaceTitle')}
        </h1>
        <p className="mt-2 mb-0 text-sm leading-relaxed text-muted-foreground">
          {t('emptyWorkspaceDescription', { daemon: daemonLabel })}
        </p>
        <div className="mt-6 flex flex-wrap items-center justify-center gap-2.5">
          <Button
            variant="cobalt"
            size="sm"
            data-testid="empty-workspace-bundles-btn"
            className="h-9 rounded-xl px-4"
            leadingIcon={<Package size={15} />}
            onClick={onManageBundles}
          >
            {t('emptyWorkspaceManageBundles')}
          </Button>
          <Button
            variant="ghost"
            size="sm"
            data-testid="empty-workspace-daemon-btn"
            className="h-9 rounded-xl px-3.5 text-muted-foreground hover:text-foreground"
            leadingIcon={<Server size={15} />}
            onClick={onOpenDaemonPage}
          >
            {t('emptyWorkspaceSwitchDaemon')}
          </Button>
        </div>
      </div>
    </div>
  );
}
