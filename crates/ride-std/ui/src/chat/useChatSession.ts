import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { RideModuleSdk } from '@ride/sdk';
import {
  CLIENT_RPC_TARGET,
  CLIENT_STREAM_CHANNEL,
  EMPTY_LIVE_STATE,
  type AgentView,
  type ChromeSlotItem,
  type ClientStreamPayload,
  type ConversationMove,
  type LiveState,
  type ModelView,
  type PromptView,
  type SlashCommand,
} from '../shared/types';

const EMPTY_ROW_SLOTS: Record<number, PromptView | null> = {};

export function useChatSession(
  sdk: RideModuleSdk,
  showToast: (message: string, tone?: 'info' | 'success' | 'warning' | 'error') => void,
) {
  const [agents, setAgents] = useState<AgentView[]>([]);
  const [models, setModels] = useState<ModelView[]>([]);
  const [commands, setCommands] = useState<SlashCommand[]>([]);
  const [chromeSlots, setChromeSlots] = useState<ChromeSlotItem[]>([]);
  const [selectedAgentId, setSelectedAgentId] = useState<string | null>(null);
  const [liveState, setLiveState] = useState<LiveState>(EMPTY_LIVE_STATE);
  const [tick, setTick] = useState<{ seq: number; step: ConversationMove }>({
    seq: 0,
    step: 'Whole',
  });
  const [rowCache, setRowCache] = useState<{
    agentId: string | null;
    slots: Record<number, PromptView | null>;
  }>({ agentId: null, slots: EMPTY_ROW_SLOTS });
  const [trailingSlotRev, setTrailingSlotRev] = useState(0);
  const inFlightRef = useRef<Set<number>>(new Set());
  const queuedRef = useRef<Set<number>>(new Set());

  const selectedAgentRef = useRef<string | null>(null);
  selectedAgentRef.current = selectedAgentId;

  const rowCount = selectedAgentId ? liveState.row_count : 0;
  const rowSlots = rowCache.agentId === selectedAgentId ? rowCache.slots : EMPTY_ROW_SLOTS;

  const rpc = useCallback(
    <T = unknown,>(request: unknown) =>
      sdk.rpc.call<T>({ ...CLIENT_RPC_TARGET, request }),
    [sdk],
  );

  const selectAgent = useCallback(
    async (agentId: string | null) => {
      if (agentId === null) {
        await rpc({ op: 'unselect' });
        setSelectedAgentId(null);
        setLiveState(EMPTY_LIVE_STATE);
        setRowCache({ agentId: null, slots: EMPTY_ROW_SLOTS });
        inFlightRef.current.clear();
        queuedRef.current.clear();
        setTick((p) => ({ seq: p.seq + 1, step: 'Whole' }));
        return;
      }
      await rpc({ op: 'select', agent_id: agentId });
      setSelectedAgentId(agentId);
      setRowCache({ agentId, slots: EMPTY_ROW_SLOTS });
      inFlightRef.current.clear();
      queuedRef.current.clear();
      setTick((p) => ({ seq: p.seq + 1, step: 'Whole' }));
    },
    [rpc],
  );

  const deleteAgent = useCallback(
    async (agent: AgentView) => {
      try {
        const removed = await rpc<string>({ op: 'delete_agent', id: agent.id });
        const currentId = selectedAgentRef.current;
        if (currentId && (currentId === agent.id || currentId === removed)) {
          await selectAgent(null);
        }
      } catch (err) {
        showToast(err instanceof Error ? err.message : String(err), 'error');
        throw err;
      }
    },
    [rpc, selectAgent, showToast],
  );

  useEffect(() => {
    let alive = true;
    let activeStreamSubId: string | null = null;
    let reselectingId: string | null = null;
    const unsubStream = sdk.stream?.subscribe<ClientStreamPayload>(
      { ...CLIENT_RPC_TARGET, channel: CLIENT_STREAM_CHANNEL },
      (ev) => {
        if (!alive || !ev.payload) return;
        if (ev.subscription_id) {
          if (activeStreamSubId !== null && ev.subscription_id !== activeStreamSubId) {
            activeStreamSubId = ev.subscription_id;
            const heldId = selectedAgentRef.current;
            if (heldId) {
              reselectingId = heldId;
              void selectAgent(heldId)
                .catch(async () => {
                  await new Promise((r) => setTimeout(r, 150));
                  if (alive && selectedAgentRef.current === heldId) {
                    await selectAgent(heldId);
                  }
                })
                .catch(() => {
                  if (alive && selectedAgentRef.current === heldId) {
                    setSelectedAgentId(null);
                    setLiveState(EMPTY_LIVE_STATE);
                    setRowCache({ agentId: null, slots: EMPTY_ROW_SLOTS });
                  }
                })
                .finally(() => {
                  if (reselectingId === heldId) {
                    reselectingId = null;
                  }
                });
            }
          } else if (activeStreamSubId === null) {
            activeStreamSubId = ev.subscription_id;
          }
        }
        const msg = ev.payload;
        if (msg.type === 'agents') {
          const nextAgents = msg.data ?? [];
          setAgents(nextAgents);
          const cur = selectedAgentRef.current;
          if (cur && !nextAgents.some((a) => a.id === cur)) {
            void selectAgent(null);
          }
        } else if (msg.type === 'models') {
          setModels(msg.data ?? []);
        } else if (msg.type === 'commands') {
          setCommands(msg.data ?? []);
        } else if (msg.type === 'chrome') {
          setChromeSlots(msg.data ?? []);
        } else if (msg.type === 'conversation_step') {
          if (!msg.selected && reselectingId !== null) {
            return;
          }
          const step = msg.step ?? 'Whole';
          const nextLive = msg.live ?? EMPTY_LIVE_STATE;
          const nextRowCount =
            typeof step === 'object' && 'Rows' in step && typeof step.Rows.listing === 'number'
              ? step.Rows.listing
              : nextLive.row_count;
          setSelectedAgentId(msg.selected ?? null);
          setLiveState(
            nextRowCount === nextLive.row_count
              ? nextLive
              : { ...nextLive, row_count: nextRowCount },
          );
          setTick((prev) => ({ seq: prev.seq + 1, step }));
        } else if (msg.type === 'error' && msg.error?.message) {
          showToast(msg.error.message, 'error');
        }
      },
    );

    return () => {
      alive = false;
      unsubStream?.();
    };
  }, [sdk, selectAgent, showToast]);

  const fetchRow: (targetAgent: string, idx: number) => void = useCallback(
    (targetAgent, idx) => {
      if (idx < 0) return;
      if (inFlightRef.current.has(idx)) {
        queuedRef.current.add(idx);
        return;
      }
      inFlightRef.current.add(idx);
      void rpc<PromptView | null>({ op: 'prompt_at', agent_id: targetAgent, index: idx })
        .then((row) => {
          inFlightRef.current.delete(idx);
          if (selectedAgentRef.current !== targetAgent) {
            queuedRef.current.delete(idx);
            return;
          }
          setRowCache((prev) => ({
            agentId: targetAgent,
            slots: {
              ...(prev.agentId === targetAgent ? prev.slots : EMPTY_ROW_SLOTS),
              [idx]: row ?? null,
            },
          }));
          setTrailingSlotRev((prev) => prev + 1);
          if (queuedRef.current.delete(idx)) {
            fetchRow(targetAgent, idx);
          }
        })
        .catch(() => {
          inFlightRef.current.delete(idx);
          if (selectedAgentRef.current !== targetAgent) {
            queuedRef.current.delete(idx);
            return;
          }
          if (queuedRef.current.delete(idx)) {
            fetchRow(targetAgent, idx);
          }
        });
    },
    [rpc],
  );

  useEffect(() => {
    inFlightRef.current.clear();
    queuedRef.current.clear();
  }, [selectedAgentId]);

  const syncRowsForTick = useCallback(
    (visibleIndices: Iterable<number>) => {
      if (!selectedAgentId) return;
      const step = tick.step;
      const isMoved = typeof step === 'object' && 'Rows' in step;
      setRowCache((prev) => {
        const currentSlots = prev.agentId === selectedAgentId ? prev.slots : EMPTY_ROW_SLOTS;
        let pruned = prev.agentId !== selectedAgentId;
        const next: Record<number, PromptView | null> = {};
        for (const [k, v] of Object.entries(currentSlots)) {
          const idx = Number(k);
          if (idx < rowCount) {
            next[idx] = v;
          } else {
            pruned = true;
          }
        }
        return pruned ? { agentId: selectedAgentId, slots: next } : prev;
      });
      if (rowCount <= 0) return;

      if (step === 'Whole') {
        const toRefresh = new Set<number>([rowCount - 1]);
        for (const idx of visibleIndices) {
          if (idx < rowCount) {
            toRefresh.add(idx);
          }
        }
        for (const idx of toRefresh) {
          fetchRow(selectedAgentId, idx);
        }
        return;
      }
      if (isMoved) {
        for (const idx of step.Rows.changed) {
          if (idx >= 0 && idx < rowCount) {
            fetchRow(selectedAgentId, idx);
          }
        }
        return;
      }
      if (step === 'Live') {
        fetchRow(selectedAgentId, rowCount - 1);
      }
    },
    [tick, rowCount, selectedAgentId, fetchRow],
  );

  const ensureVisibleRowsLoaded = useCallback(
    (visibleIndices: Iterable<number>) => {
      if (!selectedAgentId || rowCount <= 0) return;
      const indicesToFetch = new Set<number>(visibleIndices);
      indicesToFetch.add(rowCount - 1);
      for (const idx of indicesToFetch) {
        if (idx in rowSlots || inFlightRef.current.has(idx)) continue;
        fetchRow(selectedAgentId, idx);
      }
    },
    [selectedAgentId, rowCount, rowSlots, fetchRow],
  );

  const selectedAgent = useMemo(
    () => agents.find((a) => a.id === selectedAgentId) ?? null,
    [agents, selectedAgentId],
  );

  return {
    rpc,
    agents,
    models,
    commands,
    chromeSlots,
    selectedAgentId,
    selectedAgentRef,
    selectedAgent,
    liveState,
    tick,
    rowCount,
    rowSlots,
    trailingSlotRev,
    selectAgent,
    deleteAgent,
    syncRowsForTick,
    ensureVisibleRowsLoaded,
  };
}
