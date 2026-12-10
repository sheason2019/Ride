import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useVirtualizer } from '@tanstack/react-virtual';
import { ArrowDown, Bot, ChevronDown, Plus, Search, Sparkles, User, X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Badge,
  Button,
  IconButton,
  PopupMenu,
  ProgressRing,
  SafeArea,
  TextField,
  useToast,
} from '@ride/ui';
import type { RideModuleSdk, SlotEntry } from '@ride/sdk';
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
import { ChatRow, promptRowMatchesQuery } from './ChatRow';
import { Composer, type ComposerAttachment } from './Composer';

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
  const [rowSlots, setRowSlots] = useState<Record<number, PromptView>>({});
  const inFlightRef = useRef<Set<number>>(new Set());
  const measuredHeightsRef = useRef<Map<string, number>>(new Map());
  const debounceTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const [openActivity, setOpenActivity] = useState<Record<string, boolean>>({});
  const [composerText, setComposerText] = useState('');
  const [attachments, setAttachments] = useState<ComposerAttachment[]>([]);
  const [uploading, setUploading] = useState(false);
  const [draftModel, setDraftModel] = useState('');
  const [draftEffort, setDraftEffort] = useState<string | null>(null);

  const [findOpen, setFindOpen] = useState(false);
  const [findQuery, setFindQuery] = useState('');
  const [activeMatchCursor, setActiveMatchCursor] = useState(0);
  const findInputRef = useRef<HTMLInputElement>(null);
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
        setLiveState(EMPTY_LIVE_STATE);
        setRowCount(0);
        setRowSlots({});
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
      setTick((p) => ({ seq: p.seq + 1, step: { kind: 'whole' } }));
      await sdk.topics.publish(ACTIVE_AGENT_TOPIC, agentId).catch(() => {});
    },
    [rpc, sdk],
  );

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
        const msg = ev.payload;
        if (msg.type === 'agents') {
          setAgents(msg.data ?? []);
        } else if (msg.type === 'models') {
          setModels(msg.data ?? []);
        } else if (msg.type === 'commands') {
          setCommands(msg.data ?? []);
        } else if (msg.type === 'conversation_step') {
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

  const effectiveModel =
    draftModel ||
    selectedAgent?.model ||
    models.find((m) => m.default)?.name ||
    models[0]?.name ||
    '';
  const effectiveEffort = draftEffort ?? selectedAgent?.effort ?? null;

  useEffect(() => {
    setRowSlots({});
    inFlightRef.current.clear();
    measuredHeightsRef.current.clear();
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

  useEffect(() => {
    if (!selectedAgentId) return;
    setRowCount(liveState.row_count);
    const step = tick.step;
    if (step.kind === 'whole') {
      setRowSlots({});
      inFlightRef.current.clear();
      return;
    }
    if (step.kind === 'moved') {
      const changed = step.data.changed;
      if (changed.length > 0) {
        setRowSlots((prev) => {
          const next = { ...prev };
          for (const idx of changed) {
            delete next[idx];
          }
          return next;
        });
      }
      if (typeof step.data.listing === 'number') {
        setRowCount(step.data.listing);
      }
      return;
    }
    if (step.kind === 'live' && liveState.row_count > 0) {
      const last = liveState.row_count - 1;
      setRowSlots((prev) => {
        const next = { ...prev };
        delete next[last];
        return next;
      });
    }
  }, [tick, liveState.row_count, selectedAgentId]);

  const virtualizer = useVirtualizer({
    count: rowCount,
    getScrollElement: () => scrollContainerRef.current,
    estimateSize: (index) => {
      const row = rowSlots[index];
      if (row) {
        const cached = measuredHeightsRef.current.get(`${index}:${row.id}`);
        if (cached) return cached;
      }
      return DEFAULT_ESTIMATED_ROW_HEIGHT;
    },
    overscan: 4,
    getItemKey: (index) => {
      const row = rowSlots[index];
      return row ? `${index}:${row.id}` : `idx:${index}`;
    },
  });

  const virtualItems = virtualizer.getVirtualItems();

  useEffect(() => {
    if (!selectedAgentId || rowCount <= 0) return;
    const indicesToFetch = new Set<number>();
    for (const item of virtualItems) {
      indicesToFetch.add(item.index);
    }
    indicesToFetch.add(rowCount - 1);

    for (const idx of indicesToFetch) {
      if (rowSlots[idx] || inFlightRef.current.has(idx)) continue;
      inFlightRef.current.add(idx);
      const targetAgent = selectedAgentId;
      void rpc<PromptView | null>({ op: 'prompt_at', agent_id: targetAgent, index: idx })
        .then((row) => {
          inFlightRef.current.delete(idx);
          if (!row || selectedAgentRef.current !== targetAgent) return;
          setRowSlots((prev) => ({ ...prev, [idx]: row }));
        })
        .catch(() => {
          inFlightRef.current.delete(idx);
        });
    }
  }, [selectedAgentId, rowCount, virtualItems, rowSlots, rpc]);

  useEffect(() => {
    if (!atEndRef.current || rowCount <= 0) return;
    const id = requestAnimationFrame(() => {
      virtualizer.scrollToIndex(rowCount - 1, { align: 'end' });
    });
    return () => cancelAnimationFrame(id);
  }, [rowCount, tick.seq, virtualizer]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'f') {
        e.preventDefault();
        setFindOpen(true);
        requestAnimationFrame(() => findInputRef.current?.focus());
        return;
      }
      if (e.key === 'Escape' && !e.defaultPrevented) {
        if (findOpen) {
          e.preventDefault();
          setFindOpen(false);
          setFindQuery('');
          return;
        }
        if (liveState.busy && selectedAgentRef.current) {
          e.preventDefault();
          void rpc({ op: 'interrupt', agent_id: selectedAgentRef.current });
        }
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [findOpen, liveState.busy, rpc]);

  const matchedIndices = useMemo(() => {
    const q = findQuery.trim();
    if (!q) return [];
    const out: number[] = [];
    for (let i = 0; i < rowCount; i++) {
      const row = rowSlots[i];
      if (row && promptRowMatchesQuery(row, q)) {
        out.push(i);
      }
    }
    return out;
  }, [findQuery, rowCount, rowSlots]);

  useEffect(() => {
    if (matchedIndices.length === 0) return;
    const idx = matchedIndices[activeMatchCursor % matchedIndices.length];
    atEndRef.current = false;
    virtualizer.scrollToIndex(idx, { align: 'center' });
  }, [activeMatchCursor, matchedIndices, virtualizer]);

  const measureRowNode = useCallback(
    (index: number, row: PromptView | undefined, node: HTMLDivElement | null) => {
      if (!node || !row) return;
      const cacheKey = `${index}:${row.id}`;
      const isStreaming = row.status === 'Streaming';
      if (measuredHeightsRef.current.has(cacheKey) && !isStreaming) {
        return;
      }
      const measureNow = () => {
        const height = node.getBoundingClientRect().height;
        if (height > 0) {
          measuredHeightsRef.current.set(cacheKey, height);
          virtualizer.measureElement(node);
        }
      };
      if (!isStreaming) {
        measureNow();
      } else {
        if (debounceTimerRef.current) clearTimeout(debounceTimerRef.current);
        debounceTimerRef.current = setTimeout(measureNow, 48);
      }
    },
    [virtualizer],
  );

  const handleToggleActivity = useCallback((key: string) => {
    measuredHeightsRef.current.clear();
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
      showToast(err instanceof Error ? err.message : String(err), 'error');
      setComposerText(text);
    }
  };

  const handleWithdraw = async () => {
    if (!selectedAgentId || liveState.inbox.length === 0) return;
    try {
      const res = await rpc<{ text?: string } | null>({
        op: 'withdraw',
        agent_id: selectedAgentId,
      });
      const newest = liveState.inbox[liveState.inbox.length - 1];
      const nextText = res?.text ?? newest?.text;
      if (nextText) setComposerText(nextText);
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    }
  };

  const slotTitle = (slot: SlotEntry) => {
    const lang = (i18n?.language ?? 'en').toLowerCase();
    const base = lang.split(/[-_]/)[0];
    return slot.title_i18n?.[lang] ?? slot.title_i18n?.[base] ?? slot.title;
  };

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
      className="relative flex min-h-0 flex-1 flex-col"
    >
      {screenDragging && (
        <div
          data-testid="chat-drop-overlay"
          className="glass-pane-cobalt pointer-events-none absolute inset-3 z-30 flex items-center justify-center rounded-2xl border-2 border-dashed border-primary text-sm font-medium text-primary"
        >
          {t('dropFilesHere')}
        </div>
      )}

      <SafeArea bottom={false} className="shrink-0">
      <div className="px-4 pt-2 pb-1">
        <div
          data-testid="chat-header"
          className="glass-pane-vellum mx-auto flex w-full max-w-[760px] flex-wrap items-center justify-between gap-2 rounded-2xl px-3.5 py-2"
        >
          <div className="flex min-w-0 items-center gap-2">
            {agents.length > 0 ? (
              <PopupMenu
                side="bottom"
                align="start"
                trigger={
                  <button
                    type="button"
                    data-testid="chat-header-title"
                    className="inline-flex max-w-[280px] items-center gap-1.5 truncate rounded-lg px-1.5 py-0.5 text-sm font-semibold text-foreground transition-colors hover:bg-accent/55 cursor-pointer outline-none"
                  >
                    <Bot size={15} className="shrink-0 text-primary" />
                    <span className="truncate">
                      {selectedAgent ? selectedAgent.name : t('newAgent')}
                    </span>
                    <ChevronDown size={14} className="shrink-0 text-muted-foreground" />
                  </button>
                }
                items={[
                  {
                    id: '__new__',
                    label: t('newAgent'),
                    onSelect: () => void selectAgent(null),
                  },
                  ...agents.map((a) => ({
                    id: a.id,
                    label: a.name,
                    onSelect: () => void selectAgent(a.id),
                  })),
                ]}
              />
            ) : (
              <span
                data-testid="chat-header-title"
                className="truncate text-sm font-semibold text-foreground"
              >
                {selectedAgent ? selectedAgent.name : t('newAgent')}
              </span>
            )}
            {selectedAgent?.context_label && (
              <Badge variant="glass">{selectedAgent.context_label}</Badge>
            )}
            {liveState.busy && <ProgressRing size={15} />}
          </div>

          <div className="flex items-center gap-1.5">
            {selectedAgentId &&
              actionSlots.map((slot) => (
                <Button
                  key={`${slot.bundle}/${slot.module}:${slot.route}`}
                  variant="tonal"
                  size="xs"
                  data-testid={`chat-slot-action-${slot.module}`}
                  onClick={() =>
                    void sdk.slots?.open({
                      slotId: CHAT_ACTION_SLOT_ID,
                      bundle: slot.bundle,
                      module: slot.module,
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
            <IconButton
              label="Find"
              data-testid="chat-find-btn"
              onClick={() => setFindOpen((o) => !o)}
              className="size-8 rounded-xl"
            >
              <Search size={16} />
            </IconButton>
            {selectedAgentId && (
              <Button
                variant="ghost"
                size="xs"
                data-testid="new-chat-btn"
                onClick={() => void selectAgent(null)}
              >
                <Plus size={15} />
                <span>{t('newAgent')}</span>
              </Button>
            )}
          </div>
        </div>
      </div>
      </SafeArea>

      {findOpen && (
        <div className="px-4 pt-1 shrink-0">
          <div
            data-testid="chat-find-bar"
            className="glass-pane-elevated mx-auto flex w-full max-w-[760px] items-center gap-2 rounded-2xl px-3 py-1.5"
          >
            <TextField
              ref={findInputRef}
              value={findQuery}
              onChange={(e) => {
                setFindQuery(e.target.value);
                setActiveMatchCursor(0);
              }}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && matchedIndices.length > 0) {
                  e.preventDefault();
                  setActiveMatchCursor((c) => c + 1);
                }
              }}
              placeholder="Find in conversation..."
              aria-label="Find in conversation"
              containerClassName="flex-1"
            />
            {findQuery && (
              <span className="text-xs text-muted-foreground tabular-nums">
                {matchedIndices.length === 0
                  ? '0'
                  : `${(activeMatchCursor % matchedIndices.length) + 1}/${matchedIndices.length}`}
              </span>
            )}
            <Button
              variant="ghost"
              size="xs"
              disabled={matchedIndices.length === 0}
              onClick={() => setActiveMatchCursor((c) => c + 1)}
            >
              {t('next')}
            </Button>
            <IconButton
              label={t('close')}
              onClick={() => {
                setFindOpen(false);
                setFindQuery('');
              }}
              className="size-7 rounded-lg"
            >
              <X size={15} />
            </IconButton>
          </div>
        </div>
      )}

      <div
        ref={scrollContainerRef}
        data-testid="chat-scroll-viewport"
        onScroll={(e) => {
          const el = e.currentTarget;
          const distFromEnd = el.scrollHeight - el.scrollTop - el.clientHeight;
          const isAtEnd = distFromEnd <= 24;
          atEndRef.current = isAtEnd;
          setShowScrollBottom(!isAtEnd && rowCount > 0);
        }}
        className="relative min-h-0 flex-1 overflow-y-auto px-4 py-3"
      >
        {!selectedAgentId && rowCount === 0 && (
          <div
            data-testid="new-chat-empty-state"
            className="mx-auto flex max-w-[760px] flex-col items-center gap-3 py-16 text-center"
          >
            <div className="glass-pane-cobalt flex size-14 items-center justify-center rounded-2xl text-primary">
              <Sparkles size={24} />
            </div>
            <h2 className="m-0 text-xl font-semibold tracking-tight text-foreground">
              {t('newAgent')}
            </h2>
            <p className="m-0 max-w-md text-sm leading-relaxed text-muted-foreground">
              {models.length === 0 ? t('noModelsHint') : t('newAgentBlurb')}
            </p>
            {models.length === 0 && (
              <Button
                variant="tonal"
                onClick={() =>
                  void sdk.navigation.navigateModule('ride-std', 'ride-std-workspace', '/models')
                }
              >
                {t('configureModels')}
              </Button>
            )}
          </div>
        )}

        {rowCount > 0 && (
          <div
            style={{
              height: `${virtualizer.getTotalSize()}px`,
              width: '100%',
              position: 'relative',
            }}
          >
            {virtualItems.map((virtualRow) => {
              const row = rowSlots[virtualRow.index];
              const isActiveMatch =
                matchedIndices.length > 0 &&
                matchedIndices[activeMatchCursor % matchedIndices.length] === virtualRow.index;
              return (
                <div
                  key={virtualRow.key}
                  data-index={virtualRow.index}
                  ref={(node) => measureRowNode(virtualRow.index, row, node)}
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
                      findQuery={findQuery}
                      isActiveMatch={isActiveMatch}
                      onPreviewImage={(src, alt) => void sdk.ui.previewImage?.(src, alt)}
                    />
                  ) : (
                    <div className="mx-auto max-w-[760px] py-3.5 text-xs text-muted-foreground">
                      {t('loadingConversation')}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>

      <SafeArea
        top={false}
        bottomInset="keyboard"
        minimum={{ bottom: 12 }}
        className="relative shrink-0"
      >
        <div className="px-4 pt-1">
        {showScrollBottom && (
          <div className="mx-auto flex w-full max-w-[760px] justify-end pb-2">
            <IconButton
              label="Scroll to bottom"
              variant="glass"
              data-testid="scroll-bottom-btn"
              onClick={() => {
                atEndRef.current = true;
                setShowScrollBottom(false);
                if (rowCount > 0) {
                  virtualizer.scrollToIndex(rowCount - 1, { align: 'end' });
                }
              }}
              className="size-9 rounded-full"
            >
              <ArrowDown size={17} />
            </IconButton>
          </div>
        )}

        {liveState.inbox.length > 0 && (
          <div
            data-testid="inbox-banner"
            className="glass-pane-amber mx-auto mb-1.5 flex w-full max-w-[760px] items-center justify-between rounded-xl px-3.5 py-1.5 text-xs text-foreground/85"
          >
            <span>{t('inboxTitle', { count: liveState.inbox.length })}</span>
            <span>{t('inboxHint')}</span>
          </div>
        )}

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
          onWithdraw={handleWithdraw}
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
          models={models}
          selectedModel={effectiveModel}
          selectedEffort={effectiveEffort}
          onSelectModel={(model) => {
            setDraftModel(model);
            if (selectedAgentId) {
              void rpc({ op: 'set_model', agent_id: selectedAgentId, model });
            }
          }}
          onSelectEffort={(effort) => {
            setDraftEffort(effort);
            if (selectedAgentId) {
              void rpc({ op: 'set_effort', agent_id: selectedAgentId, effort });
            }
          }}
          commands={commands}
          uploading={uploading}
          />
        </div>
      </SafeArea>
    </div>
  );
}
