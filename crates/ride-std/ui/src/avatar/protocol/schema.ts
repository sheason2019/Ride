/**
 * Performance directive schema, MiniCPM-o 5.5 director contract,
 * parameterized preset specification, and open-source VRM catalog.
 */

export type AvatarEmotion =
  | 'neutral'
  | 'enthusiastic'
  | 'thinking'
  | 'gentle'
  | 'surprised'
  | 'playful';

export type AvatarGaze = 'user' | 'downward' | 'side' | 'upward';
export type BodyMask = 'upper' | 'head' | 'arms' | 'full';

export type AvatarStance =
  | 'natural'
  | 'playful_tilt'
  | 'confident_hip'
  | 'shy_inward'
  | 'attentive_lean';

export type HandPose = 'relaxed' | 'open' | 'peace' | 'point' | 'fist' | 'present';

export type FacialCue = 'none' | 'wink_left' | 'wink_right' | 'smug' | 'sparkle';

export type AllowedPresetBone =
  | 'hips'
  | 'spine'
  | 'chest'
  | 'upperChest'
  | 'neck'
  | 'head'
  | 'leftShoulder'
  | 'leftUpperArm'
  | 'leftLowerArm'
  | 'leftHand'
  | 'rightShoulder'
  | 'rightUpperArm'
  | 'rightLowerArm'
  | 'rightHand'
  | 'leftUpperLeg'
  | 'leftLowerLeg'
  | 'rightUpperLeg'
  | 'rightLowerLeg';

export const ALLOWED_PRESET_BONES: readonly AllowedPresetBone[] = [
  'hips',
  'spine',
  'chest',
  'upperChest',
  'neck',
  'head',
  'leftShoulder',
  'leftUpperArm',
  'leftLowerArm',
  'leftHand',
  'rightShoulder',
  'rightUpperArm',
  'rightLowerArm',
  'rightHand',
  'leftUpperLeg',
  'leftLowerLeg',
  'rightUpperLeg',
  'rightLowerLeg',
] as const;

export const AVATAR_STANCES: readonly AvatarStance[] = [
  'natural',
  'playful_tilt',
  'confident_hip',
  'shy_inward',
  'attentive_lean',
] as const;

export const HAND_POSES: readonly HandPose[] = [
  'relaxed',
  'open',
  'peace',
  'point',
  'fist',
  'present',
] as const;

export const FACIAL_CUES: readonly FacialCue[] = [
  'none',
  'wink_left',
  'wink_right',
  'smug',
  'sparkle',
] as const;

export const AVATAR_EMOTIONS: readonly AvatarEmotion[] = [
  'neutral',
  'enthusiastic',
  'thinking',
  'gentle',
  'surprised',
  'playful',
] as const;

export const AVATAR_GAZES: readonly AvatarGaze[] = [
  'user',
  'downward',
  'side',
  'upward',
] as const;

export const BODY_MASKS: readonly BodyMask[] = [
  'upper',
  'head',
  'arms',
  'full',
] as const;

export interface SequenceStep {
  gesture: string;
  durationMs?: number;
  emotion?: AvatarEmotion;
  stance?: AvatarStance;
  handPose?: HandPose;
  facialCue?: FacialCue;
  gaze?: AvatarGaze;
  amplitude?: number;
  tempo?: number;
  fadeMs?: number;
}

export interface PerformanceDirective {
  emotion: AvatarEmotion;
  gesture: string;
  gaze: AvatarGaze;
  /** Semantic performance intensity in [0.0, 1.0]. */
  intensity: number;
  /** Optional preset amplitude multiplier in [0.0, 1.5]. Defaults from intensity. */
  amplitude?: number;
  /** Optional playback tempo multiplier in [0.5, 2.0]. */
  tempo?: number;
  /** Cross-fade transition duration in milliseconds [80, 1200]. */
  fadeMs?: number;
  /** Optional sustain duration before returning to idle/listen [0, 8000]. */
  holdMs?: number;
  /** Which humanoid layer receives the gesture clip. */
  bodyMask?: BodyMask;
  /** Full-body weight-shift stance anchor. */
  stance?: AvatarStance;
  /** Finger curl hand shape. */
  handPose?: HandPose;
  /** Expressive anime eye/mouth cue (wink/smug/sparkle). */
  facialCue?: FacialCue;
  /** Optional multi-step choreography combo (up to 6 beats). */
  sequence?: SequenceStep[];
  /** True during user barge-in for low-latency attentive recovery. */
  interrupt?: boolean;
  source?: string;
  ts?: number;
}

export interface BoneKeyframe {
  /** Normalized progress in [0, 1]. */
  t: number;
  /** Delta pitch in degrees relative to natural standing pose. */
  rx: number;
  /** Delta yaw in degrees relative to natural standing pose. */
  ry: number;
  /** Delta roll in degrees relative to natural standing pose. */
  rz: number;
}

export interface ParametricPresetSpec {
  id: string;
  label: string;
  description: string;
  durationSec: number;
  loopClip: boolean;
  bodyMask: BodyMask;
  defaultAmplitude: number;
  defaultTempo: number;
  defaultFadeMs: number;
  defaultStance?: AvatarStance;
  defaultHandPose?: HandPose;
  defaultFacialCue?: FacialCue;
  tracks: Partial<Record<AllowedPresetBone, BoneKeyframe[]>>;
  builtin?: boolean;
}

export interface AvatarSettings {
  wsUrl: string;
  modelName: string;
  activeModelId: string;
  audioMicroMotion: boolean;
  lipSync: boolean;
  safetyClamp: boolean;
  autoBargeIn: boolean;
}

export interface AvatarSnapshot {
  settings: AvatarSettings;
  activeDirective: PerformanceDirective;
  customPresets: ParametricPresetSpec[];
  recentDirectives: PerformanceDirective[];
}

export type AvatarStreamEvent =
  | { type: 'snapshot'; snapshot: AvatarSnapshot }
  | { type: 'directive'; directive: PerformanceDirective }
  | { type: 'interrupt'; reason: string; ts: number }
  | { type: 'presets_changed'; custom_presets: ParametricPresetSpec[] }
  | { type: 'settings_changed'; settings: AvatarSettings };

export interface OpenSourceVrmEntry {
  id: string;
  name: string;
  author: string;
  license: string;
  url?: string;
  sizeHint: string;
  description: string;
  kind: 'procedural' | 'vrm-local' | 'vrm-remote';
}

export const OPEN_SOURCE_VRM_CATALOG: readonly OpenSourceVrmEntry[] = [
  {
    id: 'ride-devil-mascot',
    name: 'Ride 小恶魔看板娘 (Logo 3D)',
    author: 'Ride Studio',
    license: 'Ride Internal / Custom VRM 1.0',
    url: './models/ride-mascot.vrm',
    sizeHint: '本地内置',
    description: '由 Ride Logo 动漫少女转换绑骨的专属 VRM 1.0 角色（含口型、眨眼 wink、弹簧呆毛与裙摆）。',
    kind: 'vrm-local',
  },
  {
    id: 'builtin-mannequin',
    name: 'Studio Humanoid (Built-in)',
    author: 'Ride Avatar Rig',
    license: 'MIT OR Apache-2.0',
    sizeHint: '0 KB (offline)',
    description: 'Zero-download articulated 3D humanoid rig sharing the exact VRM motion pipeline.',
    kind: 'procedural',
  },
  {
    id: 'vrm-seed-san',
    name: 'Seed-san (VRM 1.0 Official)',
    author: 'VirtualCast / VRM Consortium',
    license: 'VRM Public License 1.0',
    url: 'https://raw.githubusercontent.com/vrm-c/vrm-specification/master/samples/Seed-san/vrm/Seed-san.vrm',
    sizeHint: '~10.9 MB',
    description: 'Official VRM 1.0 mascot with full visemes, expressions, lookAt eyes, and spring bones.',
    kind: 'vrm-remote',
  },
  {
    id: 'vrm-pixiv-sample',
    name: 'VRM1 Constraint Sample',
    author: 'pixiv Inc. (three-vrm)',
    license: 'VRM Public License 1.0',
    url: 'https://raw.githubusercontent.com/pixiv/three-vrm/dev/packages/three-vrm/examples/models/VRM1_Constraint_Twist_Sample.vrm',
    sizeHint: '~10.8 MB',
    description: 'Official pixiv three-vrm 1.0 character sample with twist constraints and expressions.',
    kind: 'vrm-remote',
  },
];

export const DEFAULT_AVATAR_SETTINGS: AvatarSettings = {
  wsUrl: 'ws://127.0.0.1:19095/backend',
  modelName: 'openbmb/MiniCPM-o-5_5',
  activeModelId: 'builtin-mannequin',
  audioMicroMotion: true,
  lipSync: true,
  safetyClamp: true,
  autoBargeIn: true,
};

export const MINICPM_DIRECTOR_SYSTEM_PROMPT = `You are a live full-duplex 3D Avatar performance director powered by MiniCPM-o 5.5.
Speak naturally and concisely to the user while silently directing the avatar's body language.

HARD RULES:
1. NEVER output raw skeletal rotations, quaternions, matrices, or per-frame joint coordinates.
2. Call the silent tool \`set_avatar_performance\` EAGERLY on the FIRST unit when you begin a reply, shift emotion/emphasis, or hear the user interrupt (immediately switch to gesture="listen" on barge-in) — do NOT wait until the end of your sentence.
3. Combine semantic channels naturally: \`stance\` (weight-shift posture), \`handPose\` (relaxed, open, peace, point, fist, present), \`facialCue\` (none, wink_left, wink_right, smug, sparkle), and short 2-4 step \`sequence\` combos when expressive choreography fits.
4. Keep spoken replies natural and NEVER read JSON or tool calls aloud.`;

export const MINICPM_PERFORMANCE_TOOL_SPEC = {
  type: 'function',
  name: 'set_avatar_performance',
  description:
    'Silently update the 3D VRM avatar semantic performance state (emotion, stance, handPose, facialCue, parameterized gesture or short multi-step sequence, gaze, intensity, amplitude, tempo) without interrupting speech.',
  parameters: {
    type: 'object',
    properties: {
      emotion: { type: 'string', enum: [...AVATAR_EMOTIONS] },
      gesture: {
        type: 'string',
        description:
          'Built-in preset (none, nod, shake_head, lean_forward, explain_right_hand, explain_both_hands, listen, wave, think_chin, shrug, celebrate, peace_pose, point_explain, curtsy_bow) or custom preset id.',
      },
      gaze: { type: 'string', enum: [...AVATAR_GAZES] },
      intensity: { type: 'number', minimum: 0, maximum: 1 },
      amplitude: { type: 'number', minimum: 0, maximum: 1.5 },
      tempo: { type: 'number', minimum: 0.5, maximum: 2.0 },
      fadeMs: { type: 'integer', minimum: 80, maximum: 1200 },
      bodyMask: { type: 'string', enum: [...BODY_MASKS] },
      stance: { type: 'string', enum: [...AVATAR_STANCES] },
      handPose: { type: 'string', enum: [...HAND_POSES] },
      facialCue: { type: 'string', enum: [...FACIAL_CUES] },
      sequence: {
        type: 'array',
        maxItems: 6,
        description: 'Optional short multi-beat combo of semantic gestures played sequentially.',
        items: {
          type: 'object',
          properties: {
            gesture: { type: 'string' },
            durationMs: { type: 'integer', minimum: 200, maximum: 6000 },
            emotion: { type: 'string', enum: [...AVATAR_EMOTIONS] },
            stance: { type: 'string', enum: [...AVATAR_STANCES] },
            handPose: { type: 'string', enum: [...HAND_POSES] },
            facialCue: { type: 'string', enum: [...FACIAL_CUES] },
            gaze: { type: 'string', enum: [...AVATAR_GAZES] },
            amplitude: { type: 'number', minimum: 0, maximum: 1.5 },
            tempo: { type: 'number', minimum: 0.5, maximum: 2.0 },
            fadeMs: { type: 'integer', minimum: 80, maximum: 1200 },
          },
          required: ['gesture'],
        },
      },
      interrupt: { type: 'boolean' },
    },
    required: ['emotion', 'gesture', 'gaze', 'intensity'],
  },
} as const;

/** Tool schema wrapped in OpenAI chat-tool shape required by llama-omni-server /backend FC mode. */
export const LLAMA_OMNI_PERFORMANCE_TOOL_SPEC = {
  type: 'function',
  function: {
    name: MINICPM_PERFORMANCE_TOOL_SPEC.name,
    description: MINICPM_PERFORMANCE_TOOL_SPEC.description,
    parameters: MINICPM_PERFORMANCE_TOOL_SPEC.parameters,
  },
} as const;

function clamp(v: number, min: number, max: number): number {
  if (!Number.isFinite(v)) return min;
  return Math.min(max, Math.max(min, v));
}

export function sanitizeSlug(raw: unknown): string {
  if (typeof raw !== 'string') return 'none';
  const slug = raw
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '_')
    .replace(/^_+|_+$/g, '')
    .slice(0, 48);
  return slug || 'none';
}

const EMOTION_SET = new Set<string>(AVATAR_EMOTIONS);
const GAZE_SET = new Set<string>(AVATAR_GAZES);
const MASK_SET = new Set<string>(BODY_MASKS);
const STANCE_SET = new Set<string>(AVATAR_STANCES);
const HAND_POSE_SET = new Set<string>(HAND_POSES);
const FACIAL_CUE_SET = new Set<string>(FACIAL_CUES);

function pickEnum<T extends string>(val: unknown, allowed: Set<string>): T | undefined {
  if (typeof val !== 'string') return undefined;
  const lower = val.trim().toLowerCase();
  return allowed.has(lower) ? (lower as T) : undefined;
}

function sanitizeSequenceSteps(raw: unknown): SequenceStep[] | undefined {
  if (!Array.isArray(raw) || raw.length === 0) return undefined;
  const steps: SequenceStep[] = [];
  for (const item of raw.slice(0, 6)) {
    if (!item || typeof item !== 'object' || Array.isArray(item)) continue;
    const obj = item as Record<string, unknown>;
    const durRaw =
      typeof obj.durationMs === 'number'
        ? obj.durationMs
        : typeof obj.duration_ms === 'number'
          ? obj.duration_ms
          : undefined;
    const fadeRaw =
      typeof obj.fadeMs === 'number'
        ? obj.fadeMs
        : typeof obj.fade_ms === 'number'
          ? obj.fade_ms
          : undefined;
    steps.push({
      gesture: sanitizeSlug(obj.gesture),
      durationMs:
        typeof durRaw === 'number' && Number.isFinite(durRaw)
          ? Math.round(clamp(durRaw, 200, 6000))
          : undefined,
      emotion: pickEnum<AvatarEmotion>(obj.emotion, EMOTION_SET),
      stance: pickEnum<AvatarStance>(obj.stance, STANCE_SET),
      handPose: pickEnum<HandPose>(obj.handPose ?? obj.hand_pose, HAND_POSE_SET),
      facialCue: pickEnum<FacialCue>(obj.facialCue ?? obj.facial_cue, FACIAL_CUE_SET),
      gaze: pickEnum<AvatarGaze>(obj.gaze, GAZE_SET),
      amplitude:
        typeof obj.amplitude === 'number' && Number.isFinite(obj.amplitude)
          ? clamp(obj.amplitude, 0, 1.5)
          : undefined,
      tempo:
        typeof obj.tempo === 'number' && Number.isFinite(obj.tempo)
          ? clamp(obj.tempo, 0.5, 2.0)
          : undefined,
      fadeMs:
        typeof fadeRaw === 'number' && Number.isFinite(fadeRaw)
          ? Math.round(clamp(fadeRaw, 80, 1200))
          : undefined,
    });
  }
  return steps.length > 0 ? steps : undefined;
}

/**
 * Validates and clamps any incoming performance directive.
 * Explicitly strips forbidden raw-skeleton fields to enforce Red Line #1.
 */
export function sanitizeDirective(
  raw: Record<string, unknown>,
  fallbackSource = 'manual',
): PerformanceDirective {
  const emotionRaw = typeof raw.emotion === 'string' ? raw.emotion.toLowerCase() : 'neutral';
  const emotion: AvatarEmotion = EMOTION_SET.has(emotionRaw)
    ? (emotionRaw as AvatarEmotion)
    : 'neutral';

  const gazeRaw = typeof raw.gaze === 'string' ? raw.gaze.toLowerCase() : 'user';
  const gaze: AvatarGaze = GAZE_SET.has(gazeRaw) ? (gazeRaw as AvatarGaze) : 'user';

  const intensity = clamp(typeof raw.intensity === 'number' ? raw.intensity : 0.6, 0, 1);

  const amplitude =
    typeof raw.amplitude === 'number' && Number.isFinite(raw.amplitude)
      ? clamp(raw.amplitude, 0, 1.5)
      : undefined;

  const tempo =
    typeof raw.tempo === 'number' && Number.isFinite(raw.tempo)
      ? clamp(raw.tempo, 0.5, 2.0)
      : undefined;

  const fadeRaw =
    typeof raw.fadeMs === 'number'
      ? raw.fadeMs
      : typeof raw.fade_ms === 'number'
        ? raw.fade_ms
        : undefined;
  const fadeMs =
    typeof fadeRaw === 'number' && Number.isFinite(fadeRaw)
      ? Math.round(clamp(fadeRaw, 80, 1200))
      : undefined;

  const holdRaw =
    typeof raw.holdMs === 'number'
      ? raw.holdMs
      : typeof raw.hold_ms === 'number'
        ? raw.hold_ms
        : undefined;
  const holdMs =
    typeof holdRaw === 'number' && Number.isFinite(holdRaw)
      ? Math.round(clamp(holdRaw, 0, 8000))
      : undefined;

  const bodyMask = pickEnum<BodyMask>(raw.bodyMask ?? raw.body_mask, MASK_SET);
  const stance = pickEnum<AvatarStance>(raw.stance, STANCE_SET);
  const handPose = pickEnum<HandPose>(raw.handPose ?? raw.hand_pose, HAND_POSE_SET);
  const facialCue = pickEnum<FacialCue>(raw.facialCue ?? raw.facial_cue, FACIAL_CUE_SET);
  const sequence = sanitizeSequenceSteps(raw.sequence);

  return {
    emotion,
    gesture: sanitizeSlug(raw.gesture),
    gaze,
    intensity,
    amplitude,
    tempo,
    fadeMs,
    holdMs,
    bodyMask,
    stance,
    handPose,
    facialCue,
    sequence,
    interrupt: Boolean(raw.interrupt),
    source: typeof raw.source === 'string' && raw.source.trim() ? raw.source : fallbackSource,
    ts: typeof raw.ts === 'number' && Number.isFinite(raw.ts) ? raw.ts : Date.now(),
  };
}

/**
 * Extracts a PerformanceDirective from raw JSON or non-spoken text stream chunks.
 * Rejects payloads containing forbidden raw-quaternion arrays.
 */
export function parseDirectiveFromPayload(
  rawText: string,
  source = 'minicpm',
): { directive: PerformanceDirective; strippedForbidden: boolean } | null {
  const trimmed = rawText.trim();
  if (!trimmed) return null;

  const candidates: string[] = [trimmed];
  const fenced = trimmed.match(/```(?:json)?\s*(\{[\s\S]*?\})\s*```/i);
  if (fenced?.[1]) candidates.unshift(fenced[1]);

  const firstBrace = trimmed.indexOf('{');
  const lastBrace = trimmed.lastIndexOf('}');
  if (firstBrace !== -1 && lastBrace > firstBrace) {
    candidates.push(trimmed.slice(firstBrace, lastBrace + 1));
  }

  for (const snippet of candidates) {
    try {
      const parsed: unknown = JSON.parse(snippet);
      if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) continue;
      const obj = parsed as Record<string, unknown>;
      const hasCoreKey =
        'emotion' in obj || 'gesture' in obj || 'gaze' in obj || 'intensity' in obj;
      if (!hasCoreKey) continue;
      const strippedForbidden =
        'quaternions' in obj || 'skeleton' in obj || 'bones' in obj || 'joints' in obj;
      return {
        directive: sanitizeDirective(obj, source),
        strippedForbidden,
      };
    } catch {
      // try next candidate
    }
  }
  return null;
}
