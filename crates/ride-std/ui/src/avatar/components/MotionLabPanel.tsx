import { useState } from 'react';
import { Plus, Sliders, Trash2, Zap } from 'lucide-react';
import {
  Badge,
  Button,
  GlassSection,
  GlassSectionHeader,
  Switch,
  Textarea,
} from '@ride/ui';
import {
  AVATAR_EMOTIONS,
  AVATAR_GAZES,
  AVATAR_STANCES,
  BODY_MASKS,
  FACIAL_CUES,
  HAND_POSES,
  type AvatarEmotion,
  type AvatarGaze,
  type AvatarSettings,
  type AvatarStance,
  type BodyMask,
  type FacialCue,
  type HandPose,
  type ParametricPresetSpec,
  type PerformanceDirective,
} from '../protocol/schema';

const SAMPLE_CUSTOM_PRESET = JSON.stringify(
  {
    id: 'polite_bow',
    label: 'Polite Bow',
    description: 'Gentle upper-body greeting bow with safe spine & head limits',
    durationSec: 1.5,
    loopClip: false,
    bodyMask: 'upper',
    defaultAmplitude: 1.0,
    defaultTempo: 1.0,
    defaultFadeMs: 240,
    tracks: {
      spine: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.45, rx: 14, ry: 0, rz: 0 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      head: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.45, rx: 12, ry: 0, rz: 0 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
    },
  },
  null,
  2,
);

export interface MotionLabPanelProps {
  settings: AvatarSettings;
  presets: readonly ParametricPresetSpec[];
  externalClipIds: readonly string[];
  activeEmotion: AvatarEmotion;
  activeGesture: string;
  activeGaze: AvatarGaze;
  activeStance: AvatarStance;
  activeHandPose: HandPose;
  activeFacialCue: FacialCue;
  onEmitDirective: (directive: PerformanceDirective) => void;
  onUpdateSettings: (patch: Partial<AvatarSettings>) => void;
  onSaveCustomPreset: (spec: ParametricPresetSpec) => Promise<void>;
  onDeleteCustomPreset: (id: string) => Promise<void>;
}

export function MotionLabPanel({
  settings,
  presets,
  externalClipIds,
  activeEmotion,
  activeGesture,
  activeGaze,
  activeStance,
  activeHandPose,
  activeFacialCue,
  onEmitDirective,
  onUpdateSettings,
  onSaveCustomPreset,
  onDeleteCustomPreset,
}: MotionLabPanelProps) {
  const [emotion, setEmotion] = useState<AvatarEmotion>(activeEmotion);
  const [gaze, setGaze] = useState<AvatarGaze>(activeGaze);
  const [stance, setStance] = useState<AvatarStance>(activeStance);
  const [handPose, setHandPose] = useState<HandPose>(activeHandPose);
  const [facialCue, setFacialCue] = useState<FacialCue>(activeFacialCue);
  const [bodyMask, setBodyMask] = useState<BodyMask>('upper');
  const [intensity, setIntensity] = useState(0.75);
  const [amplitude, setAmplitude] = useState(1.0);
  const [tempo, setTempo] = useState(1.0);
  const [fadeMs, setFadeMs] = useState(220);

  const [showBuilder, setShowBuilder] = useState(false);
  const [presetDraft, setPresetDraft] = useState(SAMPLE_CUSTOM_PRESET);
  const [builderError, setBuilderError] = useState<string | null>(null);

  const triggerGesture = (gestureId: string, overrideMask?: BodyMask) => {
    const preset = presets.find((p) => p.id === gestureId);
    const nextStance = preset?.defaultStance ?? stance;
    const nextHand = preset?.defaultHandPose ?? handPose;
    const nextCue = preset?.defaultFacialCue ?? 'none';
    setStance(nextStance);
    setHandPose(nextHand);
    setFacialCue(nextCue);
    onEmitDirective({
      emotion,
      gesture: gestureId,
      gaze,
      stance: nextStance,
      handPose: nextHand,
      facialCue: nextCue,
      intensity,
      amplitude,
      tempo,
      fadeMs,
      bodyMask: overrideMask ?? bodyMask,
      source: 'manual',
      ts: Date.now(),
    });
  };

  const triggerComboDemo = () => {
    onEmitDirective({
      emotion: 'playful',
      gesture: 'think_chin',
      gaze: 'side',
      intensity: 0.9,
      source: 'manual_combo',
      ts: Date.now(),
      sequence: [
        {
          gesture: 'think_chin',
          durationMs: 1400,
          emotion: 'thinking',
          stance: 'shy_inward',
          handPose: 'relaxed',
          facialCue: 'none',
          gaze: 'side',
        },
        {
          gesture: 'peace_pose',
          durationMs: 1700,
          emotion: 'playful',
          stance: 'playful_tilt',
          handPose: 'peace',
          facialCue: 'wink_right',
          gaze: 'user',
        },
        {
          gesture: 'wave',
          durationMs: 1500,
          emotion: 'enthusiastic',
          stance: 'confident_hip',
          handPose: 'open',
          facialCue: 'sparkle',
          gaze: 'user',
        },
      ],
    });
  };

  const handleEmotionPick = (next: AvatarEmotion) => {
    setEmotion(next);
    onEmitDirective({
      emotion: next,
      gesture: activeGesture || 'idle',
      gaze,
      stance,
      handPose,
      facialCue,
      intensity,
      amplitude,
      tempo,
      fadeMs,
      bodyMask,
      source: 'manual',
      ts: Date.now(),
    });
  };

  const handleGazePick = (next: AvatarGaze) => {
    setGaze(next);
    onEmitDirective({
      emotion,
      gesture: activeGesture || 'idle',
      gaze: next,
      stance,
      handPose,
      facialCue,
      intensity,
      amplitude,
      tempo,
      fadeMs,
      bodyMask,
      source: 'manual',
      ts: Date.now(),
    });
  };

  const handleSavePreset = async () => {
    setBuilderError(null);
    try {
      const parsed = JSON.parse(presetDraft) as ParametricPresetSpec;
      await onSaveCustomPreset(parsed);
      setShowBuilder(false);
    } catch (err) {
      setBuilderError(err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <div className="flex flex-col gap-4">
      <GlassSection variant="card">
        <GlassSectionHeader
          title="Three.js 动作参数调校台"
          description="直接调试本地预设动作的 amplitude / tempo / bodyMask 混合与安全钳位（不调用大模型）"
        />

        <div className="flex flex-col gap-3 px-4 py-3">
          <div className="flex flex-col gap-1.5">
            <span className="text-xs text-muted-foreground">情绪偏置 (Emotion)</span>
            <div className="flex flex-wrap gap-1.5">
              {AVATAR_EMOTIONS.map((item) => (
                <Button
                  key={item}
                  variant={emotion === item ? 'cobalt' : 'tonal'}
                  size="xs"
                  onClick={() => handleEmotionPick(item)}
                >
                  {item}
                </Button>
              ))}
            </div>
          </div>

          <div className="flex flex-col gap-1.5">
            <span className="text-xs text-muted-foreground">视线目标 (Gaze / vrm.lookAt)</span>
            <div className="flex flex-wrap gap-1.5">
              {AVATAR_GAZES.map((item) => (
                <Button
                  key={item}
                  variant={gaze === item ? 'cobalt' : 'tonal'}
                  size="xs"
                  onClick={() => handleGazePick(item)}
                >
                  {item}
                </Button>
              ))}
            </div>
          </div>

          <div className="flex flex-col gap-1.5">
            <span className="text-xs text-muted-foreground">站姿重心 (Stance)</span>
            <div className="flex flex-wrap gap-1.5">
              {AVATAR_STANCES.map((item) => (
                <Button
                  key={item}
                  variant={stance === item ? 'cobalt' : 'tonal'}
                  size="xs"
                  onClick={() => {
                    setStance(item);
                    onEmitDirective({
                      emotion,
                      gesture: activeGesture || 'idle',
                      gaze,
                      stance: item,
                      handPose,
                      facialCue,
                      intensity,
                      amplitude,
                      tempo,
                      fadeMs,
                      bodyMask,
                      source: 'manual',
                      ts: Date.now(),
                    });
                  }}
                >
                  {item}
                </Button>
              ))}
            </div>
          </div>

          <div className="flex flex-col gap-1.5">
            <span className="text-xs text-muted-foreground">手型 (Hand Pose)</span>
            <div className="flex flex-wrap gap-1.5">
              {HAND_POSES.map((item) => (
                <Button
                  key={item}
                  variant={handPose === item ? 'cobalt' : 'tonal'}
                  size="xs"
                  onClick={() => {
                    setHandPose(item);
                    onEmitDirective({
                      emotion,
                      gesture: activeGesture || 'idle',
                      gaze,
                      stance,
                      handPose: item,
                      facialCue,
                      intensity,
                      amplitude,
                      tempo,
                      fadeMs,
                      bodyMask,
                      source: 'manual',
                      ts: Date.now(),
                    });
                  }}
                >
                  {item}
                </Button>
              ))}
            </div>
          </div>

          <div className="flex flex-col gap-1.5">
            <span className="text-xs text-muted-foreground">微表情 (Facial Cue / Wink)</span>
            <div className="flex flex-wrap gap-1.5">
              {FACIAL_CUES.map((item) => (
                <Button
                  key={item}
                  variant={facialCue === item ? 'cobalt' : 'tonal'}
                  size="xs"
                  onClick={() => {
                    setFacialCue(item);
                    onEmitDirective({
                      emotion,
                      gesture: activeGesture || 'idle',
                      gaze,
                      stance,
                      handPose,
                      facialCue: item,
                      intensity,
                      amplitude,
                      tempo,
                      fadeMs,
                      bodyMask,
                      source: 'manual',
                      ts: Date.now(),
                    });
                  }}
                >
                  {item}
                </Button>
              ))}
            </div>
          </div>

          <div className="flex items-center justify-between gap-2 pt-1">
            <Button variant="cobalt" size="xs" onClick={triggerComboDemo}>
              <Zap size={12} />
              播放多拍连招演示 (思考 → 比耶 Wink → 挥手)
            </Button>
          </div>

          <div className="flex flex-col gap-1.5">
            <span className="text-xs text-muted-foreground">动作层掩码 (Body Mask)</span>
            <div className="flex flex-wrap gap-1.5">
              {BODY_MASKS.map((mask) => (
                <Button
                  key={mask}
                  variant={bodyMask === mask ? 'cobalt' : 'tonal'}
                  size="xs"
                  onClick={() => setBodyMask(mask)}
                >
                  {mask}
                </Button>
              ))}
            </div>
          </div>

          <div className="grid grid-cols-2 gap-3 pt-1">
            <label className="flex flex-col gap-1">
              <span className="flex justify-between text-xs text-muted-foreground">
                <span>Intensity</span>
                <span className="font-mono tabular-nums">{intensity.toFixed(2)}</span>
              </span>
              <input
                type="range"
                min={0}
                max={1}
                step={0.05}
                value={intensity}
                onChange={(e) => setIntensity(Number(e.target.value))}
                className="w-full accent-primary"
              />
            </label>

            <label className="flex flex-col gap-1">
              <span className="flex justify-between text-xs text-muted-foreground">
                <span>Amplitude</span>
                <span className="font-mono tabular-nums">{amplitude.toFixed(2)}x</span>
              </span>
              <input
                type="range"
                min={0.1}
                max={1.5}
                step={0.05}
                value={amplitude}
                onChange={(e) => setAmplitude(Number(e.target.value))}
                className="w-full accent-primary"
              />
            </label>

            <label className="flex flex-col gap-1">
              <span className="flex justify-between text-xs text-muted-foreground">
                <span>Tempo</span>
                <span className="font-mono tabular-nums">{tempo.toFixed(2)}x</span>
              </span>
              <input
                type="range"
                min={0.5}
                max={2.0}
                step={0.05}
                value={tempo}
                onChange={(e) => setTempo(Number(e.target.value))}
                className="w-full accent-primary"
              />
            </label>

            <label className="flex flex-col gap-1">
              <span className="flex justify-between text-xs text-muted-foreground">
                <span>CrossFade</span>
                <span className="font-mono tabular-nums">{fadeMs} ms</span>
              </span>
              <input
                type="range"
                min={80}
                max={800}
                step={20}
                value={fadeMs}
                onChange={(e) => setFadeMs(Number(e.target.value))}
                className="w-full accent-primary"
              />
            </label>
          </div>
        </div>
      </GlassSection>

      <GlassSection variant="card">
        <GlassSectionHeader
          title="参数化动作预设库"
          count={presets.length + externalClipIds.length}
          description="点击触发 crossFadeTo；支持 Agent 通过 avatar_upsert_preset 动态新增"
          actions={
            <Button variant="cobalt" size="sm" onClick={() => setShowBuilder((v) => !v)}>
              <Plus size={14} />
              新增预设
            </Button>
          }
        />

        {showBuilder ? (
          <div className="flex flex-col gap-2 px-4 py-3">
            {builderError ? (
              <div className="glass-mosaic-rose rounded-xl px-3 py-2 text-xs text-destructive">
                {builderError}
              </div>
            ) : null}
            <Textarea
              rows={9}
              value={presetDraft}
              onChange={(e) => setPresetDraft(e.target.value)}
              className="font-mono text-[11px]"
            />
            <div className="flex justify-end gap-2">
              <Button variant="ghost" size="xs" onClick={() => setShowBuilder(false)}>
                取消
              </Button>
              <Button variant="cobalt" size="xs" onClick={() => void handleSavePreset()}>
                <Sliders size={12} />
                安全校验并保存
              </Button>
            </div>
          </div>
        ) : null}

        <div className="grid grid-cols-2 gap-2 px-4 py-3">
          {presets.map((preset) => {
            const isActive = activeGesture === preset.id;
            return (
              <div key={preset.id} className="flex items-center gap-1">
                <Button
                  variant={isActive ? 'cobalt' : 'tonal'}
                  size="sm"
                  className="min-w-0 flex-1 justify-start truncate text-xs"
                  onClick={() => triggerGesture(preset.id, preset.bodyMask)}
                  title={preset.description}
                >
                  <Zap size={12} className="shrink-0" />
                  <span className="truncate">{preset.label}</span>
                </Button>
                {!preset.builtin ? (
                  <Button
                    variant="ghost"
                    size="xs"
                    aria-label={`Delete ${preset.id}`}
                    onClick={() => void onDeleteCustomPreset(preset.id)}
                  >
                    <Trash2 size={12} />
                  </Button>
                ) : null}
              </div>
            );
          })}
          {externalClipIds.map((clipId) => (
            <Button
              key={clipId}
              variant={activeGesture === clipId ? 'cobalt' : 'tonal'}
              size="sm"
              className="min-w-0 justify-start truncate text-xs"
              onClick={() => triggerGesture(clipId)}
            >
              <Badge variant="secondary" className="mr-1 font-mono text-[10px]">
                VRMA
              </Badge>
              <span className="truncate">{clipId}</span>
            </Button>
          ))}
        </div>
      </GlassSection>

      <GlassSection variant="card">
        <GlassSectionHeader
          title="实时增量微动作与安全网"
          description="仅在基础 Pose 上叠加经 30 帧滑动窗口滤波与骨骼钳位的微增量"
        />
        <div className="flex flex-col divide-y divide-glass-lead-line-subtle">
          <div className="flex min-h-[48px] items-center justify-between px-4 py-2">
            <div>
              <div className="text-sm text-foreground">音频韵律自发微动作</div>
              <div className="text-xs text-muted-foreground">随语音频谱能量驱动头部微点头与呼吸晃动</div>
            </div>
            <Switch
              checked={settings.audioMicroMotion}
              onCheckedChange={(checked) => onUpdateSettings({ audioMicroMotion: checked })}
            />
          </div>
          <div className="flex min-h-[48px] items-center justify-between px-4 py-2">
            <div>
              <div className="text-sm text-foreground">实时口型同步 (Lip-Sync)</div>
              <div className="text-xs text-muted-foreground">24 kHz 播放流映射到 VRM aa/ih/ou/ee/oh</div>
            </div>
            <Switch
              checked={settings.lipSync}
              onCheckedChange={(checked) => onUpdateSettings({ lipSync: checked })}
            />
          </div>
          <div className="flex min-h-[48px] items-center justify-between px-4 py-2">
            <div>
              <div className="text-sm text-foreground">Three.js 骨骼安全钳位网</div>
              <div className="text-xs text-muted-foreground">强制限制头颈脊柱肩肘安全角度，防止扭曲穿模</div>
            </div>
            <Switch
              checked={settings.safetyClamp}
              onCheckedChange={(checked) => onUpdateSettings({ safetyClamp: checked })}
            />
          </div>
          <div className="flex min-h-[48px] items-center justify-between px-4 py-2">
            <div>
              <div className="text-sm text-foreground">麦克风语音自动打断</div>
              <div className="text-xs text-muted-foreground">检测到用户插话时立刻停止播放并切到 listen</div>
            </div>
            <Switch
              checked={settings.autoBargeIn}
              onCheckedChange={(checked) => onUpdateSettings({ autoBargeIn: checked })}
            />
          </div>
        </div>
      </GlassSection>
    </div>
  );
}
