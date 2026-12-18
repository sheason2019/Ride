import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useVirtualizer } from '@tanstack/react-virtual';
import { ArrowDown, Sparkles, User } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Button,
  PageTransition,
  SafeArea,
  Skeleton,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
  TopFab,
  useToast,
} from '@ride/ui';
import { mediaAssetUrl, type RideModuleSdk, type SlotEntry } from '@ride/sdk';
import {
  ACTIVE_AGENT_TOPIC,
  CHAT_ACTION_SLOT_ID,
  CLIENT_RPC_TARGET,
  CLIENT_STREAM_CHANNEL,
  EMPTY_LIVE_STATE,
  uint8ArrayToBase64,
  type AgentView,
  type ClientSnapshot,
  type ClientStreamPayload,
  type ConversationMove,
  type LiveState,
  type ModelView,
  type PromptView,
  type SlashAnswer,
  type SlashCommand,
} from '../shared/types';
import { AgentActivityFooter, deriveAgentActivityPhase } from './AgentActivityFooter';
import { AgentDrawer } from './AgentDrawer';
import { ChatNavDrawer } from './ChatNavDrawer';
import { ChatRow } from './ChatRow';
import { Composer, type ComposerAttachment } from './Composer';
import { QueuedMessagesCard } from './QueuedMessagesCard';
import { L2TopBar } from '../shared/L2TopBar';

const DEFAULT_ESTIMATED_ROW_HEIGHT = 120;

export function ChatApp({ sdk }: { sdk: RideModuleSdk }) {
  const { t, i18n } = useTranslation();
  const { showToast } = useToast();
  const scrollContainerRef = useRef<HTMLDivElement>(null);
  const atEndRef = useRef(true);
  const [showScrollBottom, setShowScrollBottom] = useState(false);

  const [agents, setAgents] = useState<AgentView[]>([]);
  const [models, setModels] = useState<ModelView[]>([]);
  const [commands, setCommands] = useState<SlashCommand[]>([]);
  const [selectedAgentId, setSelectedAgentId] = useState<string | null>(null);
  const [liveState, setLiveState] = useState<LiveState>(EMPTY_LIVE_STATE);
  const [tick, setTick] = useState<{ seq: number; step: ConversationMove }>({
    seq: 0,
    step: { kind: 'whole' },
  });

  const [rowCount, setRowCount] = useState(0);
  const [rowSlots, setRowSlots] = useState<Record<number, PromptView | null>>({});
  const inFlightRef = useRef<Set<number>>(new Set());
  const queuedRef = useRef<Set<number>>(new Set());

  const [openActivity, setOpenActivity] = useState<Record<string, boolean>>({});
  const [composerText, setComposerText] = useState('');
  const [attachments, setAttachments] = useState<ComposerAttachment[]>([]);
  const [uploading, setUploading] = useState(false);
  const [sending, setSending] = useState(false);
  const [draftModel, setDraftModel] = useState('');
  const [draftEffort, setDraftEffort] = useState<string | null>(null);
  const [pendingModelChange, setPendingModelChange] = useState<{
    agentId: string;
    model?: string;
    effort?: string | null;
  } | null>(null);

  const [navDrawerOpen, setNavDrawerOpen] = useState(false);
  const [agentDrawerOpen, setAgentDrawerOpen] = useState(false);
  const [screenDragging, setScreenDragging] = useState(false);
  const [actionSlots, setActionSlots] = useState<SlotEntry[]>([]);

  const selectedAgentRef = useRef<string | null>(null);
  selectedAgentRef.current = selectedAgentId;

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
        setSending(false);
        setLiveState(EMPTY_LIVE_STATE);
        setRowCount(0);
        setRowSlots({});
        inFlightRef.current.clear();
        queuedRef.current.clear();
        setTick((p) => ({ seq: p.seq + 1, step: { kind: 'whole' } }));
        await sdk.topics.publish(ACTIVE_AGENT_TOPIC, null).catch(() => {});
        return;
      }
      await rpc({ op: 'select', agent_id: agentId });
      setSelectedAgentId(agentId);
      const live = await rpc<LiveState>({ op: 'live_state' }).catch(() => EMPTY_LIVE_STATE);
      setLiveState(live);
      setRowCount(live.row_count);
      setRowSlots({});
      inFlightRef.current.clear();
      queuedRef.current.clear();
      setTick((p) => ({ seq: p.seq + 1, step: { kind: 'whole' } }));
      await sdk.topics.publish(ACTIVE_AGENT_TOPIC, agentId).catch(() => {});
    },
    [rpc, sdk],
  );

  const deleteAgent = useCallback(
    async (agent: AgentView) => {
      try {
        const removed = await rpc<string[]>({ op: 'delete_agent', id: agent.id });
        const removedList = Array.isArray(removed) ? removed : [agent.id];
        const currentId = selectedAgentRef.current;
        if (currentId && (currentId === agent.id || removedList.includes(currentId))) {
          await selectAgent(null);
        }
      } catch (err) {
        showToast(err instanceof Error ? err.message : String(err), 'error');
        throw err;
      }
    },
    [rpc, selectAgent, showToast],
  );

  const refreshActionSlots = useCallback(() => {
    void sdk.slots
      ?.list(CHAT_ACTION_SLOT_ID)
      .then((entries) => {
        setActionSlots(entries);
      })
      .catch(() => {});
  }, [sdk]);

  useEffect(() => {
    refreshActionSlots();
    const onVisible = () => {
      if (document.visibilityState === 'visible') {
        refreshActionSlots();
      }
    };
    window.addEventListener('focus', refreshActionSlots);
    document.addEventListener('visibilitychange', onVisible);
    return () => {
      window.removeEventListener('focus', refreshActionSlots);
      document.removeEventListener('visibilitychange', onVisible);
    };
  }, [refreshActionSlots, selectedAgentId]);

  useEffect(() => {
    let alive = true;
    void rpc<ClientSnapshot>({ op: 'snapshot' })
      .then((snap) => {
        if (!alive || !snap) return;
        setAgents(snap.agents ?? []);
        setModels(snap.models ?? []);
        setCommands(snap.commands ?? []);
        setSelectedAgentId(snap.selected ?? null);
        setLiveState(snap.live_state ?? EMPTY_LIVE_STATE);
        setRowCount(snap.live_state?.row_count ?? 0);
        if (snap.selected) {
          void sdk.topics.publish(ACTIVE_AGENT_TOPIC, snap.selected).catch(() => {});
        }
      })
      .catch((err) => {
        if (alive) showToast(err instanceof Error ? err.message : String(err), 'error');
      });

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
              void selectAgent(heldId).finally(() => {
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
          setAgents(msg.data ?? []);
        } else if (msg.type === 'models') {
          setModels(msg.data ?? []);
        } else if (msg.type === 'commands') {
          setCommands(msg.data ?? []);
        } else if (msg.type === 'conversation_step') {
          if (!msg.selected && reselectingId !== null) {
            return;
          }
          setSelectedAgentId(msg.selected ?? null);
          setLiveState(msg.live ?? EMPTY_LIVE_STATE);
          setTick((prev) => ({ seq: prev.seq + 1, step: msg.step ?? { kind: 'whole' } }));
        } else if (msg.type === 'error' && msg.error?.message) {
          showToast(msg.error.message, 'error');
        }
      },
    );

    const unsubTopic = sdk.topics.subscribe<string | null>(ACTIVE_AGENT_TOPIC, (nextId) => {
      if (!alive) return;
      if (nextId !== selectedAgentRef.current) {
        void selectAgent(nextId ?? null);
      }
    });

    return () => {
      alive = false;
      unsubStream?.();
      unsubTopic();
    };
  }, [rpc, sdk, selectAgent, showToast]);

  const selectedAgent = useMemo(
    () => agents.find((a) => a.id === selectedAgentId) ?? null,
    [agents, selectedAgentId],
  );

  const topBarTitle = selectedAgent ? selectedAgent.name : t('newAgent');

  useEffect(() => {
    if (navDrawerOpen || agentDrawerOpen) {
      window.getSelection?.()?.removeAllRanges();
    }
  }, [navDrawerOpen, agentDrawerOpen]);

  const pendingForSelected =
    selectedAgentId && pendingModelChange?.agentId === selectedAgentId ? pendingModelChange : null;

  const effectiveModel = selectedAgentId
    ? (pendingForSelected?.model ??
      selectedAgent?.model ??
      models.find((m) => m.default)?.name ??
      models[0]?.name ??
      '')
    : draftModel || models.find((m) => m.default)?.name || models[0]?.name || '';
  const effectiveEffort = selectedAgentId
    ? pendingForSelected && 'effort' in pendingForSelected
      ? (pendingForSelected.effort ?? null)
      : (selectedAgent?.effort ?? null)
    : draftEffort;

  useEffect(() => {
    if (!pendingModelChange || !selectedAgent || pendingModelChange.agentId !== selectedAgent.id) {
      return;
    }
    const modelSettled =
      pendingModelChange.model === undefined || selectedAgent.model === pendingModelChange.model;
    const effortSettled =
      !('effort' in pendingModelChange) ||
      (selectedAgent.effort ?? null) === (pendingModelChange.effort ?? null);
    if (modelSettled && effortSettled) {
      setPendingModelChange(null);
    }
  }, [pendingModelChange, selectedAgent]);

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
          setRowSlots((prev) => ({ ...prev, [idx]: row ?? null }));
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
    setPendingModelChange(null);
    setRowSlots({});
    inFlightRef.current.clear();
    queuedRef.current.clear();
    setOpenActivity({});
    atEndRef.current = true;
    setShowScrollBottom(false);
    if (selectedAgentId) {
      void rpc<number>({ op: 'row_count', agent_id: selectedAgentId })
        .then((count) => {
          if (typeof count === 'number') setRowCount(count);
        })
        .catch(() => {});
    } else {
      setRowCount(0);
    }
  }, [selectedAgentId, rpc]);

  const trailingRow = rowCount > 0 ? rowSlots[rowCount - 1] : undefined;
  const activityPhase = deriveAgentActivityPhase(
    liveState,
    trailingRow,
    sending,
    Boolean(selectedAgent?.busy),
  );

  const virtualizer = useVirtualizer({
    count: rowCount,
    getScrollElement: () => scrollContainerRef.current,
    estimateSize: (index) => {
      const slot = rowSlots[index];
      if (slot === null) return 0;
      if (slot === undefined) {
        return activityPhase !== null && index === rowCount - 1 ? 0 : DEFAULT_ESTIMATED_ROW_HEIGHT;
      }
      if (slot.role !== 'User' && slot.parts.length === 0 && !slot.sender) {
        return 0;
      }
      return DEFAULT_ESTIMATED_ROW_HEIGHT;
    },
    overscan: 4,
    getItemKey: (index) => `${selectedAgentId ?? 'draft'}:${index}`,
  });

  const virtualItems = virtualizer.getVirtualItems();
  const totalSize = virtualizer.getTotalSize();
  const virtualItemsRef = useRef(virtualItems);
  virtualItemsRef.current = virtualItems;

  useEffect(() => {
    if (!selectedAgentId) return;
    const step = tick.step;
    const nextCount =
      step.kind === 'moved' && typeof step.data.listing === 'number'
        ? step.data.listing
        : liveState.row_count;
    setRowCount(nextCount);
    setRowSlots((prev) => {
      let pruned = false;
      const next: Record<number, PromptView | null> = {};
      for (const [k, v] of Object.entries(prev)) {
        const idx = Number(k);
        if (idx < nextCount) {
          next[idx] = v;
        } else {
          pruned = true;
        }
      }
      return pruned ? next : prev;
    });
    if (nextCount <= 0) return;

    if (step.kind === 'whole') {
      const toRefresh = new Set<number>([nextCount - 1]);
      for (const item of virtualItemsRef.current) {
        if (item.index < nextCount) {
          toRefresh.add(item.index);
        }
      }
      for (const idx of toRefresh) {
        fetchRow(selectedAgentId, idx);
      }
      return;
    }
    if (step.kind === 'moved') {
      for (const idx of step.data.changed) {
        if (idx >= 0 && idx < nextCount) {
          fetchRow(selectedAgentId, idx);
        }
      }
      return;
    }
    if (step.kind === 'live') {
      fetchRow(selectedAgentId, nextCount - 1);
    }
  }, [tick, liveState.row_count, selectedAgentId, fetchRow]);

  useEffect(() => {
    if (!selectedAgentId || rowCount <= 0) return;
    const indicesToFetch = new Set<number>();
    for (const item of virtualItems) {
      indicesToFetch.add(item.index);
    }
    indicesToFetch.add(rowCount - 1);

    for (const idx of indicesToFetch) {
      if (idx in rowSlots || inFlightRef.current.has(idx)) continue;
      fetchRow(selectedAgentId, idx);
    }
  }, [selectedAgentId, rowCount, virtualItems, rowSlots, fetchRow]);

  useEffect(() => {
    if (!sending) return;
    if (liveState.busy || selectedAgent?.busy) {
      setSending(false);
      return;
    }
    const timer = setTimeout(() => setSending(false), 1500);
    return () => clearTimeout(timer);
  }, [sending, liveState.busy, selectedAgent?.busy]);

  useEffect(() => {
    if (!atEndRef.current || (rowCount <= 0 && !activityPhase)) return;
    const el = scrollContainerRef.current;
    if (!el) return;
    const id = requestAnimationFrame(() => {
      el.scrollTop = el.scrollHeight;
    });
    return () => cancelAnimationFrame(id);
  }, [rowCount, totalSize, tick.seq, activityPhase]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !e.defaultPrevented && !agentDrawerOpen) {
        if (liveState.busy && selectedAgentRef.current) {
          e.preventDefault();
          void rpc({ op: 'interrupt', agent_id: selectedAgentRef.current });
        }
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [agentDrawerOpen, liveState.busy, rpc]);

  const handleToggleActivity = useCallback((key: string) => {
    setOpenActivity((prev) => ({ ...prev, [key]: !prev[key] }));
  }, []);

  const handleAttachFiles = async (files: FileList | File[]) => {
    const list = Array.from(files);
    if (list.length === 0) return;
    setUploading(true);
    try {
      const scope = selectedAgentId ?? 'draft';
      for (const file of list) {
        const bytes = new Uint8Array(await file.arrayBuffer());
        const reply = await rpc<{ handle?: string }>({
          op: 'upload_media_bytes',
          scope,
          bytes_base64: uint8ArrayToBase64(bytes),
        });
        if (reply?.handle) {
          const previewUrl = URL.createObjectURL(file);
          setAttachments((prev) => [
            ...prev,
            {
              id: `${Date.now()}-${Math.random().toString(36).slice(2)}`,
              handle: reply.handle!,
              previewUrl,
              label: file.name || 'image.png',
            },
          ]);
        }
      }
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setUploading(false);
    }
  };

  const handleSend = async () => {
    const text = composerText.trim();
    const mediaHandles = attachments.map((a) => a.handle);
    if (!text && mediaHandles.length === 0) return;
    setComposerText('');
    setAttachments([]);
    setSending(true);
    try {
      if (!selectedAgentId) {
        const created = await rpc<AgentView>({
          op: 'start_agent',
          name: '',
          model: effectiveModel || null,
          effort: effectiveEffort,
          text,
          media: mediaHandles,
        });
        if (created?.id) {
          await selectAgent(created.id);
        }
      } else {
        await rpc({
          op: 'send_chat',
          agent_id: selectedAgentId,
          text,
          media: mediaHandles,
        });
      }
      atEndRef.current = true;
    } catch (err) {
      setSending(false);
      showToast(err instanceof Error ? err.message : String(err), 'error');
      setComposerText(text);
    }
  };

  const handleWithdraw = async (itemId?: string | null, index?: number) => {
    if (!selectedAgentId || liveState.inbox.length === 0) return;
    try {
      const fallbackItem =
        index !== undefined
          ? liveState.inbox[index]
          : liveState.inbox[liveState.inbox.length - 1];
      const res = await rpc<{ text?: string; media?: string[] } | null>({
        op: 'withdraw',
        agent_id: selectedAgentId,
        ...(itemId ? { item_id: itemId } : {}),
      });
      if (!res && !fallbackItem) return;
      const nextText = (res?.text ?? fallbackItem?.text ?? '').trim();
      const nextMedia = res?.media ?? fallbackItem?.media ?? [];
      if (nextText) {
        setComposerText((prev) => (prev.trim() ? `${nextText}\n${prev}` : nextText));
      }
      if (nextMedia.length > 0) {
        const restored: ComposerAttachment[] = nextMedia.map((handle, idx) => ({
          id: `withdrawn-${Date.now()}-${idx}-${Math.random().toString(36).slice(2)}`,
          handle,
          previewUrl: mediaAssetUrl(selectedAgentId, handle),
          label: handle.split('/').pop() || 'image.png',
        }));
        setAttachments((prev) => [...restored, ...prev]);
      }
      requestAnimationFrame(() => {
        const el = document.querySelector<HTMLTextAreaElement>('[data-testid="composer-input"]');
        if (el) {
          el.focus();
          el.setSelectionRange(el.value.length, el.value.length);
        }
      });
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    }
  };

  const handleDeleteQueued = async (item: { id?: string | null }) => {
    if (!selectedAgentId) return;
    try {
      await rpc({
        op: 'withdraw',
        agent_id: selectedAgentId,
        ...(item.id ? { item_id: item.id } : {}),
      });
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    }
  };

  const handleSendQueuedNow = async (item: {
    id?: string | null;
    text: string;
    media: string[];
  }) => {
    if (!selectedAgentId) return;
    try {
      if (item.id) {
        await rpc({
          op: 'send_inbox_now',
          agent_id: selectedAgentId,
          item_id: item.id,
        });
      } else {
        await rpc({ op: 'withdraw', agent_id: selectedAgentId });
        await rpc({ op: 'interrupt', agent_id: selectedAgentId });
        await rpc({
          op: 'send_chat',
          agent_id: selectedAgentId,
          text: item.text,
          media: item.media,
        });
      }
      atEndRef.current = true;
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    }
  };

  const openModelsSettings = useCallback(() => {
    void sdk.navigation.navigateModule(
      'interface:ghcr.io/sheason2019/ride-api/provider',
      '/models',
    );
  }, [sdk]);

  const slotTitle = (slot: SlotEntry) => {
    const lang = (i18n?.language ?? 'en').toLowerCase();
    const base = lang.split(/[-_]/)[0];
    return slot.title_i18n?.[lang] ?? slot.title_i18n?.[base] ?? slot.title;
  };

  const hasToolbarContent = Boolean(selectedAgentId) && actionSlots.length > 0;

  return (
    <div
      data-testid="chat-screen"
      onDragOver={(e) => {
        if (e.dataTransfer?.types?.includes('Files')) {
          e.preventDefault();
          setScreenDragging(true);
        }
      }}
      onDragLeave={() => setScreenDragging(false)}
      onDrop={(e) => {
        setScreenDragging(false);
        if (e.dataTransfer?.files?.length) {
          e.preventDefault();
          void handleAttachFiles(e.dataTransfer.files);
        }
      }}
      className="relative flex h-full min-h-0 flex-1 flex-col min-w-0 overflow-hidden"
    >
      {screenDragging && (
        <div
          data-testid="chat-drop-overlay"
          className="glass-pane-cobalt pointer-events-none absolute inset-3 z-30 flex items-center justify-center rounded-2xl border-2 border-dashed border-primary text-sm font-medium text-primary"
        >
          {t('dropFilesHere')}
        </div>
      )}

      <SafeArea
        top={true}
        right={false}
        bottom={false}
        left={false}
        minimum={{ top: 'calc(var(--ride-chrome-top, 72px) + var(--inset-top, 0px))' }}
        className="pointer-events-none absolute inset-x-0 top-0 z-20"
      >
        <div
          data-testid="chat-toolbar"
        className="pointer-events-none mx-auto flex w-full max-w-[760px] flex-wrap items-center justify-between gap-2 px-4 pt-2 pb-1"
      >
          <div className="pointer-events-auto flex min-w-0 items-center gap-2" />

          <div className="pointer-events-auto flex items-center gap-1.5">
            {selectedAgentId &&
              actionSlots.map((slot) => (
                <Button
                  key={`${slot.id}:${slot.route}`}
                  variant="tonal"
                  size="xs"
                  data-testid={`chat-slot-action-${slot.id}`}
                  onClick={() =>
                    void sdk.slots?.open({
                      slotId: CHAT_ACTION_SLOT_ID,
                      target: slot.id,
                      route: slot.route,
                      params: { agentId: selectedAgentId },
                      title: slotTitle(slot),
                    })
                  }
                >
                  <User size={14} />
                  <span>{slotTitle(slot)}</span>
                </Button>
              ))}
          </div>
        </div>
      </SafeArea>

      <div
        ref={scrollContainerRef}
        data-testid="chat-scroll-viewport"
        onScroll={(e) => {
          const el = e.currentTarget;
          const distFromEnd = el.scrollHeight - el.scrollTop - el.clientHeight;
          const isAtEnd = distFromEnd <= 40;
          atEndRef.current = isAtEnd;
          setShowScrollBottom(!isAtEnd && rowCount > 0);
        }}
        className="relative min-h-0 min-w-0 flex-1 overflow-x-hidden overflow-y-auto px-4"
        style={{
          paddingTop: hasToolbarContent
            ? 'calc(var(--ride-chrome-top, 72px) + var(--inset-top, 0px) + 44px)'
            : 'calc(var(--ride-chrome-top, 72px) + var(--inset-top, 0px) + 8px)',
          paddingBottom: 12,
        }}
      >
        <PageTransition
          transitionKey={`${selectedAgentId ?? 'draft'}:${rowCount > 0 || activityPhase !== null ? 'stream' : 'empty'}`}
        >
          {!selectedAgentId && rowCount === 0 && !activityPhase && (
          <div
            data-testid="new-chat-empty-state"
            className="mx-auto flex max-w-[760px] flex-col items-center gap-3 py-16 text-center"
          >
            <div className="glass-pane-cobalt flex size-14 items-center justify-center rounded-2xl text-primary">
              <Sparkles size={24} />
            </div>
            <p className="m-0 max-w-md text-sm leading-relaxed text-muted-foreground">
              {models.length === 0 ? t('noModelsHint') : t('newAgentBlurb')}
            </p>
            {models.length === 0 && (
              <Button variant="tonal" onClick={openModelsSettings}>
                {t('configureModels')}
              </Button>
            )}
          </div>
        )}

        {rowCount > 0 && (
          <div
            style={{
              height: `${totalSize}px`,
              width: '100%',
              position: 'relative',
            }}
          >
            {virtualItems.map((virtualRow) => {
              const hasSlot = virtualRow.index in rowSlots;
              const row = rowSlots[virtualRow.index];
              return (
                <div
                  key={virtualRow.key}
                  data-index={virtualRow.index}
                  ref={virtualizer.measureElement}
                  style={{
                    position: 'absolute',
                    top: 0,
                    left: 0,
                    width: '100%',
                    transform: `translateY(${virtualRow.start}px)`,
                  }}
                >
                  {row ? (
                    <ChatRow
                      row={row}
                      agentId={selectedAgentId}
                      openState={openActivity}
                      onToggleActivity={handleToggleActivity}
                      onPreviewImage={(src, alt) => void sdk.ui.previewImage?.(src, alt)}
                    />
                  ) : hasSlot || (activityPhase !== null && virtualRow.index === rowCount - 1) ? null : (
                    <div
                      data-testid="chat-row-skeleton"
                      className="mx-auto flex max-w-[760px] flex-col gap-2 py-3.5"
                    >
                      <Skeleton className="h-3.5 w-36" />
                      <Skeleton className="h-3.5 w-64" />
                    </div>
                  )}
                </div>
              );
            })}
          </div>
          )}
          <AgentActivityFooter phase={activityPhase} />
        </PageTransition>
      </div>

      <SafeArea
        top={false}
        bottomInset="keyboard"
        minimum={{ bottom: 12 }}
        className="relative shrink-0"
      >
        {showScrollBottom && (
          <div
            data-testid="scroll-bottom-fab-layer"
            className="pointer-events-none absolute inset-x-0 bottom-full z-20 px-4 pb-3"
          >
            <div className="mx-auto flex w-full max-w-[760px] justify-center">
              <Tooltip>
                <TooltipTrigger
                  render={
                    <TopFab
                      label={t('scrollToBottom')}
                      title=""
                      data-testid="scroll-bottom-btn"
                      onClick={() => {
                        atEndRef.current = true;
                        setShowScrollBottom(false);
                        const el = scrollContainerRef.current;
                        if (el) {
                          el.scrollTop = el.scrollHeight;
                        } else if (rowCount > 0) {
                          virtualizer.scrollToIndex(rowCount - 1, { align: 'end' });
                        }
                      }}
                      className="pointer-events-auto h-9 w-9"
                    >
                      <ArrowDown size={16} />
                    </TopFab>
                  }
                />
                <TooltipContent>{t('scrollToBottom')}</TooltipContent>
              </Tooltip>
            </div>
          </div>
        )}

        <div data-testid="chat-composer-dock" className="px-4 pt-1">

        <QueuedMessagesCard
          agentId={selectedAgentId}
          items={liveState.inbox}
          onSendNow={(item) => handleSendQueuedNow(item)}
          onEdit={(item, idx) => handleWithdraw(item.id, idx)}
          onDelete={(item) => handleDeleteQueued(item)}
          onPreviewImage={(src, alt) => void sdk.ui.previewImage?.(src, alt)}
        />

        <Composer
          agentId={selectedAgentId}
          value={composerText}
          onChange={setComposerText}
          attachments={attachments}
          onAttachFiles={handleAttachFiles}
          onRemoveAttachment={(id) =>
            setAttachments((prev) => prev.filter((item) => item.id !== id))
          }
          onPreviewImage={(src, alt) => void sdk.ui.previewImage?.(src, alt)}
          onSend={handleSend}
          onInterrupt={async () => {
            if (selectedAgentId) {
              await rpc({ op: 'interrupt', agent_id: selectedAgentId });
            }
          }}
          onWithdraw={() => handleWithdraw()}
          onRunSlash={async (line) => {
            if (selectedAgentId) {
              await rpc({ op: 'run_slash', agent_id: selectedAgentId, line });
            }
          }}
          onResolveSlash={async (line, selected) => {
            const ans = await rpc<SlashAnswer | null>({
              op: 'resolve_slash',
              line,
              selected,
            });
            return ans?.line ?? null;
          }}
          busy={liveState.busy}
          usage={selectedAgent?.usage ?? null}
          onCompact={
            selectedAgentId
              ? async () => {
                  try {
                    await rpc({ op: 'compact', agent_id: selectedAgentId });
                  } catch (err) {
                    showToast(err instanceof Error ? err.message : String(err), 'error');
                  }
                }
              : undefined
          }
          models={models}
          selectedModel={effectiveModel}
          selectedEffort={effectiveEffort}
          onConfigureModels={openModelsSettings}
          onSelectModel={(model, effort) => {
            if (!selectedAgentId) {
              setDraftModel(model);
              setDraftEffort(effort);
              return;
            }
            const targetId = selectedAgentId;
            const modelChanged = model !== (selectedAgent?.model ?? '');
            const effortChanged = effort !== (selectedAgent?.effort ?? null);
            if (!modelChanged && !effortChanged) return;
            setPendingModelChange({ agentId: targetId, model, effort });
            void (async () => {
              try {
                if (modelChanged) {
                  await rpc({ op: 'set_model', agent_id: targetId, model });
                }
                if (effort !== null ? modelChanged || effortChanged : !modelChanged && effortChanged) {
                  await rpc({ op: 'set_effort', agent_id: targetId, effort });
                }
              } catch (err) {
                setPendingModelChange((prev) => (prev?.agentId === targetId ? null : prev));
                showToast(err instanceof Error ? err.message : String(err), 'error');
              }
            })();
          }}
          commands={commands}
          uploading={uploading}
          />
        </div>
      </SafeArea>

      <L2TopBar title={topBarTitle} />

      <ChatNavDrawer
        sdk={sdk}
        open={navDrawerOpen}
        onOpenChange={(next) => {
          setNavDrawerOpen(next);
          if (next) setAgentDrawerOpen(false);
        }}
      />

      <AgentDrawer
        open={agentDrawerOpen}
        onOpenChange={(next) => {
          setAgentDrawerOpen(next);
          if (next) setNavDrawerOpen(false);
        }}
        agents={agents}
        selectedAgentId={selectedAgentId}
        onSelectAgent={(id) => void selectAgent(id)}
        onNewAgent={() => void selectAgent(null)}
        onDeleteAgent={deleteAgent}
      />
    </div>
  );
}
