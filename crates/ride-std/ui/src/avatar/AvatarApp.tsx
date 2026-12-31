import { useCallback, useEffect, useMemo, useRef, useState, type DragEvent } from 'react';
import {
  Activity,
  Box,
  Radio,
  RotateCcw,
  ShieldAlert,
  Sliders,
  Sparkles,
} from 'lucide-react';
import {
  Badge,
  Button,
  SafeArea,
  TopFab,
  cn,
} from '@ride/ui';
import type { RideModuleSdk } from '@ride/sdk';
import { L2TopBar } from '../shared/L2TopBar';
import {
  fetchAvatarState,
  persistAvatarSettings,
  pushDirectiveToCentral,
  pushInterruptToCentral,
  removeCustomPreset,
  saveCustomPreset,
  subscribeAvatarStream,
} from './api';
import { DuplexPanel } from './components/DuplexPanel';
import { ModelsPanel, type CachedFileSummary } from './components/ModelsPanel';
import { MotionLabPanel } from './components/MotionLabPanel';
import { mergePresetCatalog } from './motion/presets';
import {
  DEFAULT_AVATAR_SETTINGS,
  type AvatarSettings,
  type OpenSourceVrmEntry,
  type ParametricPresetSpec,
  type PerformanceDirective,
} from './protocol/schema';
import { MicCaptureEngine, PcmPlaybackEngine } from './realtime/audioPipeline';
import {
  MiniCpmRealtimeClient,
  type RealtimeConnState,
  type RealtimeLogEntry,
  type UnitMetrics,
} from './realtime/minicpmClient';
import {
  AvatarStageController,
  type StageFrameStats,
} from './rig/AvatarStageController';
import {
  deleteCachedModel,
  getCachedModel,
  listCachedModels,
  putCachedModel,
} from './rig/modelCache';

const CHROME_TOP_EXPR = 'calc(var(--ride-chrome-top, 72px) + var(--inset-top, 0px))';
type DockTab = 'duplex' | 'motion' | 'models';

export function AvatarApp({ sdk }: { sdk: RideModuleSdk }) {
  const stageHostRef = useRef<HTMLDivElement | null>(null);
  const stageRef = useRef<AvatarStageController | null>(null);
  const playbackRef = useRef<PcmPlaybackEngine | null>(null);
  const micRef = useRef<MicCaptureEngine | null>(null);
  const rtClientRef = useRef<MiniCpmRealtimeClient | null>(null);

  const [dockTab, setDockTab] = useState<DockTab>('duplex');
  const [settings, setSettings] = useState<AvatarSettings>(DEFAULT_AVATAR_SETTINGS);
  const settingsRef = useRef(settings);
  settingsRef.current = settings;

  const [customPresets, setCustomPresets] = useState<ParametricPresetSpec[]>([]);
  const [externalClipIds, setExternalClipIds] = useState<string[]>([]);
  const [connState, setConnState] = useState<RealtimeConnState>('disconnected');
  const [sseConnected, setSseConnected] = useState(false);
  const [micActive, setMicActive] = useState(false);
  const [fcDuplex, setFcDuplex] = useState(true);
  const [lastUnitMetrics, setLastUnitMetrics] = useState<UnitMetrics | null>(null);
  const [spokenCaption, setSpokenCaption] = useState('');
  const [logs, setLogs] = useState<RealtimeLogEntry[]>([]);
  const [stats, setStats] = useState<StageFrameStats | null>(null);
  const [dragOver, setDragOver] = useState(false);
  const [busyModelId, setBusyModelId] = useState<string | null>(null);
  const [modelError, setModelError] = useState<string | null>(null);
  const [cachedFiles, setCachedFiles] = useState<CachedFileSummary[]>([]);

  const allPresets = useMemo(() => mergePresetCatalog(customPresets), [customPresets]);

  const appendLog = useCallback((entry: RealtimeLogEntry) => {
    setLogs((prev) => [entry, ...prev].slice(0, 60));
  }, []);

  const refreshCacheList = useCallback(async () => {
    const rows = await listCachedModels();
    setCachedFiles(rows);
  }, []);

  const applyAndSyncDirective = useCallback(
    (directive: PerformanceDirective, echoCentral = true) => {
      stageRef.current?.applyDirective(directive);
      if (echoCentral) {
        void pushDirectiveToCentral(directive);
      }
    },
    [],
  );

  const handleBargeIn = useCallback(
    (reason = 'manual_barge_in') => {
      playbackRef.current?.flush();
      rtClientRef.current?.sendBargeInCancel();
      stageRef.current?.bargeInInterrupt();
      void pushInterruptToCentral(reason);
      appendLog({
        id: `bi-${Date.now()}`,
        ts: Date.now(),
        kind: 'barge_in',
        text: `Barge-in (${reason}) -> fast crossFade to listen`,
      });
    },
    [appendLog],
  );

  // Mount Three.js stage, audio playback, realtime client & Central SSE stream
  useEffect(() => {
    const host = stageHostRef.current;
    if (!host) return;

    const playback = new PcmPlaybackEngine();
    const mic = new MicCaptureEngine();
    const stage = new AvatarStageController(host, setStats);
    stage.setAudioProvider(() => playback.sampleTelemetry());
    stage.setThemeMode(sdk.theme.getSnapshot().mode === 'dark');

    const unsubTheme = sdk.theme.onChange((snap) => {
      stage.setThemeMode(snap.mode === 'dark');
    });

    const rtClient = new MiniCpmRealtimeClient({
      onStateChange: (next) => setConnState(next),
      onDirective: (directive, strippedForbidden) => {
        stage.applyDirective(directive);
        void pushDirectiveToCentral(directive);
        if (strippedForbidden) {
          appendLog({
            id: `warn-${Date.now()}`,
            ts: Date.now(),
            kind: 'error',
            text: 'Safety net stripped forbidden raw skeleton fields from upstream payload.',
          });
        }
      },
      onAudioDelta: (b64, format, sampleRate) => {
        if (format === 'f32') {
          playback.enqueueFloat32Base64(b64, sampleRate);
        } else {
          playback.enqueuePcm16Base64(b64, sampleRate);
        }
      },
      onSpokenDelta: (delta) => setSpokenCaption((prev) => (prev + delta).slice(-280)),
      onBargeIn: (reason) => {
        playback.flush();
        stage.bargeInInterrupt();
        void pushInterruptToCentral(reason);
      },
      onUnitMetrics: (m) => setLastUnitMetrics(m),
      onLog: appendLog,
    });

    playbackRef.current = playback;
    micRef.current = mic;
    stageRef.current = stage;
    rtClientRef.current = rtClient;

    void fetchAvatarState().then((snap) => {
      setSettings(snap.settings);
      setCustomPresets(snap.customPresets);
      stage.setMotionOptions({
        audioMicroMotion: snap.settings.audioMicroMotion,
        lipSync: snap.settings.lipSync,
        safetyClamp: snap.settings.safetyClamp,
      });
      stage.setCustomPresets(snap.customPresets);
      stage.applyDirective(snap.activeDirective);
    });

    // Auto-mount local built-in Ride Devil Mascot VRM if bundled in dist/models/
    void fetch('./models/ride-mascot.vrm', { cache: 'no-cache' })
      .then(async (resp) => {
        if (!resp.ok) return;
        const buf = await resp.arrayBuffer();
        if (buf.byteLength < 16) return;
        const magic = new TextDecoder().decode(new Uint8Array(buf, 0, 4));
        if (magic !== 'glTF') return;
        if (!stageRef.current) return;
        await stageRef.current.loadVrmBuffer(buf, 'Ride 小恶魔看板娘 (Logo 3D)');
        setSettings((prev) => ({ ...prev, activeModelId: 'ride-devil-mascot' }));
        appendLog({
          id: `vrm-auto-${Date.now()}`,
          ts: Date.now(),
          kind: 'system',
          text: `Auto-loaded Ride Devil Mascot VRM (${(buf.byteLength / (1024 * 1024)).toFixed(2)} MB)`,
        });
      })
      .catch(() => {
        // Fallback to procedural rig quietly when local VRM is absent
      });

    void refreshCacheList();

    const unsubSse = subscribeAvatarStream(
      (event) => {
        if (event.type === 'snapshot') {
          setSettings(event.snapshot.settings);
          setCustomPresets(event.snapshot.customPresets);
          stage.setCustomPresets(event.snapshot.customPresets);
          stage.applyDirective(event.snapshot.activeDirective);
        } else if (event.type === 'directive') {
          stage.applyDirective(event.directive);
          appendLog({
            id: `sse-${Date.now()}-${Math.random().toString(16).slice(2, 6)}`,
            ts: Date.now(),
            kind: 'directive',
            text: `[${event.directive.source ?? 'agent'}] ${event.directive.emotion} / ${event.directive.gesture}`,
          });
        } else if (event.type === 'interrupt') {
          playback.flush();
          stage.bargeInInterrupt();
        } else if (event.type === 'presets_changed') {
          setCustomPresets(event.custom_presets);
          stage.setCustomPresets(event.custom_presets);
        } else if (event.type === 'settings_changed') {
          setSettings(event.settings);
        }
      },
      setSseConnected,
    );

    return () => {
      unsubSse();
      unsubTheme();
      mic.stop();
      rtClient.disconnect();
      playback.dispose();
      stage.dispose();
      stageRef.current = null;
    };
  }, [appendLog, refreshCacheList, sdk.theme]);

  // Sync motion options into stage when settings change
  useEffect(() => {
    stageRef.current?.setMotionOptions({
      audioMicroMotion: settings.audioMicroMotion,
      lipSync: settings.lipSync,
      safetyClamp: settings.safetyClamp,
    });
  }, [settings.audioMicroMotion, settings.lipSync, settings.safetyClamp]);

  const updateSettings = useCallback((patch: Partial<AvatarSettings>) => {
    setSettings((prev) => {
      const next = { ...prev, ...patch };
      void persistAvatarSettings(next);
      return next;
    });
  }, []);

  const handleToggleMic = useCallback(async () => {
    const mic = micRef.current;
    if (!mic) return;
    if (mic.active) {
      mic.stop();
      setMicActive(false);
      return;
    }
    try {
      await mic.start({
        onPcm16Chunk: (b64) => {
          if (rtClientRef.current?.activeProtocol !== 'llama-omni-backend') {
            rtClientRef.current?.sendAudioChunk(b64);
          }
        },
        onFloat32Chunk: (f32) => {
          if (rtClientRef.current?.activeProtocol === 'llama-omni-backend') {
            rtClientRef.current?.sendAudioChunk('', f32);
          }
        },
        onVoiceActivity: () => {
          if (settingsRef.current.autoBargeIn && playbackRef.current?.isSpeaking()) {
            handleBargeIn('mic_vad_barge_in');
          }
        },
      });
      setMicActive(true);
      appendLog({
        id: `mic-${Date.now()}`,
        ts: Date.now(),
        kind: 'system',
        text: 'Microphone capture active (16 kHz PCM16 uplink + local VAD barge-in)',
      });
    } catch (err) {
      appendLog({
        id: `mic-err-${Date.now()}`,
        ts: Date.now(),
        kind: 'error',
        text: err instanceof Error ? err.message : 'Failed to start microphone',
      });
    }
  }, [appendLog, handleBargeIn]);

  const loadVrmBytes = useCallback(
    async (id: string, name: string, bytes: ArrayBuffer) => {
      if (!stageRef.current) return;
      setBusyModelId(id);
      setModelError(null);
      try {
        await stageRef.current.loadVrmBuffer(bytes.slice(0), name);
        updateSettings({ activeModelId: id });
        appendLog({
          id: `vrm-${Date.now()}`,
          ts: Date.now(),
          kind: 'system',
          text: `Loaded VRM avatar: ${name}`,
        });
      } catch (err) {
        setModelError(err instanceof Error ? err.message : String(err));
      } finally {
        setBusyModelId(null);
      }
    },
    [appendLog, updateSettings],
  );

  const handleSelectCatalog = useCallback(
    async (entry: OpenSourceVrmEntry) => {
      setModelError(null);
      if (entry.kind === 'procedural') {
        stageRef.current?.mountFallbackRig();
        updateSettings({ activeModelId: entry.id });
        return;
      }
      if (!entry.url) return;
      setBusyModelId(entry.id);
      try {
        if (entry.kind === 'vrm-local') {
          const resp = await fetch(entry.url, { cache: 'no-cache' });
          if (!resp.ok) {
            throw new Error(`未找到本地模型 ${entry.url} (HTTP ${resp.status})`);
          }
          const bytes = await resp.arrayBuffer();
          await loadVrmBytes(entry.id, entry.name, bytes);
          return;
        }
        const cached = await getCachedModel(entry.id);
        let bytes: ArrayBuffer;
        if (cached) {
          bytes = cached.bytes;
        } else {
          const resp = await fetch(entry.url);
          if (!resp.ok) {
            throw new Error(`Failed to fetch ${entry.name} (HTTP ${resp.status})`);
          }
          bytes = await resp.arrayBuffer();
          await putCachedModel({
            id: entry.id,
            name: `${entry.name}.vrm`,
            kind: 'vrm',
            bytes,
            updatedAt: Date.now(),
          });
          await refreshCacheList();
        }
        await loadVrmBytes(entry.id, entry.name, bytes);
      } catch (err) {
        setModelError(err instanceof Error ? err.message : String(err));
        setBusyModelId(null);
      }
    },
    [loadVrmBytes, refreshCacheList, updateSettings],
  );

  const handleImportFile = useCallback(
    async (file: File) => {
      const lower = file.name.toLowerCase();
      if (!lower.endsWith('.vrm') && !lower.endsWith('.vrma')) {
        setModelError('仅支持 .vrm 角色文件或 .vrma 动作文件。');
        return;
      }
      setModelError(null);
      const bytes = await file.arrayBuffer();
      const id = `local-${file.name.replace(/[^a-z0-9._-]+/gi, '_')}`;
      const kind: 'vrm' | 'vrma' = lower.endsWith('.vrma') ? 'vrma' : 'vrm';
      await putCachedModel({ id, name: file.name, kind, bytes, updatedAt: Date.now() });
      await refreshCacheList();

      if (kind === 'vrm') {
        await loadVrmBytes(id, file.name, bytes);
      } else if (stageRef.current) {
        try {
          const clipId = file.name.replace(/\.vrma$/i, '').toLowerCase().replace(/[^a-z0-9]+/g, '_');
          await stageRef.current.loadVrmaBuffer(bytes.slice(0), clipId);
          setExternalClipIds((prev) => (prev.includes(clipId) ? prev : [...prev, clipId]));
          appendLog({
            id: `vrma-${Date.now()}`,
            ts: Date.now(),
            kind: 'system',
            text: `Imported .vrma clip: ${clipId}`,
          });
        } catch (err) {
          setModelError(err instanceof Error ? err.message : String(err));
        }
      }
    },
    [appendLog, loadVrmBytes, refreshCacheList],
  );

  const handleSelectCached = useCallback(
    async (id: string) => {
      const record = await getCachedModel(id);
      if (!record) return;
      if (record.kind === 'vrm') {
        await loadVrmBytes(record.id, record.name, record.bytes);
      } else if (stageRef.current) {
        try {
          const clipId = record.name.replace(/\.vrma$/i, '').toLowerCase().replace(/[^a-z0-9]+/g, '_');
          await stageRef.current.loadVrmaBuffer(record.bytes.slice(0), clipId);
          setExternalClipIds((prev) => (prev.includes(clipId) ? prev : [...prev, clipId]));
        } catch (err) {
          setModelError(err instanceof Error ? err.message : String(err));
        }
      }
    },
    [loadVrmBytes],
  );

  const handleDeleteCached = useCallback(
    async (id: string) => {
      await deleteCachedModel(id);
      await refreshCacheList();
      if (settings.activeModelId === id) {
        stageRef.current?.mountFallbackRig();
        updateSettings({ activeModelId: 'builtin-mannequin' });
      }
    },
    [refreshCacheList, settings.activeModelId, updateSettings],
  );

  const handleDrop = (e: DragEvent<HTMLDivElement>) => {
    e.preventDefault();
    setDragOver(false);
    const file = e.dataTransfer.files?.[0];
    if (file) void handleImportFile(file);
  };

  const telemetry = stats?.telemetry;

  return (
    <div className="relative flex h-full min-h-0 w-full flex-col overflow-hidden">
      <L2TopBar
        title="3D 数字人导演台"
        titleTrailing={
          <Badge variant={connState === 'connected' ? 'success' : 'secondary'} className="font-mono text-[10px]">
            {connState === 'connected' ? 'MINICPM-O LIVE' : 'OFFLINE'}
          </Badge>
        }
        onBack={sdk.navigation.goBack ? () => void sdk.navigation.goBack?.() : undefined}
        right={
          <TopFab
            shape="round"
            label="重置镜头"
            onClick={() => stageRef.current?.resetCamera()}
          >
            <RotateCcw size={18} strokeWidth={1.75} />
          </TopFab>
        }
      />

      <SafeArea
        bottomInset="keyboard"
        minimum={{ top: CHROME_TOP_EXPR }}
        className="min-h-0 flex-1 overflow-hidden px-3 pb-3 sm:px-4 sm:pb-4"
      >
        <div className="grid h-full min-h-0 w-full grid-cols-1 gap-4 lg:grid-cols-[minmax(0,1fr)_390px]">
          {/* 3D VRM Viewport */}
          <div
            onDragOver={(e) => {
              e.preventDefault();
              setDragOver(true);
            }}
            onDragLeave={() => setDragOver(false)}
            onDrop={handleDrop}
            className="glass-pane-card relative flex min-h-[340px] min-w-0 flex-1 flex-col overflow-hidden rounded-2xl"
          >
            <div ref={stageHostRef} className="h-full w-full flex-1" />

            {/* Top HUD telemetry strip */}
            <div className="pointer-events-none absolute inset-x-3 top-3 flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-1.5">
                <Badge variant="secondary" className="font-mono text-[11px]">
                  <Sparkles size={11} className="mr-1" />
                  {stats?.rigMeta.name ?? 'Studio Humanoid'}
                </Badge>
                {telemetry ? (
                  <>
                    <Badge variant="secondary" className="font-mono text-[11px]">
                      {telemetry.emotion} · {telemetry.gesture}
                    </Badge>
                    <Badge variant="secondary" className="font-mono text-[11px] tabular-nums">
                      amp {telemetry.effectiveAmplitude.toFixed(2)}x · {telemetry.effectiveTempo.toFixed(2)}x
                    </Badge>
                  </>
                ) : null}
              </div>

              {stats ? (
                <div className="flex items-center gap-1.5">
                  <Badge variant="secondary" className="font-mono text-[11px] tabular-nums">
                    <Activity size={11} className="mr-1" />
                    {stats.fps} FPS · buf {stats.telemetry.bufferFill}/30
                  </Badge>
                  {stats.telemetry.clampTriggers > 0 ? (
                    <Badge variant="secondary" className="font-mono text-[11px] tabular-nums">
                      clamped {stats.telemetry.clampTriggers}
                    </Badge>
                  ) : null}
                </div>
              ) : null}
            </div>

            {/* Bottom quick stage controls */}
            <div className="pointer-events-auto absolute inset-x-3 bottom-3 flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <Button variant="tonal" size="xs" onClick={() => handleBargeIn('stage_quick_barge_in')}>
                  <ShieldAlert size={13} />
                  Barge-In 打断
                </Button>
                <Button variant="ghost" size="xs" onClick={() => stageRef.current?.resetCamera()}>
                  <RotateCcw size={13} />
                  复位视角
                </Button>
              </div>
              <span className="font-mono text-[11px] text-muted-foreground">
                拖放 .vrm / .vrma 文件到舞台 · 拖拽旋转滚轮缩放
              </span>
            </div>

            {dragOver ? (
              <div
                className="glass-pane-cobalt pointer-events-none absolute inset-3 z-20 flex items-center justify-center rounded-xl border-2 border-dashed border-primary text-sm font-medium text-primary" /* ui-guideline-allow: dropzone */
              >
                松开以加载 .vrm 角色或 .vrma 动作
              </div>
            ) : null}
          </div>

          {/* Right Control Dock */}
          <aside className="flex min-h-0 min-w-0 flex-col gap-3 overflow-hidden">
            <div className="glass-pane-card grid shrink-0 grid-cols-3 gap-1 rounded-2xl p-1">
              {(
                [
                  { id: 'duplex', label: '全双工导演', icon: Radio },
                  { id: 'motion', label: '混合动作台', icon: Sliders },
                  { id: 'models', label: 'VRM 模型', icon: Box },
                ] as const
              ).map(({ id, label, icon: Icon }) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => setDockTab(id)}
                  className={cn(
                    'flex items-center justify-center gap-1.5 rounded-xl px-2 py-2 text-xs font-medium transition-colors',
                    dockTab === id
                      ? 'bg-primary text-primary-foreground shadow-sm'
                      : 'text-muted-foreground hover:text-foreground',
                  )}
                >
                  <Icon size={13} />
                  <span>{label}</span>
                </button>
              ))}
            </div>

            <div className="min-h-0 flex-1 overflow-y-auto overscroll-contain pr-0.5 pb-4">
              {dockTab === 'duplex' ? (
                <DuplexPanel
                  settings={settings}
                  connState={connState}
                  sseConnected={sseConnected}
                  micActive={micActive}
                  fcDuplex={fcDuplex}
                  lastUnitMetrics={lastUnitMetrics}
                  spokenCaption={spokenCaption}
                  logs={logs}
                  onUpdateSettings={updateSettings}
                  onToggleFcDuplex={setFcDuplex}
                  onConnect={(prompt) => {
                    playbackRef.current?.unlock();
                    rtClientRef.current?.connect({
                      url: settings.wsUrl,
                      modelName: settings.modelName,
                      systemPrompt: prompt,
                      fcDuplex,
                    });
                  }}
                  onDisconnect={() => rtClientRef.current?.disconnect()}
                  onToggleMic={() => void handleToggleMic()}
                  onBargeIn={() => handleBargeIn('panel_barge_in')}
                  onSendText={(txt) => {
                    playbackRef.current?.unlock();
                    setSpokenCaption('');
                    rtClientRef.current?.sendUserText(txt);
                  }}
                />
              ) : dockTab === 'motion' ? (
                <MotionLabPanel
                  settings={settings}
                  presets={allPresets}
                  externalClipIds={externalClipIds}
                  activeEmotion={telemetry?.emotion ?? 'neutral'}
                  activeGesture={telemetry?.gesture ?? 'idle'}
                  activeGaze={telemetry?.gaze ?? 'user'}
                  activeStance={telemetry?.stance ?? 'natural'}
                  activeHandPose={telemetry?.handPose ?? 'relaxed'}
                  activeFacialCue={telemetry?.facialCue ?? 'none'}
                  onEmitDirective={(d) => applyAndSyncDirective(d, true)}
                  onUpdateSettings={updateSettings}
                  onSaveCustomPreset={async (spec) => {
                    try {
                      const saved = await saveCustomPreset(spec);
                      setCustomPresets((prev) => [
                        ...prev.filter((p) => p.id !== saved.id),
                        saved,
                      ]);
                      stageRef.current?.setCustomPresets([
                        ...customPresets.filter((p) => p.id !== saved.id),
                        saved,
                      ]);
                    } catch {
                      // Standalone fallback without Central
                      setCustomPresets((prev) => [
                        ...prev.filter((p) => p.id !== spec.id),
                        spec,
                      ]);
                      stageRef.current?.setCustomPresets([
                        ...customPresets.filter((p) => p.id !== spec.id),
                        spec,
                      ]);
                    }
                  }}
                  onDeleteCustomPreset={async (id) => {
                    try {
                      await removeCustomPreset(id);
                    } catch {
                      // Standalone fallback
                    }
                    const next = customPresets.filter((p) => p.id !== id);
                    setCustomPresets(next);
                    stageRef.current?.setCustomPresets(next);
                  }}
                />
              ) : (
                <ModelsPanel
                  activeModelId={settings.activeModelId}
                  busyModelId={busyModelId}
                  errorText={modelError}
                  cachedFiles={cachedFiles}
                  onSelectCatalogEntry={(entry) => void handleSelectCatalog(entry)}
                  onImportLocalFile={(file) => void handleImportFile(file)}
                  onSelectCachedFile={(id) => void handleSelectCached(id)}
                  onDeleteCachedFile={(id) => void handleDeleteCached(id)}
                />
              )}
            </div>
          </aside>
        </div>
      </SafeArea>
    </div>
  );
}
