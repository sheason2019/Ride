/**
 * Four-Layer Hybrid Motion State Machine:
 *   Layer 0: Natural relaxed standing base pose + breathing + automatic blinking
 *   Layer 1: Parameterized preset gesture clips via THREE.AnimationMixer (`crossFadeTo`, `timeScale`, dual-layer masking)
 *   Layer 2: Real-time additive audio prosody micro-motions + lip-sync + emotion expressions + gaze
 *   Layer 3: 30-frame MotionBuffer low-pass filter + strict anatomical joint clamping
 */

import * as THREE from 'three';
import type {
  AllowedPresetBone,
  AvatarEmotion,
  AvatarGaze,
  AvatarStance,
  BodyMask,
  FacialCue,
  HandPose,
  ParametricPresetSpec,
  PerformanceDirective,
  SequenceStep,
} from '../protocol/schema';
import { STANCE_OFFSETS, applyHandPoseToRig } from './poses';
import {
  BUILTIN_PARAMETRIC_PRESETS,
  NATURAL_REST_POSE_DEG,
  compileParametricClip,
  mergePresetCatalog,
} from './presets';
import { DampedSpring, MotionBuffer, clampBoneEulerDeg } from './safety';
import type { AvatarRigAdapter } from '../rig/types';

const DEG2RAD = Math.PI / 180;

export interface AudioTelemetry {
  rms: number;
  onset: number;
  lowEnergy: number;
  midEnergy: number;
  highEnergy: number;
  speaking: boolean;
}

export const SILENT_AUDIO_TELEMETRY: AudioTelemetry = {
  rms: 0,
  onset: 0,
  lowEnergy: 0,
  midEnergy: 0,
  highEnergy: 0,
  speaking: false,
};

export interface MotionEngineTelemetry {
  emotion: AvatarEmotion;
  gesture: string;
  gaze: AvatarGaze;
  stance: AvatarStance;
  handPose: HandPose;
  facialCue: FacialCue;
  sequenceRemaining: number;
  intensity: number;
  effectiveAmplitude: number;
  effectiveTempo: number;
  bodyMask: BodyMask;
  bufferFill: number;
  clampTriggers: number;
  lipOpen: number;
  speaking: boolean;
  lastInterruptTs: number | null;
}

interface EmotionStyleBias {
  nodGain: number;
  swayGain: number;
  swayRate: number;
  headTiltDeg: number;
  expressions: Partial<Record<'happy' | 'relaxed' | 'surprised' | 'sad' | 'angry', number>>;
}

const EMOTION_STYLES: Record<AvatarEmotion, EmotionStyleBias> = {
  neutral: { nodGain: 0.7, swayGain: 0.65, swayRate: 1.0, headTiltDeg: 0, expressions: {} },
  enthusiastic: {
    nodGain: 1.35,
    swayGain: 1.25,
    swayRate: 1.35,
    headTiltDeg: 2.5,
    expressions: { happy: 0.78 },
  },
  thinking: {
    nodGain: 0.45,
    swayGain: 0.5,
    swayRate: 0.75,
    headTiltDeg: -6.5,
    expressions: { relaxed: 0.25 },
  },
  gentle: {
    nodGain: 0.85,
    swayGain: 0.75,
    swayRate: 0.82,
    headTiltDeg: 4.5,
    expressions: { happy: 0.35, relaxed: 0.55 },
  },
  surprised: {
    nodGain: 1.1,
    swayGain: 0.9,
    swayRate: 1.2,
    headTiltDeg: -2.0,
    expressions: { surprised: 0.8 },
  },
  playful: {
    nodGain: 1.2,
    swayGain: 1.15,
    swayRate: 1.25,
    headTiltDeg: 6.0,
    expressions: { happy: 0.65, relaxed: 0.2 },
  },
};

export interface HybridMotionOptions {
  audioMicroMotion: boolean;
  lipSync: boolean;
  safetyClamp: boolean;
}

export class AvatarMotionEngine {
  private rig: AvatarRigAdapter | null = null;
  private mixer: THREE.AnimationMixer | null = null;
  private primaryAction: THREE.AnimationAction | null = null;
  private headOverlayAction: THREE.AnimationAction | null = null;
  private externalClips = new Map<string, THREE.AnimationClip>();
  private presets: ParametricPresetSpec[] = [...BUILTIN_PARAMETRIC_PRESETS];

  private directive: PerformanceDirective = {
    emotion: 'neutral',
    gesture: 'idle',
    gaze: 'user',
    intensity: 0.6,
    source: 'init',
    ts: Date.now(),
  };

  private options: HybridMotionOptions = {
    audioMicroMotion: true,
    lipSync: true,
    safetyClamp: true,
  };

  private readonly motionBuffer = new MotionBuffer(30);
  private readonly nodSpring = new DampedSpring();
  private readonly yawSpring = new DampedSpring();
  private readonly gazeX = new DampedSpring();
  private readonly gazeY = new DampedSpring();

  private elapsed = 0;
  private blinkTimer = 3.2;
  private blinkPhase = -1;
  private returnToIdleAt = 0;
  private clampTriggers = 0;
  private lastInterruptTs: number | null = null;
  private lipOpen = 0;

  private activeStance: AvatarStance = 'natural';
  private curHipsOffset = new THREE.Vector3();
  private prevHandPose: HandPose = 'relaxed';
  private activeHandPose: HandPose = 'relaxed';
  private handBlend = 1;
  private activeFacialCue: FacialCue = 'none';
  private activePresetHasShoulder = false;

  private sequenceQueue: SequenceStep[] = [];
  private nextSequenceAt = 0;

  private readonly exprWeights: Record<string, number> = {
    happy: 0,
    relaxed: 0,
    surprised: 0,
    sad: 0,
    angry: 0,
    aa: 0,
    ih: 0,
    ou: 0,
    ee: 0,
    oh: 0,
  };

  private readonly scratchEuler = new THREE.Euler(0, 0, 0, 'XYZ');
  private readonly scratchQuat = new THREE.Quaternion();
  private readonly lookAtPos = new THREE.Vector3(0, 1.45, 2.2);

  attachRig(rig: AvatarRigAdapter): void {
    this.detachRig();
    this.rig = rig;
    this.applyNaturalRestPose();
    this.mixer = new THREE.AnimationMixer(rig.root);
    this.motionBuffer.reset();
    this.nodSpring.reset();
    this.yawSpring.reset();
    this.playPreset('idle', 0.75, 1.0, 200, 'upper', true);
  }

  detachRig(): void {
    if (this.mixer) {
      this.mixer.stopAllAction();
      this.mixer = null;
    }
    this.primaryAction = null;
    this.headOverlayAction = null;
    this.rig = null;
  }

  setOptions(next: Partial<HybridMotionOptions>): void {
    this.options = { ...this.options, ...next };
  }

  setCustomPresets(custom: readonly ParametricPresetSpec[]): void {
    this.presets = mergePresetCatalog(custom);
  }

  registerExternalClip(id: string, clip: THREE.AnimationClip): void {
    this.externalClips.set(id, clip);
  }

  getPresets(): readonly ParametricPresetSpec[] {
    return this.presets;
  }

  applyDirective(next: PerformanceDirective): void {
    // New top-level directive cancels any queued choreography combo
    if (next.sequence && next.sequence.length > 0) {
      this.sequenceQueue = next.sequence.slice(0, 6);
      this.nextSequenceAt = 0;
      const first = this.sequenceQueue.shift()!;
      this.applySingleDirective({
        ...next,
        gesture: first.gesture,
        emotion: first.emotion ?? next.emotion,
        gaze: first.gaze ?? next.gaze,
        stance: first.stance ?? next.stance,
        handPose: first.handPose ?? next.handPose,
        facialCue: first.facialCue ?? next.facialCue,
        amplitude: first.amplitude ?? next.amplitude,
        tempo: first.tempo ?? next.tempo,
        fadeMs: first.fadeMs ?? next.fadeMs,
        sequence: undefined,
      });
      this.nextSequenceAt = this.elapsed + (first.durationMs ?? 1500) / 1000;
      return;
    }
    this.sequenceQueue = [];
    this.nextSequenceAt = 0;
    this.applySingleDirective(next);
  }

  private applySingleDirective(next: PerformanceDirective): void {
    this.directive = next;
    const gesture = next.gesture === 'none' ? 'idle' : next.gesture;
    const preset = this.presets.find((p) => p.id === gesture);
    const externalClip = this.externalClips.get(gesture);

    const baseAmp = preset?.defaultAmplitude ?? 1.0;
    const amp =
      next.amplitude ?? Math.min(1.4, Math.max(0.25, baseAmp * (0.45 + next.intensity * 0.85)));
    const tempo = next.tempo ?? preset?.defaultTempo ?? 1.0;
    const fadeMs = next.interrupt
      ? Math.min(next.fadeMs ?? 120, 160)
      : (next.fadeMs ?? preset?.defaultFadeMs ?? 240);
    const mask: BodyMask = next.bodyMask ?? preset?.bodyMask ?? 'upper';

    if (next.stance) {
      this.activeStance = next.stance;
    } else if (preset?.defaultStance) {
      this.activeStance = preset.defaultStance;
    } else if (gesture === 'idle') {
      this.activeStance = 'natural';
    }

    const desiredHand: HandPose = next.handPose ?? preset?.defaultHandPose ?? (gesture === 'idle' ? 'relaxed' : this.activeHandPose);
    if (desiredHand !== this.activeHandPose) {
      this.prevHandPose = this.activeHandPose;
      this.activeHandPose = desiredHand;
      this.handBlend = 0;
    }

    this.activeFacialCue = next.facialCue ?? preset?.defaultFacialCue ?? 'none';
    this.activePresetHasShoulder = Boolean(
      preset?.tracks.leftShoulder || preset?.tracks.rightShoulder,
    );

    if (next.interrupt) {
      this.lastInterruptTs = Date.now();
    }

    if (externalClip) {
      this.playExternalClip(externalClip, amp, tempo, fadeMs, mask);
    } else if (preset) {
      this.playPreset(preset.id, amp, tempo, fadeMs, mask, preset.loopClip, next.holdMs);
    } else {
      this.playPreset('idle', 0.75, 1.0, fadeMs, 'upper', true);
    }
  }

  bargeInInterrupt(): void {
    this.sequenceQueue = [];
    this.nextSequenceAt = 0;
    this.lastInterruptTs = Date.now();
    this.nodSpring.impulse(18);
    this.applySingleDirective({
      emotion: this.directive.emotion,
      gesture: 'listen',
      gaze: 'user',
      stance: 'attentive_lean',
      handPose: 'relaxed',
      facialCue: 'none',
      intensity: 0.45,
      amplitude: 0.75,
      tempo: 1.05,
      fadeMs: 120,
      bodyMask: 'upper',
      interrupt: true,
      source: 'barge_in',
      ts: this.lastInterruptTs,
    });
  }

  private applyNaturalRestPose(): void {
    if (!this.rig) return;
    for (const bone of Object.keys(NATURAL_REST_POSE_DEG) as AllowedPresetBone[]) {
      const node = this.rig.getBoneNode(bone);
      if (!node) continue;
      const [rx, ry, rz] = NATURAL_REST_POSE_DEG[bone];
      node.rotation.set(rx * DEG2RAD, ry * DEG2RAD, rz * DEG2RAD, 'XYZ');
    }
  }

  private playPreset(
    presetId: string,
    amplitude: number,
    tempo: number,
    fadeMs: number,
    mask: BodyMask,
    loop: boolean,
    holdMs?: number,
  ): void {
    if (!this.rig || !this.mixer) return;
    const spec = this.presets.find((p) => p.id === presetId) ?? BUILTIN_PARAMETRIC_PRESETS[0];
    const { clip, clampedKeyframes } = compileParametricClip(
      spec,
      (bone) => this.rig?.getBoneNode(bone)?.name ?? null,
      amplitude,
      this.options.safetyClamp,
    );
    this.clampTriggers += clampedKeyframes;
    this.playClipOnLayer(clip, tempo, fadeMs, mask, loop, holdMs);
  }

  private playExternalClip(
    clip: THREE.AnimationClip,
    amplitude: number,
    tempo: number,
    fadeMs: number,
    mask: BodyMask,
  ): void {
    if (!this.mixer) return;
    const action = this.mixer.clipAction(clip);
    action.setEffectiveWeight(Math.min(1, Math.max(0.1, amplitude)));
    this.playClipOnLayer(clip, tempo, fadeMs, mask, false);
  }

  private playClipOnLayer(
    clip: THREE.AnimationClip,
    tempo: number,
    fadeMs: number,
    mask: BodyMask,
    loop: boolean,
    holdMs?: number,
  ): void {
    if (!this.mixer) return;
    const fadeSec = Math.min(1.2, Math.max(0.08, fadeMs / 1000));
    const action = this.mixer.clipAction(clip);
    action.reset();
    action.setLoop(loop ? THREE.LoopRepeat : THREE.LoopOnce, loop ? Infinity : 1);
    action.clampWhenFinished = !loop;
    action.timeScale = Math.min(2.0, Math.max(0.5, tempo));
    action.enabled = true;

    if (mask === 'head') {
      const prev = this.headOverlayAction;
      action.play();
      if (prev && prev !== action) {
        prev.crossFadeTo(action, fadeSec, true);
      } else {
        action.fadeIn(fadeSec);
      }
      this.headOverlayAction = action;
    } else {
      const prev = this.primaryAction;
      action.play();
      if (prev && prev !== action) {
        prev.crossFadeTo(action, fadeSec, true);
      } else {
        action.fadeIn(fadeSec);
      }
      this.primaryAction = action;
      if (!loop) {
        const clipDurationSec = clip.duration / action.timeScale;
        const extraHoldSec = (holdMs ?? 250) / 1000;
        this.returnToIdleAt = this.elapsed + clipDurationSec + extraHoldSec;
      } else {
        this.returnToIdleAt = 0;
      }
    }
  }

  update(dtRaw: number, audio: AudioTelemetry): MotionEngineTelemetry {
    const dt = Math.min(Math.max(dtRaw, 0.001), 0.05);
    this.elapsed += dt;

    // Advance multi-step choreography combo queue when scheduled beat arrives
    if (this.sequenceQueue.length > 0 && this.elapsed >= this.nextSequenceAt) {
      const nextStep = this.sequenceQueue.shift()!;
      this.applySingleDirective({
        ...this.directive,
        gesture: nextStep.gesture,
        emotion: nextStep.emotion ?? this.directive.emotion,
        gaze: nextStep.gaze ?? this.directive.gaze,
        stance: nextStep.stance ?? this.activeStance,
        handPose: nextStep.handPose ?? this.activeHandPose,
        facialCue: nextStep.facialCue ?? 'none',
        amplitude: nextStep.amplitude ?? this.directive.amplitude,
        tempo: nextStep.tempo ?? this.directive.tempo,
        fadeMs: nextStep.fadeMs ?? this.directive.fadeMs,
        sequence: undefined,
      });
      this.nextSequenceAt =
        this.sequenceQueue.length > 0
          ? this.elapsed + (nextStep.durationMs ?? 1500) / 1000
          : 0;
    } else if (
      this.sequenceQueue.length === 0 &&
      this.returnToIdleAt > 0 &&
      this.elapsed >= this.returnToIdleAt
    ) {
      this.returnToIdleAt = 0;
      this.activeFacialCue = 'none';
      if (this.activeHandPose !== 'relaxed') {
        this.prevHandPose = this.activeHandPose;
        this.activeHandPose = 'relaxed';
        this.handBlend = 0;
      }
      this.playPreset('idle', 0.75, 1.0, 380, 'upper', true);
    }

    // Layer 0: Restore clean natural rest pose before AnimationMixer + additive micro-motions
    // so un-keyed bones never accumulate rotational drift across frames.
    this.applyNaturalRestPose();

    // Layer 1: Advance AnimationMixer preset blending
    if (this.mixer) {
      this.mixer.update(dt);
    }

    // Layer 1.5: Apply smooth full-body stance offsets & hand finger curl pose
    if (this.rig) {
      const stanceSpec = STANCE_OFFSETS[this.activeStance];
      const stanceLerp = 1 - Math.exp(-dt * 5.5);
      this.curHipsOffset.x += (stanceSpec.hipsOffset[0] - this.curHipsOffset.x) * stanceLerp;
      this.curHipsOffset.y += (stanceSpec.hipsOffset[1] - this.curHipsOffset.y) * stanceLerp;
      this.curHipsOffset.z += (stanceSpec.hipsOffset[2] - this.curHipsOffset.z) * stanceLerp;
      this.rig.setHipsOffset(this.curHipsOffset.x, this.curHipsOffset.y, this.curHipsOffset.z);

      for (const [bone, degs] of Object.entries(stanceSpec.bones) as Array<
        [AllowedPresetBone, readonly [number, number, number]]
      >) {
        this.applyAdditiveBoneDelta(bone, degs[0], degs[1], degs[2]);
      }

      // Automatic subtle clavicle coupling when raising arms without explicit shoulder tracks
      if (!this.activePresetHasShoulder) {
        const lArm = this.rig.getBoneNode('leftUpperArm');
        const rArm = this.rig.getBoneNode('rightUpperArm');
        if (lArm) {
          const lift = Math.max(0, (lArm.rotation.z - -72 * DEG2RAD) / DEG2RAD);
          this.applyAdditiveBoneDelta('leftShoulder', 0, 0, Math.min(10, lift * 0.14));
        }
        if (rArm) {
          const lift = Math.max(0, (72 * DEG2RAD - rArm.rotation.z) / DEG2RAD);
          this.applyAdditiveBoneDelta('rightShoulder', 0, 0, -Math.min(10, lift * 0.14));
        }
      }

      this.handBlend = Math.min(1, this.handBlend + dt * 6.5);
      applyHandPoseToRig(this.rig, this.prevHandPose, this.activeHandPose, this.handBlend);
    }

    // Layer 2 + Layer 3: Real-time additive micro-motions (breathing + audio prosody) through 30-frame MotionBuffer
    const style = EMOTION_STYLES[this.directive.emotion];
    const intensity = this.directive.intensity;
    const microGain = this.options.audioMicroMotion ? 0.55 + intensity * 0.65 : 0;

    if (audio.onset > 0.16 && this.options.audioMicroMotion) {
      this.nodSpring.impulse(audio.onset * 55 * style.nodGain * (0.6 + intensity * 0.6));
      this.yawSpring.impulse((Math.sin(this.elapsed * 3.7) > 0 ? 1 : -1) * audio.onset * 28 * style.swayGain);
    }
    const nodDelta = this.nodSpring.step(0, dt, 78, 13);
    const yawDelta = this.yawSpring.step(0, dt, 42, 10);

    const speechEnergy = this.options.audioMicroMotion ? Math.min(1, audio.rms * 3.2) : 0;
    const breath = Math.sin(this.elapsed * 1.45);
    const sway = Math.sin(this.elapsed * 0.85 * style.swayRate);
    const rawMicro = {
      headPitch:
        (breath * 1.1 + nodDelta * 0.55 + Math.sin(this.elapsed * 5.2) * speechEnergy * 4.5 * style.nodGain) *
        Math.max(0.25, microGain),
      headYaw: (sway * 2.6 + yawDelta * 0.45) * Math.max(0.2, microGain),
      headRoll:
        style.headTiltDeg * (0.45 + intensity * 0.55) +
        Math.cos(this.elapsed * 0.65 * style.swayRate) * 2.2 * style.swayGain,
      spinePitch: breath * 1.4 + speechEnergy * 2.4 * style.nodGain,
      spineRoll: sway * 1.8 * style.swayGain,
      chestYaw: Math.sin(this.elapsed * 0.55) * 1.6 * style.swayGain,
    };

    const filtered = this.motionBuffer.pushAndFilter(rawMicro, dt, this.options.safetyClamp);
    this.clampTriggers += filtered.clampedCount;

    if (this.rig) {
      this.applyAdditiveBoneDelta('head', filtered.frame.headPitch, filtered.frame.headYaw, filtered.frame.headRoll);
      this.applyAdditiveBoneDelta('neck', filtered.frame.headPitch * 0.35, filtered.frame.headYaw * 0.35, filtered.frame.headRoll * 0.25);
      this.applyAdditiveBoneDelta('spine', filtered.frame.spinePitch, filtered.frame.chestYaw * 0.5, filtered.frame.spineRoll);
      this.applyAdditiveBoneDelta('chest', filtered.frame.spinePitch * 0.5, filtered.frame.chestYaw, filtered.frame.spineRoll * 0.5);

      this.updateExpressions(dt, audio, style);
      this.updateBlink(dt);
      this.updateGaze(dt);
      this.rig.update(dt);
    }

    const preset = this.presets.find((p) => p.id === this.directive.gesture);
    return {
      emotion: this.directive.emotion,
      gesture: this.directive.gesture,
      gaze: this.directive.gaze,
      stance: this.activeStance,
      handPose: this.activeHandPose,
      facialCue: this.activeFacialCue,
      sequenceRemaining: this.sequenceQueue.length,
      intensity: this.directive.intensity,
      effectiveAmplitude:
        this.directive.amplitude ??
        Number(((preset?.defaultAmplitude ?? 1.0) * (0.45 + intensity * 0.85)).toFixed(2)),
      effectiveTempo: this.directive.tempo ?? preset?.defaultTempo ?? 1.0,
      bodyMask: this.directive.bodyMask ?? preset?.bodyMask ?? 'upper',
      bufferFill: this.motionBuffer.fill,
      clampTriggers: this.clampTriggers,
      lipOpen: Number(this.lipOpen.toFixed(2)),
      speaking: audio.speaking,
      lastInterruptTs: this.lastInterruptTs,
    };
  }

  private applyAdditiveBoneDelta(bone: AllowedPresetBone, rx: number, ry: number, rz: number): void {
    const node = this.rig?.getBoneNode(bone);
    if (!node) return;
    const clamped = clampBoneEulerDeg(bone, rx, ry, rz, this.options.safetyClamp);
    this.scratchEuler.set(clamped.rx * DEG2RAD, clamped.ry * DEG2RAD, clamped.rz * DEG2RAD, 'XYZ');
    this.scratchQuat.setFromEuler(this.scratchEuler);
    node.quaternion.multiply(this.scratchQuat);
  }

  private updateExpressions(dt: number, audio: AudioTelemetry, style: EmotionStyleBias): void {
    if (!this.rig) return;
    const smooth = 1 - Math.exp(-dt * 8);
    const emotionScale = 0.45 + this.directive.intensity * 0.55;
    const smugBoost = this.activeFacialCue === 'smug';
    const sparkleBoost = this.activeFacialCue === 'sparkle';
    for (const key of ['happy', 'relaxed', 'surprised', 'sad', 'angry'] as const) {
      let target = (style.expressions[key] ?? 0) * emotionScale;
      if (smugBoost && key === 'happy') target = Math.max(target, 0.55);
      if (smugBoost && key === 'relaxed') target = Math.max(target, 0.35);
      if (sparkleBoost && key === 'happy') target = Math.max(target, 0.85);
      if (sparkleBoost && key === 'surprised') target = Math.max(target, 0.3);
      this.exprWeights[key] += (target - this.exprWeights[key]) * smooth;
      this.rig.setExpression(key, this.exprWeights[key]);
    }

    // Real-time audio lip-sync viseme mapping (VRM standard aa/ih/ou/ee/oh)
    const lipSmooth = 1 - Math.exp(-dt * 24);
    const active = this.options.lipSync && audio.speaking;
    const open = active ? Math.min(1, audio.rms * 4.2) : 0;
    this.lipOpen += (open - this.lipOpen) * lipSmooth;

    const totalBand = Math.max(0.001, audio.lowEnergy + audio.midEnergy + audio.highEnergy);
    const lowShare = audio.lowEnergy / totalBand;
    const midShare = audio.midEnergy / totalBand;
    const highShare = audio.highEnergy / totalBand;

    const visemeTargets = {
      aa: this.lipOpen * (0.45 + midShare * 0.55),
      oh: this.lipOpen * lowShare * 0.9,
      ou: this.lipOpen * lowShare * 0.55,
      ee: this.lipOpen * highShare * 0.85,
      ih: this.lipOpen * highShare * 0.5,
    };

    for (const [viseme, target] of Object.entries(visemeTargets)) {
      this.exprWeights[viseme] += (target - this.exprWeights[viseme]) * lipSmooth;
      this.rig.setExpression(viseme, this.exprWeights[viseme]);
    }
  }

  private updateBlink(dt: number): void {
    if (!this.rig) return;
    if (this.activeFacialCue === 'wink_left' || this.activeFacialCue === 'wink_right') {
      this.rig.setExpression('blink', 0);
      this.rig.setExpression('blinkLeft', this.activeFacialCue === 'wink_left' ? 1 : 0);
      this.rig.setExpression('blinkRight', this.activeFacialCue === 'wink_right' ? 1 : 0);
      return;
    }
    this.rig.setExpression('blinkLeft', 0);
    this.rig.setExpression('blinkRight', 0);
    this.blinkTimer -= dt;
    if (this.blinkTimer <= 0 && this.blinkPhase < 0) {
      this.blinkPhase = 0;
    }
    let blinkWeight = 0;
    if (this.blinkPhase >= 0) {
      this.blinkPhase += dt / 0.16;
      if (this.blinkPhase >= 1) {
        this.blinkPhase = -1;
        this.blinkTimer = 2.8 + ((Math.sin(this.elapsed * 12.7) + 1) * 0.5) * 2.4;
      } else {
        blinkWeight = Math.sin(this.blinkPhase * Math.PI);
      }
    }
    this.rig.setExpression('blink', blinkWeight);
  }

  private updateGaze(dt: number): void {
    if (!this.rig) return;
    const saccadeX = Math.sin(this.elapsed * 1.9) * 0.06;
    const saccadeY = Math.cos(this.elapsed * 1.3) * 0.04;
    let targetX = saccadeX;
    let targetY = 1.48 + saccadeY;
    if (this.directive.gaze === 'downward') {
      targetY = 1.05 + saccadeY;
    } else if (this.directive.gaze === 'upward') {
      targetY = 1.88 + saccadeY;
    } else if (this.directive.gaze === 'side') {
      targetX = 0.85 + saccadeX;
      targetY = 1.46 + saccadeY;
    }
    const x = this.gazeX.step(targetX, dt, 36, 11);
    const y = this.gazeY.step(targetY, dt, 36, 11);
    this.lookAtPos.set(x, y, 2.2);
    this.rig.setLookAtTarget(this.lookAtPos);
  }
}
