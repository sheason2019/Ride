import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { useVirtualizer } from '@tanstack/react-virtual';
import { ArrowDown, Plus, Search, Sparkles, User, X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Button, Chip, IconButton, ProgressRing, TextField, useToast } from '@ride/ui';
import {
  isTauriEnvironment,
  mediaAssetUrl,
  type AgentView,
  type LiveState,
  type ModelView,
  type PromptView,
  type RideModuleContext,
  type RideModuleSdk,
  type RideThemeSnapshot,
  type SlashCommand,
  type SyncedUiModule,
} from '@ride/sdk';
import type { HostBridge } from '../../state/hostBridge';
import type { ConversationTick } from '../../state/useHostShell';
import { ModuleMountView, type LoadedEsmModule } from '../../microfrontends/ModuleMountView';
import { ChatRow, promptRowMatchesQuery } from './ChatRow';
import { Composer, type ComposerAttachment } from './Composer';

export interface ChatScreenProps {
  bridge: HostBridge;
  agents: AgentView[];
  models: ModelView[];
  commands: SlashCommand[];
  selectedAgentId: string | null;
  liveState: LiveState;
  conversationTick: ConversationTick;
  uiModules: SyncedUiModule[];
  themeSnapshot: RideThemeSnapshot;
  isCompact: boolean;
  onSelectAgent: (agentId: string | null) => Promise<void>;
  onOpenSettings: () => void;
  onPreviewImage?: (src: string, alt?: string) => void;
  overlayBlocked?: boolean;
  createSdkForModule: (moduleId: string) => RideModuleSdk;
  moduleContext: RideModuleContext;
  loadL1Module?: (url: string) => Promise<LoadedEsmModule>;
}

const DEFAULT_ESTIMATED_ROW_HEIGHT = 120;

export function ChatScreen({
  bridge,
  agents,
  models,
  commands,
  selectedAgentId,
  liveState,
  conversationTick,
  uiModules,
  themeSnapshot,
  isCompact,
  onSelectAgent,
  onOpenSettings,
  onPreviewImage,
  overlayBlocked = false,
  createSdkForModule,
  moduleContext,
  loadL1Module,
}: ChatScreenProps) {
  const { t } = useTranslation();
  const { showToast } = useToast();
  const scrollContainerRef = useRef<HTMLDivElement>(null);
  const atEndRef = useRef(true);
  const [showScrollBottom, setShowScrollBottom] = useState(false);

  const [rowCount, setRowCount] = useState(liveState.row_count);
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

  // In-page find
  const [findOpen, setFindOpen] = useState(false);
  const [findQuery, setFindQuery] = useState('');
  const [activeMatchCursor, setActiveMatchCursor] = useState(0);
  const findInputRef = useRef<HTMLInputElement>(null);
  const [screenDragging, setScreenDragging] = useState(false);

  // Active agent_action microfrontend drawer (e.g. Persona)
  const [activeActionMod, setActiveActionMod] = useState<SyncedUiModule | null>(null);

  const selectedAgent = useMemo(
    () => agents.find((a) => a.id === selectedAgentId) ?? null,
    [agents, selectedAgentId],
  );

  const agentActionModules = useMemo(
    () =>
      uiModules.filter((m) =>
        m.ui.routes.some((r) => r.placement === 'agent_action'),
      ),
    [uiModules],
  );

  const effectiveModel =
    draftModel ||
    selectedAgent?.model ||
    models.find((m) => m.default)?.name ||
    models[0]?.name ||
    '';
  const effectiveEffort = draftEffort ?? selectedAgent?.effort ?? null;

  // Reset slots and height cache on agent change
  useEffect(() => {
    setRowSlots({});
    inFlightRef.current.clear();
    measuredHeightsRef.current.clear();
    setOpenActivity({});
    atEndRef.current = true;
    setShowScrollBottom(false);
    setRowCount(liveState.row_count);
    if (selectedAgentId) {
      void bridge.rowCount?.().then((count) => {
        if (typeof count === 'number') setRowCount(count);
      });
    } else {
      setRowCount(0);
    }
  }, [selectedAgentId, bridge]);

  // Apply incremental conversation_step updates
  useEffect(() => {
    if (!selectedAgentId) return;
    setRowCount(liveState.row_count);
    const step = conversationTick.step;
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
  }, [conversationTick, liveState.row_count, selectedAgentId]);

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

  // Lazy viewport fetching: only fetch visible rows and the trailing active row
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
      void bridge
        .promptAt?.(targetAgent, idx)
        .then((row) => {
          inFlightRef.current.delete(idx);
          if (!row) return;
          setRowSlots((prev) => ({ ...prev, [idx]: row }));
        })
        .catch(() => {
          inFlightRef.current.delete(idx);
        });
    }
  }, [selectedAgentId, rowCount, virtualItems, rowSlots, bridge]);

  // Stick to bottom while following end
  useEffect(() => {
    if (!atEndRef.current || rowCount <= 0) return;
    const id = requestAnimationFrame(() => {
      virtualizer.scrollToIndex(rowCount - 1, { align: 'end' });
    });
    return () => cancelAnimationFrame(id);
  }, [rowCount, conversationTick.seq, virtualizer]);

  // Ctrl/Cmd + F in-page find shortcut + Esc layered close/interrupt
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'f') {
        e.preventDefault();
        setFindOpen(true);
        requestAnimationFrame(() => findInputRef.current?.focus());
        return;
      }
      if (e.key === 'Escape' && !overlayBlocked && !e.defaultPrevented) {
        if (findOpen) {
          e.preventDefault();
          setFindOpen(false);
          setFindQuery('');
          return;
        }
        if (activeActionMod) {
          e.preventDefault();
          setActiveActionMod(null);
          return;
        }
        if (liveState.busy) {
          e.preventDefault();
          void bridge.interrupt?.();
        }
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [overlayBlocked, findOpen, activeActionMod, liveState.busy, bridge]);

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

  const handleAttachPaths = useCallback(
    async (paths: string[]) => {
      if (paths.length === 0 || !bridge.uploadMediaPath) return;
      setUploading(true);
      try {
        const scope = selectedAgentId ?? 'draft';
        for (const p of paths) {
          const handle = await bridge.uploadMediaPath(scope, p);
          if (handle) {
            const label = p.split(/[/\\]/).pop() || 'attachment';
            setAttachments((prev) => [
              ...prev,
              {
                id: `${Date.now()}-${Math.random().toString(36).slice(2)}`,
                handle,
                previewUrl: mediaAssetUrl(scope, handle),
                label,
              },
            ]);
          }
        }
      } catch (err) {
        showToast(err instanceof Error ? err.message : String(err), 'error');
      } finally {
        setUploading(false);
      }
    },
    [bridge, selectedAgentId, showToast],
  );

  useEffect(() => {
    if (!isTauriEnvironment()) return;
    let unlisten: (() => void) | undefined;
    void getCurrentWebview()
      .onDragDropEvent((event) => {
        if (event.payload.type === 'enter' || event.payload.type === 'over') {
          setScreenDragging(true);
        } else if (event.payload.type === 'leave') {
          setScreenDragging(false);
        } else if (event.payload.type === 'drop') {
          setScreenDragging(false);
          void handleAttachPaths(event.payload.paths);
        }
      })
      .then((fn) => {
        unlisten = fn;
      })
      .catch(() => {});
    return () => {
      unlisten?.();
    };
  }, [handleAttachPaths]);

  const handleAttachFiles = async (files: FileList | File[]) => {
    const list = Array.from(files);
    if (list.length === 0) return;
    setUploading(true);
    try {
      const scope = selectedAgentId ?? 'draft';
      for (const file of list) {
        const bytes = new Uint8Array(await file.arrayBuffer());
        const handle = await bridge.uploadMediaBytes?.(scope, bytes);
        if (handle) {
          const previewUrl = URL.createObjectURL(file);
          setAttachments((prev) => [
            ...prev,
            {
              id: `${Date.now()}-${Math.random().toString(36).slice(2)}`,
              handle,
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
        const created = await bridge.startAgent?.(
          '',
          effectiveModel || null,
          effectiveEffort,
          text,
          mediaHandles,
        );
        if (created) {
          await onSelectAgent(created.id);
        }
      } else {
        await bridge.sendChat?.(selectedAgentId, text, mediaHandles);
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
      await bridge.withdraw?.();
      const newest = liveState.inbox[liveState.inbox.length - 1];
      if (newest?.text) setComposerText(newest.text);
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    }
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
      style={{
        display: 'flex',
        flexDirection: 'column',
        flex: 1,
        minHeight: 0,
        position: 'relative',
      }}
    >
      {screenDragging && (
        <div
          data-testid="chat-drop-overlay"
          style={{
            position: 'absolute',
            inset: 0,
            zIndex: 30,
            pointerEvents: 'none',
            border: '2px dashed var(--md-sys-color-primary)',
            borderRadius: '16px',
            background: 'rgb(37 99 235 / 0.08)',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            fontWeight: 500,
            color: 'var(--md-sys-color-primary)',
          }}
        >
          {t('dropFilesHere')}
        </div>
      )}
      {/* Top Chat Header */}
      <div
        style={{
          maxWidth: '760px',
          width: '100%',
          marginInline: 'auto',
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: '8px',
          paddingBottom: '10px',
          flexShrink: 0,
          flexWrap: 'wrap',
        }}
      >
        <div style={{ display: 'flex', alignItems: 'center', gap: '8px', minWidth: 0 }}>
          <span
            data-testid="chat-header-title"
            style={{
              fontSize: 'var(--md-sys-typescale-title-medium-size)',
              fontWeight: 500,
              overflow: 'hidden',
              textOverflow: 'ellipsis',
              whiteSpace: 'nowrap',
            }}
          >
            {selectedAgent ? selectedAgent.name : t('newAgent')}
          </span>
          {selectedAgent?.context_label && (
            <Chip variant="assist">{selectedAgent.context_label}</Chip>
          )}
          {liveState.busy && <ProgressRing size={16} />}
        </div>

        <div style={{ display: 'flex', alignItems: 'center', gap: '6px' }}>
          {selectedAgentId &&
            agentActionModules.map((mod) => {
              const route = mod.ui.routes.find((r) => r.placement === 'agent_action');
              return (
                <Button
                  key={`${mod.bundle}/${mod.module}`}
                  variant="tonal"
                  size="xs"
                  data-testid={`agent-action-${mod.module}`}
                  onClick={() =>
                    setActiveActionMod((prev) =>
                      prev?.module === mod.module ? null : mod,
                    )
                  }
                >
                  <User size={15} />
                  <span>{route?.title ?? mod.module}</span>
                </Button>
              );
            })}
          <IconButton
            label="Find"
            data-testid="chat-find-btn"
            onClick={() => setFindOpen((o) => !o)}
          >
            <Search size={18} />
          </IconButton>
          {selectedAgentId && (
            <Button
              variant="text"
              size="xs"
              data-testid="new-chat-btn"
              onClick={() => void onSelectAgent(null)}
            >
              <Plus size={16} />
              <span>{t('newAgent')}</span>
            </Button>
          )}
        </div>
      </div>

      {/* In-page find bar */}
      {findOpen && (
        <div
          data-testid="chat-find-bar"
          style={{
            maxWidth: '760px',
            width: '100%',
            marginInline: 'auto',
            marginBottom: '8px',
            display: 'flex',
            alignItems: 'center',
            gap: '8px',
            background: 'var(--md-sys-color-surface-container)',
            borderRadius: '12px',
            padding: '6px 10px',
            flexShrink: 0,
          }}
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
            style={{ flex: 1 }}
          />
          {findQuery && (
            <span style={{ fontSize: '12px', color: 'var(--md-sys-color-on-surface-variant)' }}>
              {matchedIndices.length === 0
                ? '0'
                : `${(activeMatchCursor % matchedIndices.length) + 1}/${matchedIndices.length}`}
            </span>
          )}
          <Button
            variant="text"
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
          >
            <X size={16} />
          </IconButton>
        </div>
      )}

      {/* Agent Action Microfrontend Panel (e.g., Persona) */}
      {activeActionMod && selectedAgentId && (
        <div
          data-testid={`agent-action-panel-${activeActionMod.module}`}
          style={{
            maxWidth: '760px',
            width: '100%',
            marginInline: 'auto',
            marginBottom: '12px',
            background: 'var(--md-sys-color-surface-container)',
            borderRadius: '16px',
            padding: '14px',
            display: 'flex',
            flexDirection: 'column',
            gap: '10px',
            maxHeight: '420px',
            overflow: 'auto',
            flexShrink: 0,
          }}
        >
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between' }}>
            <span style={{ fontWeight: 500 }}>
              {activeActionMod.ui.routes.find((r) => r.placement === 'agent_action')?.title ??
                activeActionMod.module}
            </span>
            <IconButton label={t('close')} onClick={() => setActiveActionMod(null)}>
              <X size={16} />
            </IconButton>
          </div>
          <ModuleMountView
            mod={activeActionMod}
            sdk={createSdkForModule(activeActionMod.module)}
            context={moduleContext}
            themeSnapshot={themeSnapshot}
            isCompact={isCompact}
            loadL1Module={loadL1Module}
          />
        </div>
      )}

      {/* Main Message Viewport */}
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
        style={{
          flex: 1,
          minHeight: 0,
          overflowY: 'auto',
          position: 'relative',
          paddingBottom: '12px',
        }}
      >
        {!selectedAgentId && rowCount === 0 && (
          <div
            data-testid="new-chat-empty-state"
            style={{
              maxWidth: '760px',
              marginInline: 'auto',
              paddingBlock: '48px',
              display: 'flex',
              flexDirection: 'column',
              alignItems: 'center',
              textAlign: 'center',
              gap: '12px',
            }}
          >
            <div
              style={{
                width: '48px',
                height: '48px',
                borderRadius: '16px',
                background: 'var(--md-sys-color-secondary-container)',
                color: 'var(--md-sys-color-on-secondary-container)',
                display: 'inline-flex',
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Sparkles size={22} />
            </div>
            <div style={{ fontSize: 'var(--md-sys-typescale-headline-small-size)', fontWeight: 500 }}>
              {t('newAgent')}
            </div>
            <div style={{ color: 'var(--md-sys-color-on-surface-variant)', maxWidth: '460px' }}>
              {models.length === 0 ? t('noModelsHint') : t('newAgentBlurb')}
            </div>
            {models.length === 0 && (
              <Button variant="tonal" onClick={onOpenSettings}>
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
                      onPreviewImage={onPreviewImage}
                    />
                  ) : (
                    <div
                      style={{
                        maxWidth: '760px',
                        marginInline: 'auto',
                        paddingBlock: '14px',
                        color: 'var(--md-sys-color-on-surface-variant)',
                        fontSize: '12px',
                      }}
                    >
                      {t('loadingConversation')}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>

      {showScrollBottom && (
        <div style={{ position: 'absolute', right: '24px', bottom: '128px', zIndex: 10 }}>
          <IconButton
            label="Scroll to bottom"
            variant="tonal"
            data-testid="scroll-bottom-btn"
            onClick={() => {
              atEndRef.current = true;
              setShowScrollBottom(false);
              if (rowCount > 0) {
                virtualizer.scrollToIndex(rowCount - 1, { align: 'end' });
              }
            }}
          >
            <ArrowDown size={18} />
          </IconButton>
        </div>
      )}

      {/* Inbox queue indicator */}
      {liveState.inbox.length > 0 && (
        <div
          data-testid="inbox-banner"
          style={{
            maxWidth: '760px',
            width: '100%',
            marginInline: 'auto',
            marginBottom: '6px',
            padding: '6px 14px',
            borderRadius: '12px',
            background: 'var(--md-sys-color-surface-container)',
            fontSize: '12px',
            color: 'var(--md-sys-color-on-surface-variant)',
            display: 'flex',
            justifyContent: 'space-between',
          }}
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
        onPreviewImage={onPreviewImage}
        onSend={handleSend}
        onInterrupt={async () => {
          await bridge.interrupt?.();
        }}
        onWithdraw={handleWithdraw}
        onRunSlash={async (line) => {
          if (selectedAgentId) await bridge.runSlash?.(selectedAgentId, line);
        }}
        onResolveSlash={bridge.resolveSlash}
        busy={liveState.busy}
        models={models}
        selectedModel={effectiveModel}
        selectedEffort={effectiveEffort}
        onSelectModel={(model) => {
          setDraftModel(model);
          if (selectedAgentId) void bridge.setModel?.(model);
        }}
        onSelectEffort={(effort) => {
          setDraftEffort(effort);
          if (selectedAgentId) void bridge.setEffort?.(effort);
        }}
        commands={commands}
        uploading={uploading}
      />
    </div>
  );
}
