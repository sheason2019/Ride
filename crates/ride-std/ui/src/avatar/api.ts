/**
 * HTTP + SSE client bridging the Avatar UI to Central `ride-std-ext-avatar` WASM.
 * Degrades cleanly to local in-memory state when running standalone without Central.
 */

import {
  DEFAULT_AVATAR_SETTINGS,
  type AvatarSettings,
  type AvatarSnapshot,
  type AvatarStreamEvent,
  type ParametricPresetSpec,
  type PerformanceDirective,
} from './protocol/schema';

export async function avatarRpc<T>(body: Record<string, unknown>): Promise<T> {
  const resp = await fetch('./api/avatar/rpc', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(body),
  });
  const data = (await resp.json()) as { ok?: boolean; error?: string } & T;
  if (!resp.ok || data.ok === false) {
    throw new Error(data.error || `Avatar RPC failed (${resp.status})`);
  }
  return data;
}

export async function fetchAvatarState(): Promise<AvatarSnapshot> {
  try {
    const res = await avatarRpc<{ state: AvatarSnapshot }>({ op: 'get_state' });
    return res.state;
  } catch {
    return {
      settings: { ...DEFAULT_AVATAR_SETTINGS },
      activeDirective: {
        emotion: 'neutral',
        gesture: 'idle',
        gaze: 'user',
        intensity: 0.6,
        source: 'local',
        ts: Date.now(),
      },
      customPresets: [],
      recentDirectives: [],
    };
  }
}

export async function pushDirectiveToCentral(directive: PerformanceDirective): Promise<void> {
  try {
    await avatarRpc({ op: 'perform', directive });
  } catch {
    // standalone Vite preview without Ride Central
  }
}

export async function pushInterruptToCentral(reason: string): Promise<void> {
  try {
    await avatarRpc({ op: 'interrupt', reason });
  } catch {
    // standalone fallback
  }
}

export async function persistAvatarSettings(settings: AvatarSettings): Promise<void> {
  try {
    await avatarRpc({ op: 'save_settings', settings });
  } catch {
    // standalone fallback
  }
}

export async function saveCustomPreset(preset: ParametricPresetSpec): Promise<ParametricPresetSpec> {
  const res = await avatarRpc<{ preset: ParametricPresetSpec }>({ op: 'upsert_preset', preset });
  return res.preset;
}

export async function removeCustomPreset(id: string): Promise<void> {
  await avatarRpc({ op: 'delete_preset', id });
}

export function subscribeAvatarStream(
  onEvent: (event: AvatarStreamEvent) => void,
  onStatus?: (connected: boolean) => void,
): () => void {
  if (typeof EventSource === 'undefined') {
    onStatus?.(false);
    return () => {};
  }
  const source = new EventSource('./api/avatar/stream');
  source.onopen = () => onStatus?.(true);
  source.onerror = () => onStatus?.(false);
  source.onmessage = (msg) => {
    try {
      const parsed = JSON.parse(msg.data) as AvatarStreamEvent;
      onEvent(parsed);
    } catch {
      // ignore malformed SSE frame
    }
  };
  return () => {
    source.close();
    onStatus?.(false);
  };
}
