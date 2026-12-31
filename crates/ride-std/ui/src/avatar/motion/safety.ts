/**
 * Layer 3 — Three.js Safety Net:
 * - Strict anatomical Euler joint limits (prevents self-clipping / neck twist)
 * - 30-frame sliding Motion Buffer with cubic-weighted low-pass smoothing
 * - Critically damped spring helper for silky additive deltas & gaze transitions
 */

import type { AllowedPresetBone } from '../protocol/schema';

export interface AxisRange {
  readonly min: number;
  readonly max: number;
}

export interface BoneLimitsDeg {
  readonly rx: AxisRange;
  readonly ry: AxisRange;
  readonly rz: AxisRange;
}

/** Anatomical rotation bounds in degrees relative to the natural standing pose. */
export const SAFETY_JOINT_LIMITS: Record<AllowedPresetBone, BoneLimitsDeg> = {
  hips: { rx: { min: -18, max: 18 }, ry: { min: -28, max: 28 }, rz: { min: -16, max: 16 } },
  spine: { rx: { min: -20, max: 20 }, ry: { min: -25, max: 25 }, rz: { min: -16, max: 16 } },
  chest: { rx: { min: -20, max: 20 }, ry: { min: -25, max: 25 }, rz: { min: -16, max: 16 } },
  upperChest: { rx: { min: -20, max: 20 }, ry: { min: -25, max: 25 }, rz: { min: -16, max: 16 } },
  neck: { rx: { min: -18, max: 18 }, ry: { min: -28, max: 28 }, rz: { min: -15, max: 15 } },
  head: { rx: { min: -28, max: 28 }, ry: { min: -48, max: 48 }, rz: { min: -24, max: 24 } },
  leftShoulder: { rx: { min: -15, max: 15 }, ry: { min: -20, max: 20 }, rz: { min: -12, max: 28 } },
  rightShoulder: { rx: { min: -15, max: 15 }, ry: { min: -20, max: 20 }, rz: { min: -28, max: 12 } },
  leftUpperArm: { rx: { min: -85, max: 95 }, ry: { min: -70, max: 70 }, rz: { min: -85, max: 85 } },
  rightUpperArm: { rx: { min: -85, max: 95 }, ry: { min: -70, max: 70 }, rz: { min: -85, max: 85 } },
  leftLowerArm: { rx: { min: -20, max: 125 }, ry: { min: -65, max: 65 }, rz: { min: -50, max: 50 } },
  rightLowerArm: { rx: { min: -20, max: 125 }, ry: { min: -65, max: 65 }, rz: { min: -50, max: 50 } },
  leftHand: { rx: { min: -55, max: 55 }, ry: { min: -40, max: 40 }, rz: { min: -45, max: 45 } },
  rightHand: { rx: { min: -55, max: 55 }, ry: { min: -40, max: 40 }, rz: { min: -45, max: 45 } },
  leftUpperLeg: { rx: { min: -28, max: 25 }, ry: { min: -20, max: 20 }, rz: { min: -18, max: 18 } },
  leftLowerLeg: { rx: { min: -45, max: 5 }, ry: { min: -10, max: 10 }, rz: { min: -8, max: 8 } },
  rightUpperLeg: { rx: { min: -28, max: 25 }, ry: { min: -20, max: 20 }, rz: { min: -18, max: 18 } },
  rightLowerLeg: { rx: { min: -45, max: 5 }, ry: { min: -10, max: 10 }, rz: { min: -8, max: 8 } },
};

export interface ClampedEulerResult {
  rx: number;
  ry: number;
  rz: number;
  clamped: boolean;
}

function clampAxis(val: number, range: AxisRange): { value: number; clamped: boolean } {
  if (!Number.isFinite(val)) return { value: 0, clamped: true };
  if (val < range.min) return { value: range.min, clamped: true };
  if (val > range.max) return { value: range.max, clamped: true };
  return { value: val, clamped: false };
}

export function clampBoneEulerDeg(
  bone: AllowedPresetBone,
  rx: number,
  ry: number,
  rz: number,
  enabled = true,
): ClampedEulerResult {
  if (!enabled) {
    return {
      rx: Number.isFinite(rx) ? rx : 0,
      ry: Number.isFinite(ry) ? ry : 0,
      rz: Number.isFinite(rz) ? rz : 0,
      clamped: false,
    };
  }
  const limits = SAFETY_JOINT_LIMITS[bone];
  const x = clampAxis(rx, limits.rx);
  const y = clampAxis(ry, limits.ry);
  const z = clampAxis(rz, limits.rz);
  return {
    rx: x.value,
    ry: y.value,
    rz: z.value,
    clamped: x.clamped || y.clamped || z.clamped,
  };
}

export interface MicroMotionFrame {
  headPitch: number;
  headYaw: number;
  headRoll: number;
  spinePitch: number;
  spineRoll: number;
  chestYaw: number;
}

export const ZERO_MICRO_FRAME: MicroMotionFrame = {
  headPitch: 0,
  headYaw: 0,
  headRoll: 0,
  spinePitch: 0,
  spineRoll: 0,
  chestYaw: 0,
};

export const MOTION_BUFFER_CAPACITY = 30;

/**
 * 30-frame sliding window buffer applying cubic-weighted smoothing + exponential
 * low-pass filtering on additive Audio2Motion / prosody deltas.
 */
export class MotionBuffer {
  private readonly frames: MicroMotionFrame[] = [];
  private smoothed: MicroMotionFrame = { ...ZERO_MICRO_FRAME };
  private readonly capacity: number;

  constructor(capacity = MOTION_BUFFER_CAPACITY) {
    this.capacity = Math.max(4, capacity);
  }

  get fill(): number {
    return this.frames.length;
  }

  get maxCapacity(): number {
    return this.capacity;
  }

  reset(): void {
    this.frames.length = 0;
    this.smoothed = { ...ZERO_MICRO_FRAME };
  }

  pushAndFilter(
    raw: MicroMotionFrame,
    dt: number,
    safetyEnabled = true,
  ): { frame: MicroMotionFrame; clampedCount: number } {
    let clampedCount = 0;
    const head = clampBoneEulerDeg(
      'head',
      raw.headPitch,
      raw.headYaw,
      raw.headRoll,
      safetyEnabled,
    );
    if (head.clamped) clampedCount += 1;

    const spine = clampBoneEulerDeg(
      'spine',
      raw.spinePitch,
      raw.chestYaw,
      raw.spineRoll,
      safetyEnabled,
    );
    if (spine.clamped) clampedCount += 1;

    const entry: MicroMotionFrame = {
      headPitch: head.rx,
      headYaw: head.ry,
      headRoll: head.rz,
      spinePitch: spine.rx,
      spineRoll: spine.rz,
      chestYaw: spine.ry,
    };

    this.frames.push(entry);
    if (this.frames.length > this.capacity) {
      this.frames.shift();
    }

    // Cubic-weighted recent window kernel (favors fresh frames while suppressing jitter)
    let wSum = 0;
    const acc: MicroMotionFrame = { ...ZERO_MICRO_FRAME };
    const n = this.frames.length;
    for (let i = 0; i < n; i++) {
      const u = (i + 1) / n;
      const w = u * u * (3 - 2 * u); // Hermite smoothstep cubic weight
      const f = this.frames[i];
      acc.headPitch += f.headPitch * w;
      acc.headYaw += f.headYaw * w;
      acc.headRoll += f.headRoll * w;
      acc.spinePitch += f.spinePitch * w;
      acc.spineRoll += f.spineRoll * w;
      acc.chestYaw += f.chestYaw * w;
      wSum += w;
    }

    const avg: MicroMotionFrame = {
      headPitch: acc.headPitch / wSum,
      headYaw: acc.headYaw / wSum,
      headRoll: acc.headRoll / wSum,
      spinePitch: acc.spinePitch / wSum,
      spineRoll: acc.spineRoll / wSum,
      chestYaw: acc.chestYaw / wSum,
    };

    // Frame-rate independent low-pass smoothing (cutoff ~8 Hz)
    const alpha = 1 - Math.exp(-Math.max(0.001, dt) * 14);
    this.smoothed = {
      headPitch: this.smoothed.headPitch + (avg.headPitch - this.smoothed.headPitch) * alpha,
      headYaw: this.smoothed.headYaw + (avg.headYaw - this.smoothed.headYaw) * alpha,
      headRoll: this.smoothed.headRoll + (avg.headRoll - this.smoothed.headRoll) * alpha,
      spinePitch: this.smoothed.spinePitch + (avg.spinePitch - this.smoothed.spinePitch) * alpha,
      spineRoll: this.smoothed.spineRoll + (avg.spineRoll - this.smoothed.spineRoll) * alpha,
      chestYaw: this.smoothed.chestYaw + (avg.chestYaw - this.smoothed.chestYaw) * alpha,
    };

    return { frame: { ...this.smoothed }, clampedCount };
  }
}

export class DampedSpring {
  value = 0;
  velocity = 0;

  step(target: number, dt: number, stiffness = 90, damping = 16): number {
    const h = Math.min(Math.max(dt, 0.001), 0.05);
    const force = (target - this.value) * stiffness - this.velocity * damping;
    this.velocity += force * h;
    this.value += this.velocity * h;
    return this.value;
  }

  impulse(deltaVel: number): void {
    this.velocity += deltaVel;
  }

  reset(val = 0): void {
    this.value = val;
    this.velocity = 0;
  }
}
