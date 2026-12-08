import { useCallback, useEffect, useMemo, useState } from 'react';
import {
  Bot,
  ChevronDown,
  ChevronRight,
  Monitor,
  Plus,
  RefreshCw,
  Trash2,
  User,
} from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Badge,
  Button,
  Card,
  Dialog,
  IconButton,
  List,
  ListDivider,
  ListItem,
  ProgressRing,
  useToast,
} from '@ride/ui';
import type { AgentView, BundleSyncState, MachineEntry, SyncedUiModule } from '@ride/sdk';
import { EngineRequiredNotice } from '../../components/EngineRequiredNotice';
import type { HostBridge } from '../../state/hostBridge';

export interface WorkspaceScreenProps {
  bridge: HostBridge;
  agents: AgentView[];
  selectedAgentId: string | null;
  uiModules: SyncedUiModule[];
  ready?: boolean;
  engineReady?: boolean;
  bundleSync?: BundleSyncState;
  onSelectAgentAndOpenChat: (agentId: string | null) => Promise<void>;
  onOpenModuleRoute: (bundle: string, mod: string, routePath: string) => void;
  onOpenDaemonPage?: () => void;
}

export function WorkspaceScreen({
  bridge,
  agents,
  selectedAgentId,
  uiModules,
  ready = true,
  engineReady = true,
  bundleSync = { phase: 'ready', has_engine: true, module_count: 0 },
  onSelectAgentAndOpenChat,
  onOpenModuleRoute,
  onOpenDaemonPage,
}: WorkspaceScreenProps) {
  const { t } = useTranslation();
  const { showToast } = useToast();

  const [expandedParents, setExpandedParents] = useState<Record<string, boolean>>({});
  const [deleteTarget, setDeleteTarget] = useState<AgentView | null>(null);
  const [deleting, setDeleting] = useState(false);

  const [machines, setMachines] = useState<MachineEntry[]>([]);
  const [machinesLoading, setMachinesLoading] = useState(false);
  const [machinesError, setMachinesError] = useState<string | null>(null);

  const personaMod = useMemo(
    () =>
      uiModules.find(
        (m) => m.module === 'ride-std-persona' || m.ui.routes.some((r) => r.path === '/persona'),
      ),
    [uiModules],
  );

  const { roots, childrenByParent } = useMemo(() => {
    const byId = new Map(agents.map((a) => [a.id, a]));
    const childMap = new Map<string, AgentView[]>();
    const rootList: AgentView[] = [];
    for (const agent of agents) {
      if (agent.parent_id && byId.has(agent.parent_id)) {
        const list = childMap.get(agent.parent_id) ?? [];
        list.push(agent);
        childMap.set(agent.parent_id, list);
      } else {
        rootList.push(agent);
      }
    }
    return { roots: rootList, childrenByParent: childMap };
  }, [agents]);

  const loadMachines = useCallback(async () => {
    if (!engineReady || !bridge.extHttp) return;
    setMachinesLoading(true);
    setMachinesError(null);
    try {
      const reply = await bridge.extHttp<{ machines?: MachineEntry[] }>(
        'machines',
        'GET',
        '/machines',
      );
      if (reply.status >= 200 && reply.status < 300) {
        const list = Array.isArray(reply.body?.machines) ? reply.body.machines : [];
        setMachines(list);
      } else {
        setMachines([]);
      }
    } catch (err) {
      setMachinesError(err instanceof Error ? err.message : String(err));
    } finally {
      setMachinesLoading(false);
    }
  }, [bridge, engineReady]);

  useEffect(() => {
    if (!engineReady) return;
    void loadMachines();
  }, [engineReady, loadMachines]);

  const handleConfirmDelete = async () => {
    if (!deleteTarget) return;
    setDeleting(true);
    try {
      await bridge.deleteAgent?.(deleteTarget.id);
      if (selectedAgentId === deleteTarget.id) {
        await onSelectAgentAndOpenChat(null);
      }
      setDeleteTarget(null);
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setDeleting(false);
    }
  };

  const renderAgentRow = (agent: AgentView, depth: number) => {
    const children = childrenByParent.get(agent.id) ?? [];
    const expanded = expandedParents[agent.id] ?? true;
    const isSelected = agent.id === selectedAgentId;

    return (
      <div key={agent.id}>
        <ListItem
          selected={isSelected}
          data-testid={`workspace-agent-${agent.id}`}
          onPress={() => void onSelectAgentAndOpenChat(agent.id)}
          style={{ paddingLeft: `${12 + depth * 22}px` }}
          leading={
            <div className="flex items-center gap-1">
              {children.length > 0 ? (
                <IconButton
                  label={expanded ? 'Collapse' : 'Expand'}
                  onClick={(e) => {
                    e.stopPropagation();
                    setExpandedParents((prev) => ({ ...prev, [agent.id]: !expanded }));
                  }}
                  className="size-7 rounded-lg"
                >
                  {expanded ? <ChevronDown size={15} /> : <ChevronRight size={15} />}
                </IconButton>
              ) : (
                <span className="inline-flex w-7 justify-center text-muted-foreground">
                  <Bot size={16} />
                </span>
              )}
            </div>
          }
          title={
            <div className="flex flex-wrap items-center gap-2">
              <span>{agent.name}</span>
              {agent.busy && <ProgressRing size={14} />}
              {agent.failed && <Badge variant="destructive">{t('toolFailed')}</Badge>}
              {agent.interrupted && <Badge variant="glass">{t('interrupted')}</Badge>}
            </div>
          }
          supporting={[agent.model, agent.state_label, ...agent.usage_parts, agent.time_label]
            .filter(Boolean)
            .join(' · ')}
          trailing={
            <div className="flex items-center gap-1">
              {personaMod && (
                <IconButton
                  label={t('agentSelf')}
                  data-testid={`open-persona-${agent.id}`}
                  onClick={(e) => {
                    e.stopPropagation();
                    void onSelectAgentAndOpenChat(agent.id).then(() => {
                      const route = personaMod.ui.routes[0]?.path ?? '/persona';
                      onOpenModuleRoute(personaMod.bundle, personaMod.module, route);
                    });
                  }}
                  className="size-8 rounded-lg"
                >
                  <User size={15} />
                </IconButton>
              )}
              <IconButton
                label={t('deleteAgent')}
                data-testid={`delete-agent-${agent.id}`}
                onClick={(e) => {
                  e.stopPropagation();
                  setDeleteTarget(agent);
                }}
                className="size-8 rounded-lg hover:bg-destructive/12 hover:text-destructive"
              >
                <Trash2 size={15} />
              </IconButton>
            </div>
          }
        />
        {children.length > 0 &&
          expanded &&
          children.map((child) => renderAgentRow(child, depth + 1))}
      </div>
    );
  };

  if (!engineReady) {
    return (
      <EngineRequiredNotice
        ready={ready}
        bundleSync={bundleSync}
        description={t('workspaceUnavailableDescription')}
        onOpenDaemonPage={onOpenDaemonPage ?? (() => {})}
        testId="workspace-engine-unavailable"
      />
    );
  }

  return (
    <div data-testid="workspace-screen" className="min-h-0 flex-1 overflow-y-auto p-4 sm:p-6">
      <div className="mx-auto flex w-full max-w-[960px] flex-col gap-5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <h1 className="m-0 text-xl font-semibold tracking-tight text-foreground">
            {t('navWorkspace')}
          </h1>
          <Button
            variant="filled"
            data-testid="workspace-new-chat-btn"
            onClick={() => void onSelectAgentAndOpenChat(null)}
          >
            <Plus size={16} />
            <span>{t('newAgent')}</span>
          </Button>
        </div>

        {/* Agents & Subagent Tree */}
        <Card variant="glass" className="flex flex-col gap-2.5 p-5">
          <div className="flex items-center justify-between">
            <h2 className="m-0 text-sm font-semibold text-foreground">
              {`${t('agents')} (${agents.length})`}
            </h2>
          </div>
          {roots.length === 0 ? (
            <div className="py-4 text-sm text-muted-foreground">{t('newAgentBlurb')}</div>
          ) : (
            <List>
              {roots.map((root, idx) => (
                <div key={root.id}>
                  {idx > 0 && <ListDivider />}
                  {renderAgentRow(root, 0)}
                </div>
              ))}
            </List>
          )}
        </Card>

        {/* Machine Nodes */}
        <Card variant="glass" className="flex flex-col gap-3 p-5">
          <div className="flex items-center justify-between">
            <div className="flex items-center gap-2">
              <Monitor size={17} className="text-primary" />
              <h2 className="m-0 text-sm font-semibold text-foreground">
                {t('toolMachinesList')}
              </h2>
            </div>
            <IconButton
              label={t('bundlesRefresh')}
              data-testid="refresh-machines-btn"
              onClick={() => void loadMachines()}
              className="size-8 rounded-lg"
            >
              <RefreshCw size={15} />
            </IconButton>
          </div>

          {machinesLoading && <ProgressRing size={20} />}
          {machinesError && <div className="text-sm text-destructive">{machinesError}</div>}
          {!machinesLoading && !machinesError && machines.length === 0 && (
            <div className="text-sm text-muted-foreground">{t('daemonLocal')}</div>
          )}
          {machines.length > 0 && (
            <div className="flex flex-col gap-2">
              {machines.map((m) => (
                <div
                  key={m.id}
                  data-testid={`machine-item-${m.id}`}
                  className="glass-subtle flex items-center justify-between rounded-xl px-3.5 py-2.5"
                >
                  <div>
                    <div className="text-sm font-medium text-foreground">
                      {m.name || m.host || m.id}
                    </div>
                    <div className="text-xs text-muted-foreground">
                      {[m.host, m.os, m.arch].filter(Boolean).join(' · ') || m.id}
                    </div>
                  </div>
                  <Badge variant={m.online ? 'success' : 'secondary'}>
                    {m.status || (m.online ? 'online' : 'offline')}
                  </Badge>
                </div>
              ))}
            </div>
          )}
        </Card>

        <Dialog
          open={deleteTarget !== null}
          onOpenChange={(open) => {
            if (!open) setDeleteTarget(null);
          }}
          title={t('deleteAgentTitle', { name: deleteTarget?.name ?? '' })}
          description={t('deleteAgentBody')}
          actions={
            <>
              <Button variant="ghost" onClick={() => setDeleteTarget(null)}>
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
      </div>
    </div>
  );
}
