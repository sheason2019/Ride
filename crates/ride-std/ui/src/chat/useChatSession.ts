import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { peerRpc, subscribePeerStream } from '../shared/api';
import {
  EMPTY_LIVE_STATE,
  type AgentView,
  type ChromeSlotItem,
  type ConversationMove,
  type LiveState,
  type ModelView,
  type PromptView,
  type SlashCommand,
} from '../shared/types';

const EMPTY_ROW_SLOTS: Record<number, PromptView | null> = {};

export function useChatSession(
  showToast: (message: string, tone?: 'info' | 'success' | 'warning' | 'error') => void,
) {
  const [agents, setAgents] = useState<AgentView[]>([]);
  const [models, setModels] = useState<ModelView[]>([]);
  const [modelsLoaded, setModelsLoaded] = useState(false);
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
  const reselectingRef = useRef<string | null>(null);

  const selectedAgentRef = useRef<string | null>(null);
  selectedAgentRef.current = selectedAgentId;

  const prevAgentCountRef = useRef<{ agentId: string | null; count: number }>({
    agentId: null,
    count: 0,
  });
  const rowCount = selectedAgentId ? liveState.row_count : 0;
  const rowCountRef = useRef(rowCount);
  rowCountRef.current = rowCount;
  const rowSlots = rowCache.agentId === selectedAgentId ? rowCache.slots : EMPTY_ROW_SLOTS;
  const rowSlotsRef = useRef(rowSlots);
  rowSlotsRef.current = rowSlots;

  const selectAgent = useCallback(async (agentId: string | null, opts?: { silent?: boolean }) => {
    if (agentId === null) {
      await peerRpc({ op: 'unselect' });
      prevAgentCountRef.current = { agentId: null, count: 0 };
      setSelectedAgentId(null);
      setLiveState(EMPTY_LIVE_STATE);
      setRowCache({ agentId: null, slots: EMPTY_ROW_SLOTS });
      inFlightRef.current.clear();
      queuedRef.current.clear();
      setTick((p) => ({ seq: p.seq + 1, step: 'Whole' }));
      return;
    }
    await peerRpc({ op: 'select', agent_id: agentId });
    const preserveCache = Boolean(opts?.silent && selectedAgentRef.current === agentId);
    if (!preserveCache) {
      prevAgentCountRef.current = { agentId, count: 0 };
      setRowCache({ agentId, slots: EMPTY_ROW_SLOTS });
    }
    setSelectedAgentId(agentId);
    inFlightRef.current.clear();
    queuedRef.current.clear();
    setTick((p) => ({ seq: p.seq + 1, step: 'Whole' }));
  }, []);

  const deleteAgent = useCallback(
    async (agent: AgentView) => {
      try {
        const removed = await peerRpc<string>({ op: 'delete_agent', id: agent.id });
        const currentId = selectedAgentRef.current;
        if (currentId && (currentId === agent.id || currentId === removed)) {
          await selectAgent(null);
        }
      } catch (err) {
        showToast(err instanceof Error ? err.message : String(err), 'error');
        throw err;
      }
    },
    [selectAgent, showToast],
  );

  useEffect(() => {
    let alive = true;
    const unsubStream = subscribePeerStream((msg, reconnected) => {
      if (!alive || !msg) return;
      if (reconnected) {
        const heldId = selectedAgentRef.current;
        if (heldId) {
          reselectingRef.current = heldId;
          void selectAgent(heldId, { silent: true })
            .catch(async () => {
              await new Promise((r) => setTimeout(r, 150));
              if (alive && selectedAgentRef.current === heldId) {
                await selectAgent(heldId, { silent: true });
              }
            })
            .catch((err: unknown) => {
              if (alive && selectedAgentRef.current === heldId) {
                showToast(err instanceof Error ? err.message : String(err), 'error');
                setSelectedAgentId(null);
                setLiveState(EMPTY_LIVE_STATE);
                setRowCache({ agentId: null, slots: EMPTY_ROW_SLOTS });
              }
            })
            .finally(() => {
              if (reselectingRef.current === heldId) {
                reselectingRef.current = null;
              }
            });
        }
      }
      if (msg.type === 'agents') {
        const nextAgents = msg.data ?? [];
        setAgents(nextAgents);
        const cur = selectedAgentRef.current;
        if (cur && reselectingRef.current === null && !nextAgents.some((a) => a.id === cur)) {
          void selectAgent(null);
        }
      } else if (msg.type === 'models') {
        setModels(msg.data ?? []);
        setModelsLoaded(true);
      } else if (msg.type === 'commands') {
        setCommands(msg.data ?? []);
      } else if (msg.type === 'chrome') {
        setChromeSlots(msg.data ?? []);
      } else if (msg.type === 'conversation_step') {
        if (!msg.selected && reselectingRef.current !== null) {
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
          nextRowCount === nextLive.row_count ? nextLive : { ...nextLive, row_count: nextRowCount },
        );
        setTick((prev) => ({ seq: prev.seq + 1, step }));
      } else if (msg.type === 'error' && msg.error?.message) {
        showToast(msg.error.message, 'error');
      }
    });

    return () => {
      alive = false;
      unsubStream();
    };
  }, [selectAgent, showToast]);

  const fetchRow: (targetAgent: string, idx: number) => void = useCallback(
    (targetAgent, idx) => {
      if (idx < 0) return;
      if (inFlightRef.current.has(idx)) {
        queuedRef.current.add(idx);
        return;
      }
      inFlightRef.current.add(idx);
      void peerRpc<PromptView | null>({ op: 'prompt_at', agent_id: targetAgent, index: idx })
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
          if (idx >= rowCountRef.current - 1) {
            setTrailingSlotRev((prev) => prev + 1);
          }
          if (queuedRef.current.delete(idx)) {
            fetchRow(targetAgent, idx);
          }
        })
        .catch((err: unknown) => {
          inFlightRef.current.delete(idx);
          console.warn('prompt_at failed', { agentId: targetAgent, index: idx, err });
          if (selectedAgentRef.current !== targetAgent) {
            queuedRef.current.delete(idx);
            return;
          }
          if (queuedRef.current.delete(idx)) {
            fetchRow(targetAgent, idx);
          }
        });
    },
    [],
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
      const prevMeta = prevAgentCountRef.current;
      const needsPrune = prevMeta.agentId !== selectedAgentId || rowCount < prevMeta.count;
      prevAgentCountRef.current = { agentId: selectedAgentId, count: rowCount };
      if (needsPrune) {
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
      }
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
      const slots = rowSlotsRef.current;
      const indicesToFetch = new Set<number>(visibleIndices);
      indicesToFetch.add(rowCount - 1);
      for (const idx of indicesToFetch) {
        if (idx in slots || inFlightRef.current.has(idx)) continue;
        fetchRow(selectedAgentId, idx);
      }
    },
    [selectedAgentId, rowCount, fetchRow],
  );

  const selectedAgent = useMemo(
    () => agents.find((a) => a.id === selectedAgentId) ?? null,
    [agents, selectedAgentId],
  );

  return {
    rpc: peerRpc,
    agents,
    models,
    modelsLoaded,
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
