import { useCallback, useEffect, useRef, useState } from 'react';
import { asHostFailure, type HostBridge } from './hostBridge';
import type {
  AppUpdateCheckResult,
  AppUpdateProgressEvent,
  HostFailure,
  UpdateChannel,
} from './hostTypes';

export type AppUpdatePhase =
  | 'idle'
  | 'checking'
  | 'up_to_date'
  | 'available'
  | 'unsupported'
  | 'downloading'
  | 'verifying'
  | 'installing'
  | 'restarting'
  | 'android_permission_required'
  | 'android_installer_started'
  | 'error';

export interface AppUpdateProgress {
  bytesDone: number;
  bytesTotal: number | null;
}

export interface AppUpdaterController {
  supported: boolean;
  channel: UpdateChannel;
  phase: AppUpdatePhase;
  busy: boolean;
  result: AppUpdateCheckResult | null;
  progress: AppUpdateProgress | null;
  error: HostFailure | null;
  availableVersion: string | null;
  checkForUpdates: (opts?: { silent?: boolean; channel?: UpdateChannel }) => Promise<void>;
  selectChannel: (next: UpdateChannel) => Promise<void>;
  installUpdate: () => Promise<void>;
}

const STARTUP_SILENT_CHECK_DELAY_MS = 1200;

export function inferDefaultUpdateChannel(version?: string | null): UpdateChannel {
  const trimmed = version?.trim() ?? '';
  if (/-pr\.\d+/i.test(trimmed)) return 'pr';
  return trimmed.includes('-') ? 'beta' : 'stable';
}

export function useAppUpdater({
  bridge,
  channelPref,
  onChangeChannelPref,
  enabled,
  startupCheckDelayMs = STARTUP_SILENT_CHECK_DELAY_MS,
}: {
  bridge: HostBridge;
  channelPref: UpdateChannel | null;
  onChangeChannelPref: (next: UpdateChannel) => Promise<unknown>;
  enabled: boolean;
  startupCheckDelayMs?: number;
}): AppUpdaterController {
  const supported = Boolean(bridge.appUpdateCheck);
  const [phase, setPhase] = useState<AppUpdatePhase>('idle');
  const [result, setResult] = useState<AppUpdateCheckResult | null>(null);
  const [progress, setProgress] = useState<AppUpdateProgress | null>(null);
  const [pendingApkPath, setPendingApkPath] = useState<string | null>(null);
  const [error, setError] = useState<HostFailure | null>(null);

  const checkSeqRef = useRef(0);
  const startupCheckedRef = useRef(false);
  const activeChannelRef = useRef<UpdateChannel | null>(channelPref);
  activeChannelRef.current = channelPref;

  const resolvedChannel: UpdateChannel =
    result?.flavor === 'dev' || result?.channel === 'pr'
      ? 'pr'
      : (channelPref ?? result?.channel ?? inferDefaultUpdateChannel(result?.current_version));

  const busy =
    phase === 'checking' ||
    phase === 'downloading' ||
    phase === 'verifying' ||
    phase === 'installing' ||
    phase === 'restarting';

  const checkForUpdates = useCallback(
    async (opts?: { silent?: boolean; channel?: UpdateChannel }) => {
      if (!bridge.appUpdateCheck) return;
      const silent = Boolean(opts?.silent);
      const requestedChannel = opts?.channel ?? activeChannelRef.current ?? null;
      const seq = ++checkSeqRef.current;

      if (!silent) {
        setPhase('checking');
        setError(null);
      }

      try {
        const res = await bridge.appUpdateCheck(requestedChannel);
        if (checkSeqRef.current !== seq) return;
        setResult(res);
        setProgress(null);
        setError(null);
        if (res.status === 'update_available') {
          setPhase('available');
        } else if (res.status === 'unsupported_platform') {
          setPhase('unsupported');
        } else {
          setPendingApkPath(null);
          setPhase('up_to_date');
        }
      } catch (err) {
        if (checkSeqRef.current !== seq) return;
        if (silent) return;
        setError(asHostFailure(err));
        setPhase('error');
      }
    },
    [bridge],
  );

  // Run one non-blocking silent check after shell state loads.
  useEffect(() => {
    if (!enabled || !supported || startupCheckedRef.current) return undefined;
    const timer = setTimeout(() => {
      if (startupCheckedRef.current) return;
      startupCheckedRef.current = true;
      void checkForUpdates({ silent: true });
    }, startupCheckDelayMs);
    return () => clearTimeout(timer);
  }, [enabled, supported, startupCheckDelayMs, checkForUpdates]);

  const selectChannel = useCallback(
    async (next: UpdateChannel) => {
      if (busy) return;
      activeChannelRef.current = next;
      setPendingApkPath(null);
      setProgress(null);
      setError(null);
      try {
        await onChangeChannelPref(next);
      } catch (err) {
        setError(asHostFailure(err));
        setPhase('error');
        return;
      }
      await checkForUpdates({ silent: false, channel: next });
    },
    [busy, onChangeChannelPref, checkForUpdates],
  );

  const installUpdate = useCallback(async () => {
    if (busy) return;
    // Invalidate any in-flight checkForUpdates so it cannot clobber install progress.
    checkSeqRef.current += 1;

    // Fast path on Android: after granting "Install unknown apps", re-launch the verified cached APK directly.
    if (phase === 'android_permission_required' && pendingApkPath) {
      if (!bridge.installAndroidApk) {
        setError({
          code: 'update_android_install',
          message: 'Android installer bridge is unavailable',
        });
        setPhase('error');
        return;
      }
      const handoff = bridge.installAndroidApk(pendingApkPath);
      if (handoff === 'started') {
        setError(null);
        setPhase('android_installer_started');
        return;
      }
      if (handoff === 'permission_required') {
        return;
      }
      if (handoff === null) {
        setError({
          code: 'update_android_install',
          message: 'Android installer bridge is unavailable',
        });
        setPhase('error');
        return;
      }
      // If cached APK was evicted from cacheDir, fall through to re-download; otherwise surface error.
      if (handoff.error !== 'invalid apk path') {
        setError({ code: 'update_android_install', message: handoff.error });
        setPhase('error');
        return;
      }
      setPendingApkPath(null);
    }

    if (!bridge.appUpdateInstall) return;
    setError(null);
    setProgress({ bytesDone: 0, bytesTotal: null });
    setPhase('downloading');

    const onProgress = (event: AppUpdateProgressEvent) => {
      switch (event.phase) {
        case 'downloading':
          setPhase('downloading');
          setProgress({
            bytesDone: event.bytes_done,
            bytesTotal: event.bytes_total ?? null,
          });
          break;
        case 'verifying':
          setPhase('verifying');
          break;
        case 'installing':
          setPhase('installing');
          break;
        case 'restarting':
          setPhase('restarting');
          break;
        case 'apk_ready':
          setPendingApkPath(event.apk_path);
          setPhase('installing');
          break;
      }
    };

    try {
      const outcome = await bridge.appUpdateInstall(resolvedChannel, onProgress);
      if (outcome.status === 'restarting') {
        setPhase('restarting');
      } else if (outcome.status === 'android_installer_started') {
        setPhase('android_installer_started');
      } else if (outcome.status === 'android_permission_required') {
        setPendingApkPath(outcome.apk_path);
        setPhase('android_permission_required');
      } else if (outcome.status === 'apk_ready') {
        setError({
          code: 'update_android_install',
          message: 'Android installer bridge is unavailable',
        });
        setPhase('error');
      } else {
        setPendingApkPath(null);
        setPhase('up_to_date');
      }
    } catch (err) {
      setError(asHostFailure(err));
      setPhase('error');
    }
  }, [busy, phase, pendingApkPath, bridge, resolvedChannel]);

  const availableVersion =
    result?.status === 'update_available' && result.version ? result.version : null;

  return {
    supported,
    channel: resolvedChannel,
    phase,
    busy,
    result,
    progress,
    error,
    availableVersion,
    checkForUpdates,
    selectChannel,
    installUpdate,
  };
}
