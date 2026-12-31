/**
 * Full-body weight-shift stances (`AvatarStance`) and articulated finger curl
 * poses (`HandPose`) for VRM 1.0 normalized humanoid rigs.
 */

import * as THREE from 'three';
import type { AllowedPresetBone, AvatarStance, HandPose } from '../protocol/schema';
import type { AvatarRigAdapter } from '../rig/types';

const DEG2RAD = Math.PI / 180;

export interface StanceTarget {
  hipsOffset: readonly [number, number, number]; // [dx, dy, dz] meters
  bones: Partial<Record<AllowedPresetBone, readonly [number, number, number]>>; // [rx, ry, rz] degrees
}

/**
 * Counter-balanced S-curve standing stances layered cleanly over the rest pose.
 */
export const STANCE_OFFSETS: Record<AvatarStance, StanceTarget> = {
  natural: {
    hipsOffset: [0, 0, 0],
    bones: {},
  },
  playful_tilt: {
    hipsOffset: [-0.026, -0.006, 0],
    bones: {
      hips: [1, 6, 7],
      spine: [-2, -3, -5],
      chest: [0, -2, -3],
      head: [-2, 4, 5],
      leftUpperLeg: [3, 0, -5],
      rightUpperLeg: [-2, 0, -3],
      rightLowerLeg: [-5, 0, 0],
    },
  },
  confident_hip: {
    hipsOffset: [0.032, -0.008, 0.01],
    bones: {
      hips: [-2, -9, -8],
      spine: [2, 5, 6],
      chest: [-2, 4, 4],
      head: [-3, 3, -3],
      leftUpperLeg: [-3, 0, 6],
      rightUpperLeg: [4, 0, 5],
      leftLowerLeg: [-7, 0, 0],
    },
  },
  shy_inward: {
    hipsOffset: [0, -0.01, -0.012],
    bones: {
      hips: [3, 5, 3],
      spine: [4, -2, -2],
      upperChest: [3, -2, 0],
      head: [6, 5, 6],
      leftShoulder: [0, 6, 4],
      rightShoulder: [0, -6, -4],
      leftUpperLeg: [2, -6, 3],
      rightUpperLeg: [2, 6, -3],
      leftLowerLeg: [-4, 0, 0],
      rightLowerLeg: [-4, 0, 0],
    },
  },
  attentive_lean: {
    hipsOffset: [0, -0.008, 0.018],
    bones: {
      hips: [4, 0, 0],
      spine: [5, 0, 0],
      chest: [3, 0, 0],
      head: [-6, 0, 3],
      leftLowerLeg: [-5, 0, 0],
      rightLowerLeg: [-5, 0, 0],
    },
  },
};

export interface FingerCurlSpec {
  /** Curl angle in degrees (positive = curl down into palm). */
  prox: number;
  inter: number;
  dist: number;
  /** Optional spread angle around Y in degrees. */
  splay?: number;
}

export type HandCurlMap = Record<'thumb' | 'index' | 'middle' | 'ring' | 'little', FingerCurlSpec>;

export const HAND_POSE_CURLS: Record<HandPose, HandCurlMap> = {
  relaxed: {
    thumb: { prox: 10, inter: 12, dist: 10 },
    index: { prox: 14, inter: 18, dist: 12 },
    middle: { prox: 18, inter: 22, dist: 14 },
    ring: { prox: 22, inter: 26, dist: 16 },
    little: { prox: 26, inter: 28, dist: 18 },
  },
  open: {
    thumb: { prox: 2, inter: 2, dist: 2 },
    index: { prox: 2, inter: 2, dist: 2, splay: 6 },
    middle: { prox: 2, inter: 2, dist: 2 },
    ring: { prox: 2, inter: 2, dist: 2, splay: -5 },
    little: { prox: 3, inter: 2, dist: 2, splay: -9 },
  },
  peace: {
    thumb: { prox: 38, inter: 42, dist: 28 },
    index: { prox: 2, inter: 2, dist: 0, splay: 12 },
    middle: { prox: 2, inter: 2, dist: 0, splay: -10 },
    ring: { prox: 68, inter: 72, dist: 45 },
    little: { prox: 72, inter: 75, dist: 48 },
  },
  point: {
    thumb: { prox: 32, inter: 36, dist: 22 },
    index: { prox: 0, inter: 0, dist: 0 },
    middle: { prox: 68, inter: 70, dist: 45 },
    ring: { prox: 72, inter: 74, dist: 48 },
    little: { prox: 74, inter: 76, dist: 48 },
  },
  fist: {
    thumb: { prox: 42, inter: 46, dist: 30 },
    index: { prox: 74, inter: 78, dist: 52 },
    middle: { prox: 76, inter: 80, dist: 52 },
    ring: { prox: 76, inter: 80, dist: 52 },
    little: { prox: 76, inter: 80, dist: 52 },
  },
  present: {
    thumb: { prox: 6, inter: 6, dist: 4 },
    index: { prox: 6, inter: 8, dist: 4, splay: 3 },
    middle: { prox: 8, inter: 10, dist: 6 },
    ring: { prox: 12, inter: 14, dist: 8, splay: -2 },
    little: { prox: 16, inter: 18, dist: 10, splay: -4 },
  },
};

const FINGERS = ['thumb', 'index', 'middle', 'ring', 'little'] as const;
const scratchEuler = new THREE.Euler(0, 0, 0, 'XYZ');
const scratchQuat = new THREE.Quaternion();

/**
 * Applies interpolated finger curls onto VRM normalized finger bones (both hands).
 * Safely no-ops on procedural rigs without finger bones.
 */
export function applyHandPoseToRig(
  rig: AvatarRigAdapter,
  fromPose: HandPose,
  toPose: HandPose,
  blend: number,
): void {
  const t = Math.min(1, Math.max(0, blend));
  const aMap = HAND_POSE_CURLS[fromPose];
  const bMap = HAND_POSE_CURLS[toPose];

  for (const side of ['left', 'right'] as const) {
    // In VRM normalized T-pose (palms down), curling downward is -Z on left, +Z on right.
    const curlSign = side === 'left' ? -1 : 1;
    const splaySign = side === 'left' ? 1 : -1;

    for (const fname of FINGERS) {
      const a = aMap[fname];
      const b = bMap[fname];
      const proxDeg = a.prox + (b.prox - a.prox) * t;
      const interDeg = a.inter + (b.inter - a.inter) * t;
      const distDeg = a.dist + (b.dist - a.dist) * t;
      const splayDeg = (a.splay ?? 0) + ((b.splay ?? 0) - (a.splay ?? 0)) * t;

      const cap = fname.charAt(0).toUpperCase() + fname.slice(1);
      const proxNode = rig.getBoneNode(`${side}${cap}Proximal`);
      if (proxNode) {
        if (fname === 'thumb') {
          scratchEuler.set(proxDeg * 0.45 * DEG2RAD, -splaySign * proxDeg * 0.25 * DEG2RAD, curlSign * proxDeg * 0.65 * DEG2RAD, 'XYZ');
        } else {
          scratchEuler.set(0, splaySign * splayDeg * DEG2RAD, curlSign * proxDeg * DEG2RAD, 'XYZ');
        }
        scratchQuat.setFromEuler(scratchEuler);
        proxNode.quaternion.copy(scratchQuat);
      }

      const interNode = rig.getBoneNode(`${side}${cap}Intermediate`);
      if (interNode) {
        scratchEuler.set(0, 0, curlSign * interDeg * DEG2RAD, 'XYZ');
        scratchQuat.setFromEuler(scratchEuler);
        interNode.quaternion.copy(scratchQuat);
      }

      const distNode = rig.getBoneNode(`${side}${cap}Distal`);
      if (distNode) {
        scratchEuler.set(0, 0, curlSign * distDeg * DEG2RAD, 'XYZ');
        scratchQuat.setFromEuler(scratchEuler);
        distNode.quaternion.copy(scratchQuat);
      }
    }
  }
}
