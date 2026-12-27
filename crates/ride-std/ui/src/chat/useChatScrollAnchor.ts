import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type MutableRefObject,
  type TouchEvent,
  type UIEvent,
  type WheelEvent,
} from 'react';

export const SCROLL_BUTTON_THRESHOLD = 40;
export const REATTACH_THRESHOLD = 12;
const UPWARD_INTENT_HOLD_MS = 250;

export interface ScrollAnchorVirtualizer {
  options: { count: number };
  getTotalSize?: () => number;
  scrollToEnd: (opts?: { behavior?: 'auto' | 'smooth' }) => void;
  cancelScroll: () => void;
}

export interface UseChatScrollAnchorOptions {
  selectedAgentId: string | null;
  rowCount: number;
  totalSize?: number;
  tickSeq: number;
  trailingSlotRev?: number;
  hasActivity: boolean;
  scrollContainerRef: MutableRefObject<HTMLDivElement | null>;
  virtualizerRef?: MutableRefObject<ScrollAnchorVirtualizer | null>;
}

interface ScrollMetrics {
  top: number;
  height: number;
  client: number;
  virtualTotal: number;
}

const EMPTY_METRICS: ScrollMetrics = { top: 0, height: 0, client: 0, virtualTotal: 0 };

function nowMs(): number {
  return typeof performance !== 'undefined' ? performance.now() : Date.now();
}

export function useChatScrollAnchor({
  selectedAgentId,
  rowCount,
  totalSize = 0,
  tickSeq,
  trailingSlotRev = 0,
  hasActivity,
  scrollContainerRef,
  virtualizerRef,
}: UseChatScrollAnchorOptions) {
  const scrollContentRef = useRef<HTMLDivElement>(null);
  const atEndRef = useRef(true);
  const totalSizeRef = useRef(totalSize);
  totalSizeRef.current = totalSize;
  const [showScrollBottom, setShowScrollBottom] = useState(false);

  const setPinned = useCallback((next: boolean) => {
    atEndRef.current = next;
  }, []);

  const lastScrollMetricsRef = useRef<ScrollMetrics>(EMPTY_METRICS);
  const lastPinTopRef = useRef<number | null>(null);
  const landedAgentRef = useRef<string | null>(null);
  const upwardIntentUntilRef = useRef(0);
  const pointerDownRef = useRef(false);
  const touchLastYRef = useRef<number | null>(null);

  const recordMetrics = useCallback(
    (el: HTMLDivElement, topOverride?: number) => {
      lastScrollMetricsRef.current = {
        top: topOverride ?? el.scrollTop,
        height: el.scrollHeight,
        client: el.clientHeight,
        virtualTotal: virtualizerRef?.current?.getTotalSize?.() ?? totalSizeRef.current,
      };
    },
    [virtualizerRef],
  );

  const unpinFromBottom = useCallback(() => {
    setPinned(false);
    lastPinTopRef.current = null;
    virtualizerRef?.current?.cancelScroll();
  }, [setPinned, virtualizerRef]);

  const pinToBottom = useCallback(
    (useVirtualEnd = false, force = false) => {
      if (force) {
        setPinned(true);
        upwardIntentUntilRef.current = 0;
        setShowScrollBottom(false);
      }
      if (useVirtualEnd && (virtualizerRef?.current?.options.count ?? 0) > 0) {
        virtualizerRef?.current?.scrollToEnd({ behavior: 'auto' });
      }
      const el = scrollContainerRef.current;
      if (!el) return;
      const maxTop = Math.max(0, el.scrollHeight - el.clientHeight);
      const distFromEnd = el.scrollHeight - el.scrollTop - el.clientHeight;
      if (maxTop > 0) {
        if (force || distFromEnd > 1) {
          lastPinTopRef.current = maxTop;
          el.scrollTop = el.scrollHeight;
          requestAnimationFrame(() => {
            if (lastPinTopRef.current === maxTop) {
              lastPinTopRef.current = null;
            }
          });
        }
      } else if (el.scrollTop !== 0) {
        el.scrollTop = 0;
      }
      recordMetrics(el, Math.min(el.scrollTop, maxTop));
    },
    [recordMetrics, scrollContainerRef, setPinned, virtualizerRef],
  );

  const resetForAgent = useCallback(() => {
    setPinned(true);
    landedAgentRef.current = null;
    lastPinTopRef.current = null;
    upwardIntentUntilRef.current = 0;
    pointerDownRef.current = false;
    lastScrollMetricsRef.current = EMPTY_METRICS;
    setShowScrollBottom(false);
  }, [setPinned]);

  useEffect(() => {
    resetForAgent();
  }, [selectedAgentId, resetForAgent]);

  useEffect(() => {
    const clearPointer = () => {
      pointerDownRef.current = false;
      touchLastYRef.current = null;
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== 'ArrowUp' && e.key !== 'PageUp' && e.key !== 'Home') return;
      const target = e.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable)
      ) {
        return;
      }
      const el = scrollContainerRef.current;
      if (el && el.scrollHeight > el.clientHeight + 1) {
        upwardIntentUntilRef.current = nowMs() + UPWARD_INTENT_HOLD_MS;
        unpinFromBottom();
      }
    };
    window.addEventListener('pointerup', clearPointer);
    window.addEventListener('pointercancel', clearPointer);
    window.addEventListener('keydown', onKeyDown);
    return () => {
      window.removeEventListener('pointerup', clearPointer);
      window.removeEventListener('pointercancel', clearPointer);
      window.removeEventListener('keydown', onKeyDown);
    };
  }, [scrollContainerRef, unpinFromBottom]);

  useLayoutEffect(() => {
    if (!atEndRef.current || (rowCount <= 0 && !hasActivity)) return;
    const firstLand = Boolean(
      selectedAgentId && rowCount > 0 && landedAgentRef.current !== selectedAgentId,
    );
    if (firstLand) {
      landedAgentRef.current = selectedAgentId;
    }
    pinToBottom(firstLand, firstLand);
    const id = requestAnimationFrame(() => {
      if (atEndRef.current) {
        pinToBottom(false, false);
      }
    });
    return () => cancelAnimationFrame(id);
  }, [selectedAgentId, rowCount, totalSize, tickSeq, trailingSlotRev, hasActivity, pinToBottom]);

  useEffect(() => {
    if (typeof ResizeObserver === 'undefined') return;
    const container = scrollContainerRef.current;
    const content = scrollContentRef.current;
    if (!container && !content) return;
    const ro = new ResizeObserver(() => {
      const el = scrollContainerRef.current;
      if (!el) return;
      if (atEndRef.current) {
        pinToBottom(false, false);
      } else if (el.scrollHeight <= el.clientHeight + 1) {
        setPinned(true);
        setShowScrollBottom(false);
      } else {
        const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
        setShowScrollBottom(dist > SCROLL_BUTTON_THRESHOLD && rowCount > 0);
      }
    });
    if (container) ro.observe(container);
    if (content) ro.observe(content);
    return () => ro.disconnect();
  }, [pinToBottom, scrollContainerRef, setPinned, selectedAgentId, rowCount]);

  const onWheel = useCallback(
    (e: WheelEvent<HTMLDivElement>) => {
      const el = scrollContainerRef.current;
      if (e.deltaY < 0 && el && el.scrollHeight > el.clientHeight + 1) {
        upwardIntentUntilRef.current = nowMs() + UPWARD_INTENT_HOLD_MS;
        unpinFromBottom();
      } else if (e.deltaY > 0) {
        upwardIntentUntilRef.current = 0;
      }
    },
    [scrollContainerRef, unpinFromBottom],
  );

  const onTouchStart = useCallback((e: TouchEvent<HTMLDivElement>) => {
    touchLastYRef.current = e.touches[0]?.clientY ?? null;
  }, []);

  const onTouchMove = useCallback(
    (e: TouchEvent<HTMLDivElement>) => {
      const lastY = touchLastYRef.current;
      const curY = e.touches[0]?.clientY;
      const el = scrollContainerRef.current;
      if (lastY == null || curY == null || !el) return;
      const stepDy = curY - lastY;
      if (Math.abs(stepDy) <= 1.5) return;
      touchLastYRef.current = curY;
      if (stepDy > 1.5 && el.scrollHeight > el.clientHeight + 1) {
        upwardIntentUntilRef.current = nowMs() + UPWARD_INTENT_HOLD_MS;
        unpinFromBottom();
      } else if (stepDy < -1.5) {
        upwardIntentUntilRef.current = 0;
      }
    },
    [scrollContainerRef, unpinFromBottom],
  );

  const onTouchEnd = useCallback(() => {
    touchLastYRef.current = null;
  }, []);

  const onPointerDown = useCallback(() => {
    pointerDownRef.current = true;
  }, []);

  const onScroll = useCallback(
    (e: UIEvent<HTMLDivElement>) => {
      const el = e.currentTarget;
      const distFromEnd = Math.max(0, el.scrollHeight - el.scrollTop - el.clientHeight);
      const prev = lastScrollMetricsRef.current;
      const virtualTotal = virtualizerRef?.current?.getTotalSize?.() ?? totalSizeRef.current;
      const prevDistFromEnd =
        prev.height > 0 ? Math.max(0, prev.height - prev.top - prev.client) : 0;
      const userUpwardActive = nowMs() < upwardIntentUntilRef.current || pointerDownRef.current;
      const layoutShrank =
        (prev.height > 0 && el.scrollHeight < prev.height - 0.5) ||
        (prev.virtualTotal > 0 && virtualTotal < prev.virtualTotal - 0.5);
      const isOwnPinReadBack =
        lastPinTopRef.current !== null && Math.abs(el.scrollTop - lastPinTopRef.current) <= 2;
      const grewWhilePinned =
        atEndRef.current &&
        prev.height > 0 &&
        el.scrollHeight > prev.height &&
        el.scrollTop >= prev.top - 2;
      if (atEndRef.current && !userUpwardActive && (isOwnPinReadBack || grewWhilePinned)) {
        if (distFromEnd > 1) {
          pinToBottom(false, false);
        } else {
          setShowScrollBottom(false);
          recordMetrics(el);
        }
        return;
      }

      if (
        atEndRef.current &&
        !userUpwardActive &&
        (layoutShrank || distFromEnd <= REATTACH_THRESHOLD)
      ) {
        if (distFromEnd > 1 && !layoutShrank) {
          pinToBottom(false, false);
        } else {
          setShowScrollBottom(false);
          recordMetrics(el);
        }
        return;
      }

      const movedUp = prev.height > 0 && el.scrollTop < prev.top - 0.5;
      const movedDown = el.scrollTop > prev.top + 0.5;
      const movedUpAwayFromBottom = movedUp && distFromEnd > prevDistFromEnd + 1;
      if (
        userUpwardActive ||
        (!layoutShrank && movedUpAwayFromBottom && distFromEnd > REATTACH_THRESHOLD)
      ) {
        unpinFromBottom();
        recordMetrics(el);
        setShowScrollBottom(distFromEnd > SCROLL_BUTTON_THRESHOLD && rowCount > 0);
        return;
      }

      if (atEndRef.current) {
        if (distFromEnd <= REATTACH_THRESHOLD) {
          setShowScrollBottom(false);
        } else {
          unpinFromBottom();
          setShowScrollBottom(distFromEnd > SCROLL_BUTTON_THRESHOLD && rowCount > 0);
        }
        recordMetrics(el);
        return;
      }

      const canReattach =
        el.scrollHeight <= el.clientHeight + 1 ||
        (movedDown && distFromEnd <= REATTACH_THRESHOLD) ||
        (distFromEnd <= 1 && nowMs() >= upwardIntentUntilRef.current);
      if (canReattach) {
        setPinned(true);
        setShowScrollBottom(false);
      } else {
        setShowScrollBottom(distFromEnd > SCROLL_BUTTON_THRESHOLD && rowCount > 0);
      }
      recordMetrics(el);
    },
    [pinToBottom, recordMetrics, unpinFromBottom, setPinned, rowCount, virtualizerRef],
  );

  return {
    scrollContentRef,
    atEndRef,
    showScrollBottom,
    pinToBottom,
    onWheel,
    onTouchStart,
    onTouchMove,
    onTouchEnd,
    onPointerDown,
    onScroll,
  };
}
