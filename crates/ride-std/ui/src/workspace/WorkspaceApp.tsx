import { useCallback, useEffect, useMemo, useState } from 'react';
import {
  Bot,
  ChevronDown,
  Monitor,
  RefreshCw,
  Trash2,
  User,
} from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Badge,
  Button,
  Dialog,
  IconButton,
  List,
  ListDivider,
  ListItem,
  PageTransition,
  ProgressRing,
  SafeArea,
  useToast,
} from '@ride/ui';
import type { RideModuleSdk, SlotEntry } from '@ride/sdk';
import {
  ACTIVE_AGENT_TOPIC,
  CHAT_ACTION_SLOT_ID,
  CLIENT_RPC_TARGET,
  CLIENT_STREAM_CHANNEL,
  type AgentView,
  type ClientSnapshot,
  type ClientStreamPayload,
  type MachineEntry,
} from '../shared/types';

export function WorkspaceApp({ sdk }: { sdk: RideModuleSdk }) {
  const { t, i18n } = useTranslation();
  const { showToast } = useToast();

  const [agents, setAgents] = useState<AgentView[]>([]);
  const [selectedAgentId, setSelectedAgentId] = useState<string | null>(null);
  const [expandedParents, setExpandedParents] = useState<Record<string, boolean>>({});
  const [deleteTarget, setDeleteTarget] = useState<AgentView | null>(null);
  const [deleting, setDeleting] = useState(false);

  const [machines, setMachines] = useState<MachineEntry[]>([]);
  const [machinesLoading, setMachinesLoading] = useState(false);
  const [machinesError, setMachinesError] = useState<string | null>(null);
  const [actionSlots, setActionSlots] = useState<SlotEntry[]>([]);

  const loadMachines = useCallback(async () => {
    setMachinesLoading(true);
    setMachinesError(null);
    try {
      const reply = await sdk.ext.http<{ machines?: MachineEntry[] }>({
        bundle: 'ride-std',
        module: 'ride-std-dispatch-server',
        method: 'GET',
        path: '/machines',
      });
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
  }, [sdk]);

  useEffect(() => {
    let alive = true;
    void sdk.rpc
      .call<ClientSnapshot>({ ...CLIENT_RPC_TARGET, request: { op: 'snapshot' } })
      .then((snap) => {
        if (!alive || !snap) return;
        setAgents(snap.agents ?? []);
        setSelectedAgentId(snap.selected ?? null);
      })
      .catch(() => {});

    void sdk.slots
      ?.list(CHAT_ACTION_SLOT_ID)
      .then((entries) => {
        if (alive) setActionSlots(entries);
      })
      .catch(() => {});

    const unsubStream = sdk.stream?.subscribe<ClientStreamPayload>(
      { ...CLIENT_RPC_TARGET, channel: CLIENT_STREAM_CHANNEL },
      (ev) => {
        if (!alive || !ev.payload) return;
        if (ev.payload.type === 'agents') {
          setAgents(ev.payload.data ?? []);
        } else if (ev.payload.type === 'conversation_step') {
          setSelectedAgentId(ev.payload.selected ?? null);
        }
      },
    );

    const unsubTopic = sdk.topics.subscribe<string | null>(ACTIVE_AGENT_TOPIC, (id) => {
      if (alive) setSelectedAgentId(id ?? null);
    });

    void loadMachines();

    return () => {
      alive = false;
      unsubStream?.();
      unsubTopic();
    };
  }, [sdk, loadMachines]);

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

  const selectAndOpenChat = useCallback(
    async (agentId: string | null) => {
      if (agentId) {
        await sdk.rpc.call({
          ...CLIENT_RPC_TARGET,
          request: { op: 'select', agent_id: agentId },
        });
      } else {
        await sdk.rpc.call({ ...CLIENT_RPC_TARGET, request: { op: 'unselect' } });
      }
      setSelectedAgentId(agentId);
      await sdk.topics.publish(ACTIVE_AGENT_TOPIC, agentId).catch(() => {});
      await sdk.navigation.navigateModule('ride-std', 'ride-std-chat', '/chat');
    },
    [sdk],
  );

  useEffect(() => {
    sdk.layout.topBar?.setTopBar({
      title: t('navWorkspace'),
      primaryAction: { id: 'workspace:new', label: t('newAgent'), icon: 'plus' },
    });
  }, [sdk, t]);

  useEffect(() => () => sdk.layout.topBar?.setTopBar(null), [sdk]);

  useEffect(
    () =>
      sdk.layout.topBar?.onTopAction((actionId) => {
        if (actionId === 'workspace:new') {
          void selectAndOpenChat(null);
        }
      }),
    [sdk, selectAndOpenChat],
  );

  const handleConfirmDelete = async () => {
    if (!deleteTarget) return;
    setDeleting(true);
    try {
      await sdk.rpc.call({
        ...CLIENT_RPC_TARGET,
        request: { op: 'delete_agent', id: deleteTarget.id },
      });
      if (selectedAgentId === deleteTarget.id) {
        setSelectedAgentId(null);
        await sdk.topics.publish(ACTIVE_AGENT_TOPIC, null).catch(() => {});
      }
      setDeleteTarget(null);
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setDeleting(false);
    }
  };

  const slotTitle = (slot: SlotEntry) => {
    const lang = (i18n?.language ?? 'en').toLowerCase();
    const base = lang.split(/[-_]/)[0];
    return slot.title_i18n?.[lang] ?? slot.title_i18n?.[base] ?? slot.title;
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
          onPress={() => void selectAndOpenChat(agent.id)}
          style={{ paddingLeft: `${12 + depth * 22}px` }}
          leading={
            <div className="flex items-center gap-1">
              {children.length > 0 ? (
                <IconButton
                  variant="ghost"
                  size="xs"
                  data-no-row-scale
                  label={expanded ? 'Collapse' : 'Expand'}
                  onClick={(e) => {
                    e.stopPropagation();
                    setExpandedParents((prev) => ({ ...prev, [agent.id]: !expanded }));
                  }}
                >
                  <span
                    className="inline-flex items-center justify-center transition-transform duration-200 motion-reduce:transition-none"
                    style={{ transform: expanded ? 'rotate(0deg)' : 'rotate(-90deg)' }}
                  >
                    <ChevronDown size={15} />
                  </span>
                </IconButton>
              ) : (
                <span className="inline-flex size-8 items-center justify-center text-muted-foreground">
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
              {actionSlots.map((slot) => (
                <IconButton
                  variant="ghost"
                  size="xs"
                  data-no-row-scale
                  key={`${slot.bundle}/${slot.module}:${slot.route}`}
                  label={slotTitle(slot)}
                  data-testid={`open-slot-${slot.module}-${agent.id}`}
                  onClick={(e) => {
                    e.stopPropagation();
                    void sdk.topics.publish(ACTIVE_AGENT_TOPIC, agent.id).catch(() => {});
                    void sdk.navigation.navigateModule(slot.bundle, slot.module, slot.route, {
                      agentId: agent.id,
                    });
                  }}
                >
                  <User size={15} />
                </IconButton>
              ))}
              <IconButton
                variant="ghost"
                size="xs"
                data-no-row-scale
                label={t('deleteAgent')}
                data-testid={`delete-agent-${agent.id}`}
                onClick={(e) => {
                  e.stopPropagation();
                  setDeleteTarget(agent);
                }}
              >
                <Trash2 size={15} />
              </IconButton>
            </div>
          }
        />
        {children.length > 0 && (
          <PageTransition transitionKey={expanded ? 'open' : 'closed'} variant="drill">
            {expanded && children.map((child) => renderAgentRow(child, depth + 1))}
          </PageTransition>
        )}
      </div>
    );
  };

  return (
    <SafeArea
      minimum={{ top: 'calc(var(--ride-chrome-top, 72px) + var(--inset-top, 0px))' }}
      className="flex h-full min-h-0 min-w-0 flex-1 flex-col overflow-x-hidden"
    >
    <div
      data-testid="workspace-screen"
      className="min-h-0 min-w-0 flex-1 overflow-x-hidden overflow-y-auto px-4 pt-4 pb-8 sm:pt-6"
    >
      <div className="mx-auto flex w-full max-w-[760px] flex-col gap-5">
        <div
          data-testid="workspace-pane"
          className="glass-pane-mosaic overflow-hidden rounded-2xl"
        >
          <section
            data-testid="workspace-agents-pane"
            className="glass-mosaic-card flex flex-col gap-2.5 px-5 py-4"
          >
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
          </section>

          <section
            data-testid="workspace-machines-pane"
            className="glass-mosaic-card flex flex-col gap-3 border-t border-glass-lead-line px-5 py-4"
          >
            <div className="flex items-center justify-between">
              <div className="flex items-center gap-2">
                <Monitor size={17} className="text-primary" />
                <h2 className="m-0 text-sm font-semibold text-foreground">
                  {t('toolMachinesList')}
                </h2>
              </div>
              <IconButton
                variant="ghost"
                size="xs"
                label={t('bundlesRefresh')}
                data-testid="refresh-machines-btn"
                onClick={() => void loadMachines()}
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
              <div className="flex flex-col divide-y divide-glass-lead-line-subtle">
                {machines.map((m) => (
                  <div
                    key={m.id}
                    data-testid={`machine-item-${m.id}`}
                    className="flex items-center justify-between px-3.5 py-2.5"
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
          </section>
        </div>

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
    </SafeArea>
  );
}
