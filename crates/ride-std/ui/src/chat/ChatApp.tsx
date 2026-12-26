import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useVirtualizer } from '@tanstack/react-virtual';
import { ArrowDown, SlidersHorizontal, Sparkles } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Button,
  ImageLightbox,
  PageTransition,
  SafeArea,
  Skeleton,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
  TopFab,
  useToast,
  type LightboxImage,
} from '@ride/ui';
import type { RideModuleSdk } from '@ride/sdk';
import { resolveMediaUrl } from '../shared/api';
import {
  chromeSlotText,
  uint8ArrayToBase64,
  type AgentView,
  type SlashAnswer,
} from '../shared/types';
import { AgentActivityFooter, deriveAgentActivityPhase } from './AgentActivityFooter';
import { AgentDrawer } from './AgentDrawer';
import { ChatNavDrawer } from './ChatNavDrawer';
import { ChatRow } from './ChatRow';
import { Composer, type ComposerAttachment } from './Composer';
import { QueuedMessagesCard } from './QueuedMessagesCard';
import { L2TopBar } from '../shared/L2TopBar';
import { ModuleConfigView } from '../config/ModuleConfigView';
import { MiniAppsView } from './MiniAppsView';
import { useChatSession } from './useChatSession';
import {
  REATTACH_THRESHOLD,
  useChatScrollAnchor,
  type ScrollAnchorVirtualizer,
} from './useChatScrollAnchor';

const DEFAULT_ESTIMATED_ROW_HEIGHT = 120;
const EMPTY_OPEN_ACTIVITY: Record<string, boolean> = {};

type ConfigTarget =
  | { scope: 'workspace'; section?: string }
  | { scope: 'agent'; agentId: string; fallbackName: string; section?: string };

type ChatSubView =
  | { kind: 'config'; target: ConfigTarget }
  | { kind: 'miniapps' };

export function ChatApp({ sdk }: { sdk: RideModuleSdk }) {
  const { t } = useTranslation();
  const { showToast } = useToast();
  const scrollContainerRef = useRef<HTMLDivElement>(null);
  const composerInputRef = useRef<HTMLTextAreaElement>(null);
  const virtualizerRef = useRef<ScrollAnchorVirtualizer | null>(null);
  const objectUrlsRef = useRef<Set<string>>(new Set());
  const sendBaseRowCountRef = useRef<number | null>(null);
  const [isPinned, setIsPinned] = useState(true);

  const {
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
    selectAgent: selectSessionAgent,
    deleteAgent,
    syncRowsForTick,
    ensureVisibleRowsLoaded,
  } = useChatSession(showToast);

  const [activityCache, setActivityCache] = useState<{
    agentId: string | null;
    open: Record<string, boolean>;
  }>({ agentId: null, open: EMPTY_OPEN_ACTIVITY });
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
  const [subView, setSubView] = useState<ChatSubView | null>(null);
  const [screenDragging, setScreenDragging] = useState(false);
  const [lightboxImage, setLightboxImage] = useState<LightboxImage | null>(null);

  const openActivity =
    activityCache.agentId === selectedAgentId ? activityCache.open : EMPTY_OPEN_ACTIVITY;

  const revokeAttachmentUrl = useCallback((url: string) => {
    if (objectUrlsRef.current.delete(url)) {
      URL.revokeObjectURL(url);
    }
  }, []);

  useEffect(() => {
    const urls = objectUrlsRef.current;
    return () => {
      for (const url of urls) {
        URL.revokeObjectURL(url);
      }
      urls.clear();
    };
  }, []);

  const selectAgent = useCallback(
    async (agentId: string | null) => {
      await selectSessionAgent(agentId);
      if (agentId === null) {
        setSending(false);
        sendBaseRowCountRef.current = null;
      }
    },
    [selectSessionAgent],
  );

  const topBarTitle = selectedAgent ? selectedAgent.name : t('newAgent');
  const welcomeMeta = chromeSlotText(chromeSlots, 'welcome_meta');
  const agentsFooter = chromeSlotText(chromeSlots, 'agents_footer');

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

  useEffect(() => {
    setPendingModelChange(null);
  }, [selectedAgentId]);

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
    anchorTo: 'end',
    followOnAppend: isPinned,
    scrollEndThreshold: isPinned ? REATTACH_THRESHOLD : -1,
    estimateSize: (index) => {
      const slot = rowSlots[index];
      if (slot === null) return 0;
      if (slot === undefined) {
        return activityPhase !== null && index === rowCount - 1 ? 0 : DEFAULT_ESTIMATED_ROW_HEIGHT;
      }
      if (slot.role !== 'User' && slot.parts.length === 0 && (slot.badges?.length ?? 0) === 0) {
        return 0;
      }
      return DEFAULT_ESTIMATED_ROW_HEIGHT;
    },
    overscan: 4,
    getItemKey: (index) => `${selectedAgentId ?? 'draft'}:${index}`,
  });

  virtualizerRef.current = virtualizer;
  const virtualItems = virtualizer.getVirtualItems();
  const totalSize = virtualizer.getTotalSize();
  const virtualItemsRef = useRef(virtualItems);
  virtualItemsRef.current = virtualItems;

  const {
    scrollContentRef,
    showScrollBottom,
    pinToBottom,
    onWheel: handleScrollWheel,
    onTouchStart: handleScrollTouchStart,
    onTouchMove: handleScrollTouchMove,
    onPointerDown: handleScrollPointerDown,
    onScroll: handleScroll,
  } = useChatScrollAnchor({
    selectedAgentId,
    rowCount,
    totalSize,
    tickSeq: tick.seq,
    trailingSlotRev,
    hasActivity: activityPhase !== null,
    scrollContainerRef,
    virtualizerRef,
    onPinnedChange: setIsPinned,
  });

  useEffect(() => {
    syncRowsForTick(virtualItemsRef.current.map((item) => item.index));
  }, [tick, syncRowsForTick]);

  useEffect(() => {
    ensureVisibleRowsLoaded(virtualItems.map((item) => item.index));
  }, [virtualItems, ensureVisibleRowsLoaded]);

  useEffect(() => {
    if (!sending) return;
    const base = sendBaseRowCountRef.current;
    if (liveState.busy || selectedAgent?.busy || (base !== null && rowCount > base)) {
      sendBaseRowCountRef.current = null;
      setSending(false);
    }
  }, [sending, liveState.busy, selectedAgent?.busy, rowCount]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (
        e.key !== 'Escape' ||
        e.defaultPrevented ||
        navDrawerOpen ||
        agentDrawerOpen ||
        subView !== null ||
        lightboxImage !== null
      ) {
        return;
      }
      if (document.querySelector('[data-open], [role="dialog"], [role="listbox"], [role="menu"]')) {
        return;
      }
      if (liveState.busy && selectedAgentRef.current) {
        e.preventDefault();
        void rpc({ op: 'interrupt', agent_id: selectedAgentRef.current }).catch((err) => {
          showToast(err instanceof Error ? err.message : String(err), 'error');
        });
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [navDrawerOpen, agentDrawerOpen, subView, lightboxImage, liveState.busy, rpc, showToast]);

  const hasOverlayOrSubView =
    lightboxImage !== null || navDrawerOpen || agentDrawerOpen || subView !== null;

  useEffect(() => {
    if (!hasOverlayOrSubView || !sdk.navigation.registerBackHandler) return;
    return sdk.navigation.registerBackHandler(() => {
      if (lightboxImage !== null) {
        setLightboxImage(null);
        return true;
      }
      if (agentDrawerOpen) {
        setAgentDrawerOpen(false);
        return true;
      }
      if (navDrawerOpen) {
        setNavDrawerOpen(false);
        return true;
      }
      if (subView !== null) {
        setSubView(null);
        return true;
      }
      return false;
    });
  }, [sdk, hasOverlayOrSubView, lightboxImage, agentDrawerOpen, navDrawerOpen, subView]);

  const handlePreviewImage = useCallback((src: string, alt?: string) => {
    setLightboxImage({ src, alt });
  }, []);

  const handleToggleActivity = useCallback(
    (key: string) => {
      setActivityCache((prev) => {
        const base = prev.agentId === selectedAgentId ? prev.open : EMPTY_OPEN_ACTIVITY;
        return {
          agentId: selectedAgentId,
          open: { ...base, [key]: !base[key] },
        };
      });
    },
    [selectedAgentId],
  );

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
          objectUrlsRef.current.add(previewUrl);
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
    const sentAttachments = attachments;
    const mediaHandles = sentAttachments.map((a) => a.handle);
    if (!text && mediaHandles.length === 0) return;
    setComposerText('');
    setAttachments([]);
    sendBaseRowCountRef.current = selectedAgentId ? rowCount : 0;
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
      for (const att of sentAttachments) {
        revokeAttachmentUrl(att.previewUrl);
      }
      pinToBottom(true, true);
    } catch (err) {
      sendBaseRowCountRef.current = null;
      setSending(false);
      showToast(err instanceof Error ? err.message : String(err), 'error');
      setComposerText(text);
      if (sentAttachments.length > 0) {
        setAttachments((prev) => [...sentAttachments, ...prev]);
      }
    }
  };

  const handleWithdraw = async (itemId?: string | null) => {
    if (!selectedAgentId || liveState.inbox.length === 0) return;
    try {
      const res = await rpc<{ text?: string; media?: string[] } | null>({
        op: 'withdraw',
        agent_id: selectedAgentId,
        ...(itemId ? { item_id: itemId } : {}),
      });
      if (!res) return;
      const nextText = (res.text ?? '').trim();
      const nextMedia = res.media ?? [];
      if (nextText) {
        setComposerText((prev) => (prev.trim() ? `${nextText}\n${prev}` : nextText));
      }
      if (nextMedia.length > 0) {
        const restored: ComposerAttachment[] = nextMedia.map((handle, idx) => ({
          id: `withdrawn-${Date.now()}-${idx}-${Math.random().toString(36).slice(2)}`,
          handle,
          previewUrl: resolveMediaUrl(selectedAgentId, handle),
          label: handle.split('/').pop() || 'image.png',
        }));
        setAttachments((prev) => [...restored, ...prev]);
      }
      requestAnimationFrame(() => {
        const el = composerInputRef.current;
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
      pinToBottom(true, true);
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    }
  };

  const openModuleConfig = useCallback((section?: string) => {
    setSubView({ kind: 'config', target: { scope: 'workspace', section } });
    setNavDrawerOpen(false);
    setAgentDrawerOpen(false);
  }, []);

  const openAgentConfig = useCallback(
    (agent: { id: string; name: string }, section?: string) => {
      setSubView({
        kind: 'config',
        target: {
          scope: 'agent',
          agentId: agent.id,
          fallbackName: agent.name,
          section,
        },
      });
      setNavDrawerOpen(false);
      setAgentDrawerOpen(false);
    },
    [],
  );

  const openMiniApps = useCallback(() => {
    setSubView({ kind: 'miniapps' });
    setNavDrawerOpen(false);
    setAgentDrawerOpen(false);
  }, []);

  const configTarget = subView?.kind === 'config' ? subView.target : null;
  const selectedConfigAgent =
    configTarget?.scope === 'agent'
      ? (agents.find((a) => a.id === configTarget.agentId) ?? null)
      : null;
  const configAgentName =
    configTarget?.scope === 'agent'
      ? (selectedConfigAgent?.name ?? configTarget.fallbackName)
      : null;
  const commandsRevision = useMemo(
    () => commands.map((c) => c.name).join('|'),
    [commands],
  );
  const configExternalRevision = useMemo(() => {
    if (!configTarget) return '';
    return configTarget.scope === 'agent'
      ? JSON.stringify(selectedConfigAgent)
      : JSON.stringify(models);
  }, [configTarget, selectedConfigAgent, models]);

  const pageTransitionKey =
    subView?.kind === 'miniapps'
      ? 'miniapps'
      : configTarget
        ? `config:${configTarget.scope}:${configTarget.scope === 'agent' ? configTarget.agentId : 'workspace'}`
        : 'chat';

  return (
    <div className="relative flex h-full min-h-0 flex-1 flex-col min-w-0 overflow-hidden">
      <PageTransition
        transitionKey={pageTransitionKey}
        variant="slide"
        direction={subView ? 1 : -1}
      >
        {subView?.kind === 'miniapps' ? (
          <MiniAppsView
            sdk={sdk}
            externalRevision={commandsRevision}
            onBack={() => {
              setSubView(null);
            }}
          />
        ) : configTarget ? (
          <ModuleConfigView
            sdk={sdk}
            agentId={configTarget.scope === 'agent' ? configTarget.agentId : null}
            agentName={configAgentName}
            initialSection={configTarget.section}
            externalRevision={configExternalRevision}
            onBack={() => {
              setSubView(null);
            }}
          />
        ) : (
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
          className="glass-pane-cobalt pointer-events-none absolute inset-x-3 bottom-3 z-30 flex items-center justify-center rounded-2xl border-2 border-dashed border-primary text-sm font-medium text-primary" /* ui-guideline-allow: dropzone */
          style={{ top: 'calc(0.75rem + max(var(--ride-window-chrome-top, 0px), var(--inset-top, 0px)))' }}
        >
          {t('dropFilesHere')}
        </div>
      )}

      <SafeArea
        bottom={false}
        minimum={{ top: 'var(--ride-window-chrome-top, 0px)' }}
        className="relative flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden"
      >
        <div
          ref={scrollContainerRef}
          data-testid="chat-scroll-viewport"
          onWheel={handleScrollWheel}
          onTouchStart={handleScrollTouchStart}
          onTouchMove={handleScrollTouchMove}
          onPointerDown={handleScrollPointerDown}
          onScroll={handleScroll}
          className="relative min-h-0 min-w-0 flex-1 overflow-x-hidden overflow-y-auto px-4 [overflow-anchor:none]"
          style={{
            paddingTop: 'calc(var(--ride-chrome-top, 72px) - var(--ride-window-chrome-top, 0px) + 8px)',
            paddingBottom: 12,
          }}
        >
          <PageTransition
            transitionKey={`${selectedAgentId ?? 'draft'}:${rowCount > 0 || activityPhase !== null ? 'stream' : 'empty'}`}
            className="origin-bottom"
          >
            <div ref={scrollContentRef}>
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
              {welcomeMeta && (
                <p
                  data-testid="chat-welcome-meta"
                  className="m-0 font-mono text-xs text-muted-foreground/75"
                >
                  {welcomeMeta}
                </p>
              )}
              {models.length === 0 && (
                <Button variant="tonal" onClick={() => openModuleConfig('providers')}>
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
                        onPreviewImage={handlePreviewImage}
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
            </div>
          </PageTransition>
        </div>
      </SafeArea>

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
                      onClick={() => pinToBottom(true, true)}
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
          onEdit={(item) => handleWithdraw(item.id)}
          onDelete={(item) => handleDeleteQueued(item)}
          onPreviewImage={(src, alt) => setLightboxImage({ src, alt })}
        />

        <Composer
          agentId={selectedAgentId}
          value={composerText}
          onChange={setComposerText}
          inputRef={composerInputRef}
          attachments={attachments}
          onAttachFiles={handleAttachFiles}
          onRemoveAttachment={(id) =>
            setAttachments((prev) => {
              const removed = prev.find((item) => item.id === id);
              if (removed) revokeAttachmentUrl(removed.previewUrl);
              return prev.filter((item) => item.id !== id);
            })
          }
          onPreviewImage={(src, alt) => setLightboxImage({ src, alt })}
          onSend={handleSend}
          onInterrupt={async () => {
            if (selectedAgentId) {
              try {
                await rpc({ op: 'interrupt', agent_id: selectedAgentId });
              } catch (err) {
                showToast(err instanceof Error ? err.message : String(err), 'error');
              }
            }
          }}
          onWithdraw={() => handleWithdraw()}
          onRunSlash={async (line) => {
            const trimmed = line.trim();
            const ans = await rpc<SlashAnswer | null>({
              op: 'resolve_slash',
              line: trimmed,
              selected: 0,
            }).catch(() => null);
            if (ans) {
              const args = ans.args.trim();
              if (ans.action === 'Config') {
                const parts = args ? args.split(/\s+/) : [];
                if (parts[0] === 'agent') {
                  if (selectedAgent) {
                    openAgentConfig(selectedAgent, parts[1] || undefined);
                  } else {
                    showToast(t('selectAgentFirst'), 'error');
                  }
                  return;
                }
                openModuleConfig(parts[0] || undefined);
                return;
              }
              if (ans.action === 'NewAgent') {
                if (!args) {
                  await selectAgent(null);
                  return;
                }
                const created = await rpc<AgentView>({
                  op: 'create_agent',
                  name: args,
                  model: effectiveModel || null,
                  effort: effectiveEffort,
                });
                if (created?.id) {
                  await selectAgent(created.id);
                }
                return;
              }
              if (ans.action === 'Models') {
                if (!args) {
                  openModuleConfig('providers');
                  return;
                }
                if (!selectedAgentId) {
                  setDraftModel(args);
                  return;
                }
              }
              if (ans.action === 'Modules') {
                void sdk.navigation.navigateApp('/central/detail');
                return;
              }
              if (ans.action === 'Reload') {
                try {
                  const res = await rpc<{ summary?: string }>({ op: 'reload_config' });
                  showToast(res?.summary || t('reloadedModuleConfig'), 'success');
                } catch (err) {
                  showToast(
                    t('reloadFailed', { error: err instanceof Error ? err.message : String(err) }),
                    'error',
                  );
                }
                return;
              }
            }
            if (selectedAgentId) {
              try {
                await rpc({ op: 'run_slash', agent_id: selectedAgentId, line: ans?.line ?? trimmed });
              } catch (err) {
                showToast(err instanceof Error ? err.message : String(err), 'error');
              }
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
          onConfigureModels={() => openModuleConfig('providers')}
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

      <L2TopBar
        title={topBarTitle}
        onTitleClick={selectedAgent ? () => openAgentConfig(selectedAgent) : undefined}
        titleActionLabel={selectedAgent ? t('configureAgent') : undefined}
        titleTrailing={
          selectedAgent ? (
            <SlidersHorizontal size={13} className="text-muted-foreground" />
          ) : undefined
        }
      />

      <ChatNavDrawer
        sdk={sdk}
        open={navDrawerOpen}
        onOpenChange={(next) => {
          setNavDrawerOpen(next);
          if (next) setAgentDrawerOpen(false);
        }}
        configActive={false}
        onOpenModuleConfig={openModuleConfig}
        miniAppsActive={false}
        onOpenMiniApps={openMiniApps}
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
        onConfigureAgent={(agent) => openAgentConfig(agent)}
        onDeleteAgent={deleteAgent}
        footerText={agentsFooter}
      />

      <ImageLightbox
        image={lightboxImage}
        onClose={() => setLightboxImage(null)}
        labels={{
          preview: t('preview'),
          zoomOut: t('zoomOut'),
          zoomIn: t('zoomIn'),
          resetZoom: t('resetZoom'),
          close: t('close'),
        }}
      />
    </div>
        )}
      </PageTransition>
    </div>
  );
}
