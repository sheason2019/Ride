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
  Button,
  Card,
  Chip,
  Dialog,
  IconButton,
  List,
  ListDivider,
  ListItem,
  ProgressRing,
  useToast,
} from '@ride/ui';
import type { AgentView, MachineEntry, SyncedUiModule } from '@ride/sdk';
import type { HostBridge } from '../../state/hostBridge';

export interface WorkspaceScreenProps {
  bridge: HostBridge;
  agents: AgentView[];
  selectedAgentId: string | null;
  uiModules: SyncedUiModule[];
  onSelectAgentAndOpenChat: (agentId: string | null) => Promise<void>;
  onOpenModuleRoute: (bundle: string, mod: string, routePath: string) => void;
}

export function WorkspaceScreen({
  bridge,
  agents,
  selectedAgentId,
  uiModules,
  onSelectAgentAndOpenChat,
  onOpenModuleRoute,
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
    () => uiModules.find((m) => m.module === 'ride-std-persona' || m.ui.routes.some((r) => r.path === '/persona')),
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
    if (!bridge.extHttp) return;
    setMachinesLoading(true);
    setMachinesError(null);
    try {
      const reply = await bridge.extHttp<{ machines?: MachineEntry[] }>('machines', 'GET', '/machines');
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
  }, [bridge]);

  useEffect(() => {
    void loadMachines();
  }, [loadMachines]);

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
            <div style={{ display: 'flex', alignItems: 'center', gap: '4px' }}>
              {children.length > 0 ? (
                <IconButton
                  label={expanded ? 'Collapse' : 'Expand'}
                  onClick={(e) => {
                    e.stopPropagation();
                    setExpandedParents((prev) => ({ ...prev, [agent.id]: !expanded }));
                  }}
                  style={{ width: '28px', height: '28px', minWidth: '28px', minHeight: '28px' }}
                >
                  {expanded ? <ChevronDown size={16} /> : <ChevronRight size={16} />}
                </IconButton>
              ) : (
                <span style={{ width: '28px', display: 'inline-flex', justifyContent: 'center' }}>
                  <Bot size={16} />
                </span>
              )}
            </div>
          }
          title={
            <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
              <span>{agent.name}</span>
              {agent.busy && <ProgressRing size={14} />}
              {agent.failed && (
                <Chip variant="assist" style={{ color: 'var(--md-sys-color-error)' }}>
                  {t('toolFailed')}
                </Chip>
              )}
              {agent.interrupted && <Chip variant="assist">{t('interrupted')}</Chip>}
            </div>
          }
          supporting={[agent.model, agent.state_label, ...agent.usage_parts, agent.time_label]
            .filter(Boolean)
            .join(' · ')}
          trailing={
            <div style={{ display: 'flex', alignItems: 'center', gap: '4px' }}>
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
                >
                  <User size={16} />
                </IconButton>
              )}
              <IconButton
                label={t('deleteAgent')}
                data-testid={`delete-agent-${agent.id}`}
                onClick={(e) => {
                  e.stopPropagation();
                  setDeleteTarget(agent);
                }}
              >
                <Trash2 size={16} />
              </IconButton>
            </div>
          }
        />
        {children.length > 0 && expanded && children.map((child) => renderAgentRow(child, depth + 1))}
      </div>
    );
  };

  return (
    <div
      data-testid="workspace-screen"
      style={{
        maxWidth: '920px',
        width: '100%',
        marginInline: 'auto',
        display: 'flex',
        flexDirection: 'column',
        gap: '20px',
      }}
    >
      <div
        style={{
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: '12px',
          flexWrap: 'wrap',
        }}
      >
        <h1 style={{ margin: 0, fontSize: 'var(--md-sys-typescale-headline-small-size)', fontWeight: 500 }}>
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
      <Card variant="filled" style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
        <div
          style={{
            fontSize: 'var(--md-sys-typescale-title-medium-size)',
            fontWeight: 500,
          }}
        >
          {`${t('agents')} (${agents.length})`}
        </div>
        {roots.length === 0 ? (
          <div style={{ paddingBlock: '16px', color: 'var(--md-sys-color-on-surface-variant)' }}>
            {t('newAgentBlurb')}
          </div>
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
      <Card variant="outlined" style={{ display: 'flex', flexDirection: 'column', gap: '12px' }}>
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between' }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
            <Monitor size={18} />
            <span style={{ fontSize: 'var(--md-sys-typescale-title-medium-size)', fontWeight: 500 }}>
              {t('toolMachinesList')}
            </span>
          </div>
          <IconButton
            label={t('bundlesRefresh')}
            data-testid="refresh-machines-btn"
            onClick={() => void loadMachines()}
          >
            <RefreshCw size={16} />
          </IconButton>
        </div>

        {machinesLoading && <ProgressRing size={20} />}
        {machinesError && (
          <div style={{ fontSize: '13px', color: 'var(--md-sys-color-error)' }}>{machinesError}</div>
        )}
        {!machinesLoading && !machinesError && machines.length === 0 && (
          <div style={{ fontSize: '13px', color: 'var(--md-sys-color-on-surface-variant)' }}>
            {t('daemonLocal')}
          </div>
        )}
        {machines.length > 0 && (
          <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
            {machines.map((m) => (
              <div
                key={m.id}
                data-testid={`machine-item-${m.id}`}
                style={{
                  display: 'flex',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  padding: '10px 12px',
                  borderRadius: '12px',
                  background: 'var(--md-sys-color-surface-container-low)',
                }}
              >
                <div>
                  <div style={{ fontWeight: 500 }}>{m.name || m.host || m.id}</div>
                  <div style={{ fontSize: '12px', color: 'var(--md-sys-color-on-surface-variant)' }}>
                    {[m.host, m.os, m.arch].filter(Boolean).join(' · ') || m.id}
                  </div>
                </div>
                <Chip variant="assist" selected={Boolean(m.online)}>
                  {m.status || (m.online ? 'online' : 'offline')}
                </Chip>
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
            <Button variant="text" onClick={() => setDeleteTarget(null)}>
              {t('cancel')}
            </Button>
            <Button
              variant="filled"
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
  );
}
