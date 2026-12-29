import { useEffect, useRef, useState } from 'react';
import {
  buildResourceSamplePoint,
  type ResourceSamplePoint,
} from '../screens/central/resourceFormat';
import { asHostFailure, type HostBridge } from './hostBridge';
import type { ClusterResourceSnapshot } from './hostTypes';

export interface ResourceStreamState {
  snapshot: ClusterResourceSnapshot | null;
  history: ResourceSamplePoint[];
  connecting: boolean;
  error: string | null;
}

const MAX_HISTORY_POINTS = 60;

export function useResourceStats({
  bridge,
  enabled,
  targetUrl,
}: {
  bridge: HostBridge;
  enabled: boolean;
  targetUrl: string | null;
}): ResourceStreamState {
  const [snapshot, setSnapshot] = useState<ClusterResourceSnapshot | null>(null);
  const [history, setHistory] = useState<ResourceSamplePoint[]>([]);
  const [connecting, setConnecting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const prevSnapshotRef = useRef<ClusterResourceSnapshot | null>(null);
  const streamGenRef = useRef(0);

  useEffect(() => {
    prevSnapshotRef.current = null;
    setSnapshot(null);
    setHistory([]);
    setError(null);
  }, [targetUrl]);

  useEffect(() => {
    if (!enabled || !bridge.subscribeResourceStats) {
      setConnecting(false);
      return;
    }

    const gen = ++streamGenRef.current;
    let cancelled = false;
    let activeStreamId: number | null = null;
    setConnecting(true);
    setError(null);

    const onSnapshot = (next: ClusterResourceSnapshot) => {
      if (cancelled || streamGenRef.current !== gen) return;
      const point = buildResourceSamplePoint(prevSnapshotRef.current, next);
      prevSnapshotRef.current = next;
      setSnapshot(next);
      setHistory((prev) => {
        const updated = [...prev, point];
        return updated.length > MAX_HISTORY_POINTS
          ? updated.slice(updated.length - MAX_HISTORY_POINTS)
          : updated;
      });
      setConnecting(false);
      setError(null);
    };

    void bridge
      .subscribeResourceStats(targetUrl, onSnapshot)
      .then((streamId) => {
        if (cancelled || streamGenRef.current !== gen) {
          void bridge.unsubscribeResourceStats?.(streamId).catch((err) => {
            console.warn('unsubscribe_resource_stats failed:', err);
          });
          return;
        }
        activeStreamId = streamId;
      })
      .catch((err) => {
        if (cancelled || streamGenRef.current !== gen) return;
        setConnecting(false);
        setError(asHostFailure(err).message);
      });

    return () => {
      cancelled = true;
      streamGenRef.current += 1;
      if (activeStreamId !== null) {
        const idToStop = activeStreamId;
        activeStreamId = null;
        void bridge.unsubscribeResourceStats?.(idToStop).catch((err) => {
          console.warn('unsubscribe_resource_stats failed:', err);
        });
      }
    };
  }, [bridge, enabled, targetUrl]);

  return {
    snapshot,
    history,
    connecting,
    error,
  };
}
