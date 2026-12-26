import { useState } from 'react';
import { Bot, Plus, Settings, Trash2, X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Button,
  cn,
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuTrigger,
  Dialog,
  IconButton,
  MorphDrawer,
  ProgressRing,
} from '@ride/ui';
import type { AgentView } from '../shared/types';
import { SlotBadges } from './SlotBadges';

export interface AgentDrawerProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  agents: AgentView[];
  selectedAgentId: string | null;
  onSelectAgent: (agentId: string) => void;
  onNewAgent: () => void;
  onConfigureAgent?: (agent: AgentView) => void;
  onDeleteAgent?: (agent: AgentView) => Promise<void>;
  footerText?: string | null;
}

const PANEL_ID = 'ride-agent-drawer-panel';

export function AgentDrawer({
  open,
  onOpenChange,
  agents,
  selectedAgentId,
  onSelectAgent,
  onNewAgent,
  onConfigureAgent,
  onDeleteAgent,
  footerText,
}: AgentDrawerProps) {
  const { t } = useTranslation();
  const [deleteTarget, setDeleteTarget] = useState<AgentView | null>(null);
  const [deleting, setDeleting] = useState(false);
  const anyBusy = agents.some((a) => a.busy);
  const close = () => onOpenChange(false);

  const handleConfirmDelete = async () => {
    if (!deleteTarget || !onDeleteAgent) return;
    setDeleting(true);
    try {
      await onDeleteAgent(deleteTarget);
      setDeleteTarget(null);
    } catch {
      // Caller (useChatSession.deleteAgent) already surfaces the error toast.
    } finally {
      setDeleting(false);
    }
  };

  return (
    <>
    <MorphDrawer
      open={open}
      onOpenChange={onOpenChange}
      side="right"
      panelId={PANEL_ID}
      ariaLabel={t('agents')}
      triggerLabel={t('agents')}
      triggerIcon={<Bot size={20} strokeWidth={1.75} />}
      triggerIndicator={
        anyBusy ? (
          <span
            aria-hidden="true"
            data-testid="chat-agent-busy-dot"
            className="absolute top-1.5 right-1.5 size-2.5 rounded-full bg-primary ring-2 ring-background"
          />
        ) : undefined
      }
      defaultHeight={240}
      testIds={{
        scrim: 'agent-drawer-scrim',
        panel: 'agent-drawer-panel',
        trigger: 'chat-agent-drawer-trigger',
        content: 'agent-drawer-content',
      }}
    >
      <div className="flex items-center justify-between pl-3">
        <span className="flex items-center gap-2.5 text-base font-semibold tracking-tight">
          <Bot size={18} strokeWidth={1.75} className="shrink-0 text-primary" />
          <span>{t('agents')}</span>
          {agents.length > 0 && (
            <span className="font-mono text-xs font-medium text-muted-foreground tabular-nums">
              {agents.length}
            </span>
          )}
        </span>
        <IconButton
          variant="tonal"
          size="sm"
          label={t('close')}
          data-testid="agent-drawer-close"
          onClick={close}
          className="rounded-full"
        >
          <X size={16} />
        </IconButton>
      </div>

      <button
        type="button"
        data-testid="agent-drawer-new"
        data-drawer-initial-focus=""
        onClick={() => {
          close();
          onNewAgent();
        }}
        className="ride-pressable-row flex h-10 shrink-0 cursor-pointer items-center gap-2.5 rounded-2xl bg-glass-control px-3 text-sm font-medium text-foreground outline-none hover:bg-glass-control-hover focus-visible:ring-[3px] focus-visible:ring-ring/40"
      >
        <span className="inline-flex size-[18px] shrink-0 items-center justify-center text-primary">
          <Plus size={16} strokeWidth={1.75} />
        </span>
        <span className="flex-1 truncate text-left">{t('newAgent')}</span>
      </button>

      <div aria-hidden="true" className="mx-1 shrink-0 border-t border-glass-lead-line-subtle" />

      <nav aria-label={t('agents')} className="flex shrink-0 flex-col gap-1">
        {agents.length === 0 ? (
          <p className="m-0 px-3 py-2 text-xs text-muted-foreground">{t('noAgentsYet')}</p>
        ) : (
          agents.map((agent) => {
            const active = agent.id === selectedAgentId;
            const badges = agent.badges ?? [];
            const rowButton = (
              <button
                type="button"
                aria-current={active ? 'page' : undefined}
                data-testid={`agent-drawer-item-${agent.id}`}
                onClick={() => {
                  close();
                  onSelectAgent(agent.id);
                }}
                className={cn(
                  'ride-pressable-row flex w-full min-w-0 cursor-pointer items-center gap-2.5 rounded-2xl px-3 py-2 text-left outline-none select-none focus-visible:ring-[3px] focus-visible:ring-ring/40',
                  active
                    ? 'bg-primary/14 font-medium text-primary hover:bg-primary/20 dark:bg-primary/22 dark:hover:bg-primary/28'
                    : 'text-foreground/85',
                )}
              >
                <span className="inline-flex size-[18px] shrink-0 items-center justify-center">
                  {agent.busy ? (
                    <ProgressRing size={16} />
                  ) : (
                    <Bot
                      size={18}
                      strokeWidth={1.75}
                      className={active ? 'text-primary' : 'text-muted-foreground'}
                    />
                  )}
                </span>
                <span className="flex min-w-0 flex-1 flex-col">
                  <span className="truncate text-sm leading-tight">{agent.name}</span>
                  {(agent.model || badges.length > 0) && (
                    <span className="flex items-center gap-1.5 truncate text-[11px] text-muted-foreground">
                      {agent.model && <span className="truncate font-mono">{agent.model}</span>}
                      {badges.length > 0 && <SlotBadges badges={badges} />}
                    </span>
                  )}
                </span>
                {agent.failed ? (
                  <span
                    aria-hidden="true"
                    className="size-2 shrink-0 rounded-full bg-destructive"
                  />
                ) : agent.interrupted ? (
                  <span
                    aria-hidden="true"
                    className="size-2 shrink-0 rounded-full bg-amber-500"
                  />
                ) : null}
              </button>
            );
            return (
              <div key={agent.id}>
                {onConfigureAgent || onDeleteAgent ? (
                  <ContextMenu>
                    <ContextMenuTrigger render={rowButton} />
                    <ContextMenuContent>
                      {onConfigureAgent && (
                        <ContextMenuItem
                          data-testid={`configure-agent-${agent.id}`}
                          onClick={() => {
                            close();
                            onConfigureAgent(agent);
                          }}
                        >
                          <Settings size={14} />
                          <span>{t('configureAgent')}</span>
                        </ContextMenuItem>
                      )}
                      {onDeleteAgent && (
                        <ContextMenuItem
                          variant="destructive"
                          data-testid={`delete-agent-${agent.id}`}
                          onClick={() => setDeleteTarget(agent)}
                        >
                          <Trash2 size={14} />
                          <span>{t('deleteAgent')}</span>
                        </ContextMenuItem>
                      )}
                    </ContextMenuContent>
                  </ContextMenu>
                ) : (
                  rowButton
                )}
              </div>
            );
          })
        )}
      </nav>
      {footerText && (
        <div
          data-testid="agent-drawer-footer"
          className="px-3 pt-1 text-[11px] text-muted-foreground"
        >
          {footerText}
        </div>
      )}
    </MorphDrawer>

    <Dialog
      open={deleteTarget !== null}
      dismissible={!deleting}
      onOpenChange={(nextOpen) => {
        if (!nextOpen && !deleting) setDeleteTarget(null);
      }}
      title={t('deleteAgentTitle', { name: deleteTarget?.name ?? '' })}
      description={t('deleteAgentBody')}
      actions={
        <>
          <Button variant="tonal" disabled={deleting} onClick={() => setDeleteTarget(null)}>
            {t('cancel')}
          </Button>
          <Button
            variant="destructive"
            disabled={deleting}
            data-testid="confirm-delete-agent-btn"
            onClick={() => void handleConfirmDelete()}
          >
            {t('delete')}
          </Button>
        </>
      }
    >
      <div />
    </Dialog>
    </>
  );
}
