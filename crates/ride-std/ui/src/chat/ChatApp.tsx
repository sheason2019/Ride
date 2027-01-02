import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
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
  isImeComposingEvent,
  useToast,
  type LightboxImage,
} from '@ride/ui';
import type { RideModuleSdk } from '@ride/sdk';
import { chromeSlotText, type PromptView } from '../shared/types';
import { AgentActivityFooter, deriveAgentActivityPhase } from './AgentActivityFooter';
import { AgentDrawer } from './AgentDrawer';
import { ChatNavDrawer } from './ChatNavDrawer';
import { ChatRow } from './ChatRow';
import { Composer } from './Composer';
import { useChatModelSelection } from './ModelSelector';
import { QueuedMessagesCard } from './QueuedMessagesCard';
import { L2TopBar } from '../shared/L2TopBar';
import { safeDecodeSegment, useModuleRoute } from '../shared/useModuleRoute';
import { ModuleConfigView } from '../config/ModuleConfigView';
import { MiniAppsView } from './MiniAppsView';
import { useChatComposerActions } from './useChatComposerActions';
import { useChatSession } from './useChatSession';
import {
  useChatScrollAnchor,
  type ScrollAnchorVirtualizer,
} from './useChatScrollAnchor';

const DEFAULT_ESTIMATED_ROW_HEIGHT = 120;
const EMPTY_OPEN_ACTIVITY: Record<string, boolean> = {};

interface VirtualizerInternals {
  _holdOffset?: number;
  pendingWrite?: { target: number; smooth: boolean } | null;
}

function isZeroHeightSlot(slot: PromptView | null): boolean {
  return (
    slot === null ||
    (slot.role !== 'User' && slot.parts.length === 0 && (slot.badges?.length ?? 0) === 0)
  );
}

function readTopClearancePx(): number {
  if (typeof window === 'undefined' || typeof getComputedStyle === 'undefined') {
    return 80;
  }
  const styles = getComputedStyle(document.documentElement);
  const parseVar = (name: string, fallback: number) => {
    const raw = parseFloat(styles.getPropertyValue(name));
    return Number.isFinite(raw) ? raw : fallback;
  };
  const chromeTop = parseVar('--ride-chrome-top', 72);
  const windowChromeTop = parseVar('--ride-window-chrome-top', 0);
  return Math.max(0, chromeTop - windowChromeTop) + 8;
}

type ConfigTarget =
  | { scope: 'workspace'; section?: string }
  | { scope: 'agent'; agentId: string; fallbackName: string; section?: string };

type ChatRoute =
  | { kind: 'chat'; agentId: string | null }
  | { kind: 'miniapps' }
  | { kind: 'config'; target: ConfigTarget };

function parseChatSubPath(subPath: string): ChatRoute {
  const qIdx = subPath.indexOf('?');
  const pathOnly = qIdx < 0 ? subPath : subPath.slice(0, qIdx);
  const search = qIdx < 0 ? '' : subPath.slice(qIdx + 1);
  const params = new URLSearchParams(search);
  const section = params.get('section')?.trim() || undefined;
  const parts = pathOnly.split('/').filter(Boolean);
  if (parts.length === 1 && parts[0] === 'miniapps') {
    return { kind: 'miniapps' };
  }
  if (parts.length === 1 && parts[0] === 'settings') {
    return { kind: 'config', target: { scope: 'workspace', section } };
  }
  if (parts.length === 3 && parts[0] === 'agents' && parts[2] === 'settings') {
    const agentId = safeDecodeSegment(parts[1]);
    if (agentId) {
      return {
        kind: 'config',
        target: {
          scope: 'agent',
          agentId,
          fallbackName: params.get('name')?.trim() || agentId,
          section,
        },
      };
    }
  }
  if (parts.length === 2 && parts[0] === 'agents') {
    const agentId = safeDecodeSegment(parts[1]);
    if (agentId) return { kind: 'chat', agentId };
  }
  return { kind: 'chat', agentId: null };
}

function formatChatSubPath(route: ChatRoute): string {
  if (route.kind === 'miniapps') return '/miniapps';
  if (route.kind === 'config') {
    const params = new URLSearchParams();
    if (route.target.section) params.set('section', route.target.section);
    if (route.target.scope === 'agent') {
      if (route.target.fallbackName && route.target.fallbackName !== route.target.agentId) {
        params.set('name', route.target.fallbackName);
      }
      const qs = params.toString();
      return `/agents/${encodeURIComponent(route.target.agentId)}/settings${qs ? `?${qs}` : ''}`;
    }
    const qs = params.toString();
    return `/settings${qs ? `?${qs}` : ''}`;
  }
  return route.agentId ? `/agents/${encodeURIComponent(route.agentId)}` : '/';
}

export function ChatApp({ sdk }: { sdk: RideModuleSdk }) {
  const { t } = useTranslation();
  const { showToast } = useToast();
  const scrollContainerRef = useRef<HTMLDivElement>(null);
  const composerInputRef = useRef<HTMLTextAreaElement>(null);
  const virtualizerRef = useRef<ScrollAnchorVirtualizer | null>(null);
  const pinToBottomRef = useRef<(smooth?: boolean, force?: boolean) => void>(() => {});
  const hydratedMeasuredKeysRef = useRef<Set<string>>(new Set());
  const zeroedKeysRef = useRef<Set<string>>(new Set());
  const [listPaddingTop, setListPaddingTop] = useState(readTopClearancePx);

  const {
    rpc,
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
    selectAgent: selectSessionAgent,
    deleteAgent,
    syncRowsForTick,
    ensureVisibleRowsLoaded,
  } = useChatSession(showToast);

  const resolveChatParent = useCallback(
    (rawSubPath: string): string | null => {
      const parsed = parseChatSubPath(rawSubPath);
      if (parsed.kind === 'chat') return null;
      if (parsed.kind === 'config' && parsed.target.scope === 'agent') {
        return `/agents/${encodeURIComponent(parsed.target.agentId)}`;
      }
      return selectedAgentRef.current
        ? `/agents/${encodeURIComponent(selectedAgentRef.current)}`
        : '/';
    },
    [selectedAgentRef],
  );
  const {
    subPath,
    direction: routeDirection,
    pushSubPath,
    replaceSubPath,
    goBackSubRoute,
  } = useModuleRoute(sdk, resolveChatParent);
  const chatRoute = useMemo(() => parseChatSubPath(subPath), [subPath]);

  const [activityCache, setActivityCache] = useState<{
    agentId: string | null;
    open: Record<string, boolean>;
  }>({ agentId: null, open: EMPTY_OPEN_ACTIVITY });
  const [navDrawerOpen, setNavDrawerOpen] = useState(false);
  const [agentDrawerOpen, setAgentDrawerOpen] = useState(false);
  const [screenDragging, setScreenDragging] = useState(false);
  const [lightboxImage, setLightboxImage] = useState<LightboxImage | null>(null);

  const openActivity =
    activityCache.agentId === selectedAgentId ? activityCache.open : EMPTY_OPEN_ACTIVITY;

  const {
    modelMenuOpen,
    setModelMenuOpen,
    setDraftSelection,
    resetDraftSelection,
    effectiveModel,
    effectiveEffort,
    modelStatus,
    rememberLastUsedModel,
    handleSelectModel,
  } = useChatModelSelection({
    models,
    modelsLoaded,
    agents,
    selectedAgentId,
    selectedAgent,
    rpc,
    showToast,
  });

  const openModuleConfig = useCallback(
    (section?: string) => {
      pushSubPath(
        formatChatSubPath({ kind: 'config', target: { scope: 'workspace', section } }),
      );
      setNavDrawerOpen(false);
      setAgentDrawerOpen(false);
    },
    [pushSubPath],
  );

  const openAgentConfig = useCallback(
    (agent: { id: string; name: string }, section?: string) => {
      pushSubPath(
        formatChatSubPath({
          kind: 'config',
          target: {
            scope: 'agent',
            agentId: agent.id,
            fallbackName: agent.name,
            section,
          },
        }),
      );
      setNavDrawerOpen(false);
      setAgentDrawerOpen(false);
    },
    [pushSubPath],
  );

  const resetSendingRef = useRef<() => void>(() => {});
  const selectAgent = useCallback(
    async (agentId: string | null) => {
      await selectSessionAgent(agentId);
      resetDraftSelection();
      if (agentId === null) {
        resetSendingRef.current();
      }
    },
    [selectSessionAgent, resetDraftSelection],
  );

  const lastSeenSubPathRef = useRef<string | null>(null);
  const lastSelfAgentSubPathRef = useRef<string | null>(null);
  const pendingRouteAgentRef = useRef<string | null>(null);

  useEffect(() => {
    const isInitial = lastSeenSubPathRef.current === null;
    const subPathChanged = lastSeenSubPathRef.current !== subPath;
    lastSeenSubPathRef.current = subPath;
    if (chatRoute.kind !== 'chat') return;
    const syncToRouteAgent = (targetId: string | null) => {
      pendingRouteAgentRef.current = targetId;
      void selectAgent(targetId)
        .catch((err) => {
          showToast(err instanceof Error ? err.message : String(err), 'error');
          if (pendingRouteAgentRef.current === targetId) {
            replaceSubPath('/');
          }
        })
        .finally(() => {
          if (pendingRouteAgentRef.current === targetId) {
            pendingRouteAgentRef.current = null;
          }
        });
    };
    if (isInitial) {
      if (chatRoute.agentId !== null && chatRoute.agentId !== selectedAgentRef.current) {
        syncToRouteAgent(chatRoute.agentId);
      }
      return;
    }
    if (subPathChanged && subPath !== lastSelfAgentSubPathRef.current) {
      if (chatRoute.agentId !== selectedAgentRef.current) {
        syncToRouteAgent(chatRoute.agentId);
      }
      return;
    }
    if (pendingRouteAgentRef.current !== null) return;
    const desired = formatChatSubPath({ kind: 'chat', agentId: selectedAgentId });
    if (subPath !== desired) {
      lastSelfAgentSubPathRef.current = desired;
      replaceSubPath(desired);
    }
  }, [subPath, chatRoute, selectedAgentId, selectedAgentRef, selectAgent, replaceSubPath, showToast]);

  const {
    composerText,
    setComposerText,
    attachments,
    uploading,
    sending,
    resetSendingState,
    handleAttachFiles,
    handleRemoveAttachment,
    handleSend,
    handleWithdraw,
    handleDeleteQueued,
    handleSendQueuedNow,
    handleInterrupt,
    handleCompact,
    handleRunSlash,
    handleResolveSlash,
  } = useChatComposerActions({
    sdk,
    rpc,
    showToast,
    selectedAgentId,
    selectedAgent,
    liveState,
    rowCount,
    models,
    modelsLoaded,
    effectiveModel,
    effectiveEffort,
    modelStatus,
    setModelMenuOpen,
    setDraftSelection,
    rememberLastUsedModel,
    selectAgent,
    openModuleConfig,
    openAgentConfig,
    composerInputRef,
    pinToBottomRef,
  });
  resetSendingRef.current = resetSendingState;

  const topBarTitle = selectedAgent ? selectedAgent.name : t('newAgent');
  const welcomeMeta = chromeSlotText(chromeSlots, 'welcome_meta');
  const agentsFooter = chromeSlotText(chromeSlots, 'agents_footer');

  useEffect(() => {
    if (navDrawerOpen || agentDrawerOpen) {
      window.getSelection?.()?.removeAllRanges();
    }
  }, [navDrawerOpen, agentDrawerOpen]);

  useEffect(() => {
    hydratedMeasuredKeysRef.current.clear();
    zeroedKeysRef.current.clear();
  }, [selectedAgentId]);

  useEffect(() => {
    const syncTopPadding = () => {
      const next = readTopClearancePx();
      setListPaddingTop((prev) => (prev === next ? prev : next));
    };
    syncTopPadding();
    const unsubInsets = sdk.layout.subscribeInsets?.(() => {
      syncTopPadding();
    });
    window.addEventListener('resize', syncTopPadding);
    return () => {
      unsubInsets?.();
      window.removeEventListener('resize', syncTopPadding);
    };
  }, [sdk]);

  const rowSlotsRef = useRef(rowSlots);
  rowSlotsRef.current = rowSlots;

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
    paddingStart: rowCount > 0 ? listPaddingTop : 0,
    paddingEnd: rowCount > 0 ? (activityPhase !== null ? 0 : 12) : 0,
    estimateSize: (index) =>
      activityPhase !== null && index === rowCount - 1 && !(index in rowSlots)
        ? 0
        : DEFAULT_ESTIMATED_ROW_HEIGHT,
    overscan: 8,
    getItemKey: (index) => `${selectedAgentId ?? 'draft'}:${index}`,
    scrollToFn: (offset, { adjustments = 0, behavior }, instance) => {
      const el = instance.scrollElement;
      if (!el) return;
      const internals = instance as unknown as VirtualizerInternals;
      const hold = internals._holdOffset ?? 0;
      if (adjustments !== 0 && hold === 0 && (!behavior || behavior === 'auto')) {
        const base = Math.abs(el.scrollTop - offset) > 0.5 ? el.scrollTop : offset;
        const next = Math.max(0, base + adjustments);
        instance.scrollOffset = base;
        if (internals.pendingWrite) {
          internals.pendingWrite.target = next;
        }
        el.scrollTop = next;
        return;
      }
      el.scrollTo?.({ top: offset + adjustments, behavior });
    },
  });

  virtualizerRef.current = virtualizer;
  const virtualItems = virtualizer.getVirtualItems();
  const totalSize = virtualizer.getTotalSize();
  const virtualItemsRef = useRef(virtualItems);
  virtualItemsRef.current = virtualItems;

  const {
    scrollContentRef,
    atEndRef,
    showScrollBottom,
    pinToBottom,
    onWheel: handleScrollWheel,
    onTouchStart: handleScrollTouchStart,
    onTouchMove: handleScrollTouchMove,
    onTouchEnd: handleScrollTouchEnd,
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
  });
  pinToBottomRef.current = pinToBottom;

  virtualizer.shouldAdjustScrollPositionOnItemSizeChange = (item, _delta, instance) => {
    if (atEndRef.current) return false;
    const scrollOffset = instance.scrollElement?.scrollTop ?? instance.scrollOffset ?? 0;
    const key = String(item.key);
    const wasHydratedMeasured = hydratedMeasuredKeysRef.current.has(key);
    if (item.index in rowSlotsRef.current) {
      hydratedMeasuredKeysRef.current.add(key);
    }
    return wasHydratedMeasured ? item.end <= scrollOffset : item.start < scrollOffset;
  };

  useLayoutEffect(() => {
    const scope = selectedAgentId ?? 'draft';
    const toZero: Array<{ idx: number; key: string }> = [];
    for (const [rawIdx, slot] of Object.entries(rowSlots)) {
      if (slot === undefined || !isZeroHeightSlot(slot)) continue;
      const idx = Number(rawIdx);
      if (idx < 0 || idx >= rowCount) continue;
      const key = `${scope}:${idx}`;
      if (!zeroedKeysRef.current.has(key)) {
        zeroedKeysRef.current.add(key);
        toZero.push({ idx, key });
      }
    }
    if (toZero.length === 0) return;
    queueMicrotask(() => {
      for (const { idx, key } of toZero) {
        if (idx < rowCount) {
          virtualizer.resizeItem(idx, 0);
          hydratedMeasuredKeysRef.current.add(key);
        }
      }
    });
  }, [rowSlots, rowCount, selectedAgentId, virtualizer]);

  useEffect(() => {
    const pendingHydrated: string[] = [];
    for (const item of virtualItems) {
      const slot = rowSlots[item.index];
      if (slot === undefined || isZeroHeightSlot(slot)) continue;
      const key = String(item.key);
      if (!hydratedMeasuredKeysRef.current.has(key)) {
        pendingHydrated.push(key);
      }
    }
    if (pendingHydrated.length === 0) return;
    const id = requestAnimationFrame(() => {
      for (const key of pendingHydrated) {
        hydratedMeasuredKeysRef.current.add(key);
      }
    });
    return () => cancelAnimationFrame(id);
  }, [virtualItems, rowSlots]);

  useEffect(() => {
    syncRowsForTick(virtualItemsRef.current.map((item) => item.index));
  }, [tick, syncRowsForTick]);

  useEffect(() => {
    ensureVisibleRowsLoaded(virtualItems.map((item) => item.index));
  }, [virtualItems, ensureVisibleRowsLoaded]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (isImeComposingEvent(e)) return;
      if (
        e.key !== 'Escape' ||
        e.defaultPrevented ||
        navDrawerOpen ||
        agentDrawerOpen ||
        chatRoute.kind !== 'chat' ||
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
  }, [navDrawerOpen, agentDrawerOpen, chatRoute.kind, lightboxImage, liveState.busy, rpc, showToast]);

  const hasOverlay = lightboxImage !== null || navDrawerOpen || agentDrawerOpen;

  useEffect(() => {
    if (!hasOverlay || !sdk.navigation.registerBackHandler) return;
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
      return false;
    });
  }, [sdk, hasOverlay, lightboxImage, agentDrawerOpen, navDrawerOpen]);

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

  const openMiniApps = useCallback(() => {
    pushSubPath('/miniapps');
    setNavDrawerOpen(false);
    setAgentDrawerOpen(false);
  }, [pushSubPath]);

  const configTarget = chatRoute.kind === 'config' ? chatRoute.target : null;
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
    chatRoute.kind === 'miniapps'
      ? 'miniapps'
      : configTarget
        ? `config:${configTarget.scope}:${configTarget.scope === 'agent' ? configTarget.agentId : 'workspace'}`
        : 'chat';

  return (
    <div className="relative flex h-full min-h-0 flex-1 flex-col min-w-0 overflow-hidden">
      <PageTransition
        transitionKey={pageTransitionKey}
        variant="slide"
        direction={routeDirection}
      >
        {chatRoute.kind === 'miniapps' ? (
          <MiniAppsView
            sdk={sdk}
            externalRevision={commandsRevision}
            onBack={goBackSubRoute}
          />
        ) : configTarget ? (
          <ModuleConfigView
            sdk={sdk}
            agentId={configTarget.scope === 'agent' ? configTarget.agentId : null}
            agentName={configAgentName}
            initialSection={configTarget.section}
            externalRevision={configExternalRevision}
            onBack={goBackSubRoute}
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
          onTouchEnd={handleScrollTouchEnd}
          onTouchCancel={handleScrollTouchEnd}
          onPointerDown={handleScrollPointerDown}
          onScroll={handleScroll}
          className="relative min-h-0 min-w-0 flex-1 overflow-x-hidden overflow-y-auto px-4 [overflow-anchor:none]"
          style={
            rowCount > 0
              ? { paddingTop: 0, paddingBottom: 0 }
              : { paddingTop: listPaddingTop, paddingBottom: 12 }
          }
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
                {modelsLoaded && models.length === 0 ? t('noModelsHint') : t('newAgentBlurb')}
              </p>
              {welcomeMeta && (
                <p
                  data-testid="chat-welcome-meta"
                  className="m-0 font-mono text-xs text-muted-foreground/75"
                >
                  {welcomeMeta}
                </p>
              )}
              {modelsLoaded && models.length === 0 && (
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
            {rowCount > 0 && activityPhase !== null ? (
              <div className="pb-3">
                <AgentActivityFooter phase={activityPhase} />
              </div>
            ) : (
              <AgentActivityFooter phase={activityPhase} />
            )}
          </div>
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
          onSendNow={handleSendQueuedNow}
          onEdit={(item) => handleWithdraw(item.id)}
          onDelete={handleDeleteQueued}
          onPreviewImage={(src, alt) => setLightboxImage({ src, alt })}
        />

        <Composer
          agentId={selectedAgentId}
          value={composerText}
          onChange={setComposerText}
          inputRef={composerInputRef}
          attachments={attachments}
          onAttachFiles={handleAttachFiles}
          onRemoveAttachment={handleRemoveAttachment}
          onPreviewImage={(src, alt) => setLightboxImage({ src, alt })}
          onSend={handleSend}
          onInterrupt={handleInterrupt}
          onWithdraw={handleWithdraw}
          onRunSlash={handleRunSlash}
          onResolveSlash={handleResolveSlash}
          busy={liveState.busy}
          usage={selectedAgent?.usage ?? null}
          onCompact={selectedAgentId ? handleCompact : undefined}
          models={models}
          modelsLoaded={modelsLoaded}
          selectedModel={effectiveModel}
          selectedEffort={effectiveEffort}
          modelMenuOpen={modelMenuOpen}
          onModelMenuOpenChange={setModelMenuOpen}
          onConfigureModels={() => openModuleConfig('providers')}
          onSelectModel={handleSelectModel}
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
