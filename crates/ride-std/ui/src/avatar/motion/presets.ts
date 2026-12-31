/**
 * Layer 1 — Agent-designed Parameterized Preset Gesture Library & THREE.AnimationClip compiler.
 *
 * Coordinate convention (VRM 1.0 / normalized humanoid & fallback rig facing +Z toward camera):
 *   +Y = up, +Z = forward (toward user), +X = character's LEFT, -X = character's RIGHT.
 *   - Arms in T-pose extend along +X (left) and -X (right).
 *   - Bringing arms DOWN from T-pose to natural standing rest:
 *       leftUpperArm  rz = -72° (rotates +X down toward -Y)
 *       rightUpperArm rz = +72° (rotates -X down toward -Y)
 *   - Pitch (+rx) on head/spine/chest bows forward; (-rx) on upperArm swings hanging arm forward (+Z).
 *   - Bending elbows forward from T-pose frame: leftLowerArm ry < 0, rightLowerArm ry > 0.
 */

import * as THREE from 'three';
import type { AllowedPresetBone, BoneKeyframe, ParametricPresetSpec } from '../protocol/schema';
import { ALLOWED_PRESET_BONES } from '../protocol/schema';
import { clampBoneEulerDeg } from './safety';

const DEG2RAD = Math.PI / 180;

/**
 * Natural relaxed standing pose offsets from standard VRM T-pose (in degrees).
 * Arms rest comfortably down at the sides with slight natural elbow relaxation.
 */
export const NATURAL_REST_POSE_DEG: Record<AllowedPresetBone, readonly [number, number, number]> = {
  hips: [0, 0, 0],
  spine: [0, 0, 0],
  chest: [0, 0, 0],
  upperChest: [0, 0, 0],
  neck: [0, 0, 0],
  head: [0, 0, 0],
  leftShoulder: [0, 0, 0],
  leftUpperArm: [-4, 0, -72],
  leftLowerArm: [0, -12, -4],
  leftHand: [0, 0, -4],
  rightShoulder: [0, 0, 0],
  rightUpperArm: [-4, 0, 72],
  rightLowerArm: [0, 12, 4],
  rightHand: [0, 0, 4],
  leftUpperLeg: [0, 0, 0],
  leftLowerLeg: [0, 0, 0],
  rightUpperLeg: [0, 0, 0],
  rightLowerLeg: [0, 0, 0],
};

export const BUILTIN_PARAMETRIC_PRESETS: readonly ParametricPresetSpec[] = [
  {
    id: 'idle',
    label: 'Relaxed Idle',
    description: 'Stable balanced standing base pose with calm breathing anchor.',
    durationSec: 3.2,
    loopClip: true,
    bodyMask: 'upper',
    defaultAmplitude: 0.75,
    defaultTempo: 1.0,
    defaultFadeMs: 360,
    builtin: true,
    tracks: {
      spine: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.5, rx: -1.2, ry: 1.0, rz: 0.6 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      chest: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.5, rx: -1.6, ry: -0.8, rz: -0.5 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      leftUpperArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.5, rx: -1.5, ry: 0, rz: 2.0 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightUpperArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.5, rx: -1.5, ry: 0, rz: -2.0 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
    },
  },
  {
    id: 'listen',
    label: 'Attentive Listen',
    description: 'Immediate barge-in / listening posture: subtle forward lean and receptive head tilt.',
    durationSec: 2.4,
    loopClip: true,
    bodyMask: 'upper',
    defaultAmplitude: 0.85,
    defaultTempo: 1.0,
    defaultFadeMs: 140,
    builtin: true,
    tracks: {
      spine: [
        { t: 0, rx: 4, ry: 0, rz: 0 },
        { t: 0.5, rx: 5.5, ry: 1.5, rz: 1.0 },
        { t: 1, rx: 4, ry: 0, rz: 0 },
      ],
      head: [
        { t: 0, rx: -2, ry: 0, rz: 6 },
        { t: 0.45, rx: 2, ry: 2, rz: 8 },
        { t: 1, rx: -2, ry: 0, rz: 6 },
      ],
      leftUpperArm: [
        { t: 0, rx: -6, ry: 0, rz: 2 },
        { t: 1, rx: -6, ry: 0, rz: 2 },
      ],
      rightUpperArm: [
        { t: 0, rx: -6, ry: 0, rz: -2 },
        { t: 1, rx: -6, ry: 0, rz: -2 },
      ],
    },
  },
  {
    id: 'nod',
    label: 'Affirmative Nod',
    description: 'Two-beat warm affirmative nod with subtle neck follow-through.',
    durationSec: 1.05,
    loopClip: false,
    bodyMask: 'head',
    defaultAmplitude: 1.0,
    defaultTempo: 1.0,
    defaultFadeMs: 160,
    builtin: true,
    tracks: {
      head: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.25, rx: 14, ry: 0, rz: 1 },
        { t: 0.5, rx: -2, ry: 0, rz: 0 },
        { t: 0.75, rx: 10, ry: 0, rz: -1 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      neck: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.3, rx: 5, ry: 0, rz: 0 },
        { t: 0.78, rx: 4, ry: 0, rz: 0 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
    },
  },
  {
    id: 'shake_head',
    label: 'Gentle Head Shake',
    description: 'Controlled lateral disagreement / reconsideration head shake.',
    durationSec: 1.15,
    loopClip: false,
    bodyMask: 'head',
    defaultAmplitude: 1.0,
    defaultTempo: 1.0,
    defaultFadeMs: 160,
    builtin: true,
    tracks: {
      head: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.22, rx: 1, ry: -16, rz: -2 },
        { t: 0.52, rx: 1, ry: 16, rz: 2 },
        { t: 0.78, rx: 0, ry: -10, rz: -1 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      neck: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.25, rx: 0, ry: -6, rz: 0 },
        { t: 0.55, rx: 0, ry: 6, rz: 0 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
    },
  },
  {
    id: 'lean_forward',
    label: 'Engaged Lean Forward',
    description: 'Curious, engaged posture leaning slightly toward the speaker.',
    durationSec: 1.8,
    loopClip: false,
    bodyMask: 'upper',
    defaultAmplitude: 1.0,
    defaultTempo: 1.0,
    defaultFadeMs: 240,
    builtin: true,
    tracks: {
      spine: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.35, rx: 10, ry: 0, rz: 0 },
        { t: 0.75, rx: 9, ry: 2, rz: 0 },
        { t: 1, rx: 2, ry: 0, rz: 0 },
      ],
      chest: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.35, rx: 4, ry: 0, rz: 0 },
        { t: 1, rx: 1, ry: 0, rz: 0 },
      ],
      head: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.35, rx: -9, ry: 0, rz: 4 },
        { t: 0.8, rx: -8, ry: 2, rz: 3 },
        { t: 1, rx: -2, ry: 0, rz: 0 },
      ],
      leftUpperArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.4, rx: -10, ry: 0, rz: 6 },
        { t: 1, rx: -2, ry: 0, rz: 0 },
      ],
      rightUpperArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.4, rx: -10, ry: 0, rz: -6 },
        { t: 1, rx: -2, ry: 0, rz: 0 },
      ],
    },
  },
  {
    id: 'explain_right_hand',
    label: 'Explain (Right Hand)',
    description: 'Conversational right-hand open-palm emphasis gesture while speaking.',
    durationSec: 1.65,
    loopClip: false,
    bodyMask: 'arms',
    defaultAmplitude: 1.0,
    defaultTempo: 1.0,
    defaultFadeMs: 220,
    builtin: true,
    tracks: {
      chest: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.35, rx: 2, ry: 5, rz: 2 },
        { t: 0.72, rx: 2, ry: 3, rz: 1 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightUpperArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.3, rx: -28, ry: 12, rz: -24 },
        { t: 0.62, rx: -34, ry: 8, rz: -30 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightLowerArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.3, rx: -12, ry: 42, rz: -14 },
        { t: 0.65, rx: -8, ry: 32, rz: -10 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightHand: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.4, rx: -12, ry: 10, rz: -14 },
        { t: 0.72, rx: -8, ry: 14, rz: -10 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
    },
  },
  {
    id: 'explain_both_hands',
    label: 'Explain (Both Hands)',
    description: 'Balanced bilateral presentation gesture for summarizing key ideas.',
    durationSec: 1.85,
    loopClip: false,
    bodyMask: 'arms',
    defaultAmplitude: 1.0,
    defaultTempo: 1.0,
    defaultFadeMs: 240,
    builtin: true,
    tracks: {
      chest: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.4, rx: -2, ry: 0, rz: 0 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      leftUpperArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.35, rx: -26, ry: -12, rz: 22 },
        { t: 0.7, rx: -30, ry: -16, rz: 28 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      leftLowerArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.35, rx: -10, ry: -42, rz: 12 },
        { t: 0.7, rx: -6, ry: -32, rz: 8 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightUpperArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.35, rx: -26, ry: 12, rz: -22 },
        { t: 0.7, rx: -30, ry: 16, rz: -28 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightLowerArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.35, rx: -10, ry: 42, rz: -12 },
        { t: 0.7, rx: -6, ry: 32, rz: -8 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
    },
  },
  {
    id: 'wave',
    label: 'Friendly Wave',
    description: 'Warm greeting wave raising the right arm and gently oscillating the forearm.',
    durationSec: 1.65,
    loopClip: false,
    bodyMask: 'arms',
    defaultAmplitude: 1.0,
    defaultTempo: 1.0,
    defaultFadeMs: 200,
    builtin: true,
    tracks: {
      head: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.3, rx: -2, ry: -4, rz: -6 },
        { t: 0.75, rx: -2, ry: -2, rz: -5 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightUpperArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.25, rx: -24, ry: 10, rz: -64 },
        { t: 0.78, rx: -22, ry: 10, rz: -62 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightLowerArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.25, rx: -8, ry: 42, rz: -30 },
        { t: 0.42, rx: -8, ry: 42, rz: -12 },
        { t: 0.58, rx: -8, ry: 42, rz: -32 },
        { t: 0.74, rx: -8, ry: 42, rz: -14 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightHand: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.42, rx: 0, ry: 0, rz: 14 },
        { t: 0.58, rx: 0, ry: 0, rz: -14 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
    },
  },
  {
    id: 'think_chin',
    label: 'Thoughtful Pause',
    description: 'Reflective pose tilting head slightly while lifting right forearm toward chin.',
    durationSec: 2.1,
    loopClip: false,
    bodyMask: 'upper',
    defaultAmplitude: 0.95,
    defaultTempo: 0.9,
    defaultFadeMs: 280,
    builtin: true,
    tracks: {
      head: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.35, rx: -4, ry: 10, rz: -8 },
        { t: 0.78, rx: -3, ry: 8, rz: -7 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightUpperArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.32, rx: -52, ry: -24, rz: -14 },
        { t: 0.78, rx: -50, ry: -22, rz: -12 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightLowerArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.32, rx: 12, ry: 45, rz: 28 },
        { t: 0.78, rx: 10, ry: 44, rz: 26 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
    },
  },
  {
    id: 'shrug',
    label: 'Light Shrug',
    description: 'Playful uncertainty shrug with open forearms and slight head tilt.',
    durationSec: 1.3,
    loopClip: false,
    bodyMask: 'upper',
    defaultAmplitude: 1.0,
    defaultTempo: 1.0,
    defaultFadeMs: 180,
    builtin: true,
    tracks: {
      head: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.4, rx: -2, ry: 6, rz: 10 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      leftUpperArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.38, rx: -14, ry: -12, rz: 26 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      leftLowerArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.38, rx: -8, ry: -42, rz: 14 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightUpperArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.38, rx: -14, ry: 12, rz: -26 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightLowerArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.38, rx: -8, ry: 42, rz: -14 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
    },
  },
  {
    id: 'celebrate',
    label: 'Enthusiastic Cheer',
    description: 'Upbeat two-arm lift and excited bounce within safe upper-body bounds.',
    durationSec: 1.55,
    loopClip: false,
    bodyMask: 'upper',
    defaultAmplitude: 1.0,
    defaultTempo: 1.1,
    defaultFadeMs: 180,
    builtin: true,
    tracks: {
      chest: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.35, rx: -6, ry: 0, rz: 0 },
        { t: 0.7, rx: -4, ry: 0, rz: 0 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      head: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.35, rx: -5, ry: 0, rz: 5 },
        { t: 0.65, rx: -4, ry: 0, rz: -5 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      leftUpperArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.35, rx: -32, ry: -10, rz: 58 },
        { t: 0.68, rx: -28, ry: -8, rz: 52 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      leftLowerArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.35, rx: -10, ry: -35, rz: 22 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightUpperArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.35, rx: -32, ry: 10, rz: -58 },
        { t: 0.68, rx: -28, ry: 8, rz: -52 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightLowerArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.35, rx: -10, ry: 35, rz: -22 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
    },
  },
  {
    id: 'peace_pose',
    label: '俏皮比耶 Peace',
    description: 'Playful side-tilt idol pose raising a peace sign with a wink.',
    durationSec: 1.9,
    loopClip: false,
    bodyMask: 'full',
    defaultAmplitude: 1.0,
    defaultTempo: 1.0,
    defaultFadeMs: 220,
    defaultStance: 'playful_tilt',
    defaultHandPose: 'peace',
    defaultFacialCue: 'wink_right',
    builtin: true,
    tracks: {
      hips: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.32, rx: 1, ry: 6, rz: 5 },
        { t: 0.78, rx: 1, ry: 5, rz: 4 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      head: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.32, rx: -4, ry: -6, rz: -9 },
        { t: 0.78, rx: -3, ry: -4, rz: -8 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightShoulder: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.3, rx: 0, ry: 0, rz: -10 },
        { t: 0.78, rx: 0, ry: 0, rz: -9 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightUpperArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.3, rx: -34, ry: 12, rz: -54 },
        { t: 0.78, rx: -32, ry: 10, rz: -50 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightLowerArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.3, rx: -10, ry: 58, rz: -28 },
        { t: 0.78, rx: -8, ry: 54, rz: -24 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightHand: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.32, rx: -8, ry: 18, rz: -14 },
        { t: 0.78, rx: -8, ry: 14, rz: -12 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      leftUpperArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.35, rx: 6, ry: -10, rz: 16 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
    },
  },
  {
    id: 'point_explain',
    label: '指向讲解 Point',
    description: 'Confident forward point gesture with subtle collarbone lift.',
    durationSec: 1.65,
    loopClip: false,
    bodyMask: 'upper',
    defaultAmplitude: 1.0,
    defaultTempo: 1.0,
    defaultFadeMs: 200,
    defaultStance: 'attentive_lean',
    defaultHandPose: 'point',
    builtin: true,
    tracks: {
      upperChest: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.35, rx: 3, ry: 7, rz: 0 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightShoulder: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.32, rx: 0, ry: -6, rz: -8 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightUpperArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.3, rx: -58, ry: 6, rz: -18 },
        { t: 0.72, rx: -54, ry: 6, rz: -16 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightLowerArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.32, rx: -6, ry: 18, rz: -6 },
        { t: 0.72, rx: -4, ry: 16, rz: -4 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightHand: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.35, rx: -6, ry: 0, rz: 6 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
    },
  },
  {
    id: 'curtsy_bow',
    label: '提裙致意 Curtsy',
    description: 'Elegant full-body curtsy using hips, knees, shoulders, and gentle head bow.',
    durationSec: 2.0,
    loopClip: false,
    bodyMask: 'full',
    defaultAmplitude: 1.0,
    defaultTempo: 0.95,
    defaultFadeMs: 260,
    defaultStance: 'natural',
    defaultHandPose: 'present',
    builtin: true,
    tracks: {
      hips: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.42, rx: 8, ry: 0, rz: 0 },
        { t: 0.68, rx: 8, ry: 0, rz: 0 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      spine: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.42, rx: 10, ry: 0, rz: 0 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      head: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.42, rx: 12, ry: 0, rz: 4 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      leftUpperArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.42, rx: -10, ry: -8, rz: 24 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightUpperArm: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.42, rx: -10, ry: 8, rz: -24 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      leftUpperLeg: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.42, rx: -12, ry: 0, rz: 4 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightUpperLeg: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.42, rx: -12, ry: 0, rz: -4 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      leftLowerLeg: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.42, rx: -18, ry: 0, rz: 0 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
      rightLowerLeg: [
        { t: 0, rx: 0, ry: 0, rz: 0 },
        { t: 0.42, rx: -18, ry: 0, rz: 0 },
        { t: 1, rx: 0, ry: 0, rz: 0 },
      ],
    },
  },
];

export function mergePresetCatalog(
  customPresets: readonly ParametricPresetSpec[],
): ParametricPresetSpec[] {
  const byId = new Map<string, ParametricPresetSpec>();
  for (const preset of BUILTIN_PARAMETRIC_PRESETS) {
    byId.set(preset.id, preset);
  }
  for (const preset of customPresets) {
    byId.set(preset.id, { ...preset, builtin: false });
  }
  return [...byId.values()];
}

export interface CompiledClipResult {
  clip: THREE.AnimationClip;
  clampedKeyframes: number;
}

/**
 * Compiles a semantic `ParametricPresetSpec` into a `THREE.AnimationClip` scaled by
 * `amplitudeScale` and bound to the target rig's actual bone names.
 */
export function compileParametricClip(
  spec: ParametricPresetSpec,
  resolveBoneNodeName: (bone: AllowedPresetBone) => string | null,
  amplitudeScale: number,
  safetyEnabled = true,
): CompiledClipResult {
  const tracks: THREE.KeyframeTrack[] = [];
  const duration = Math.max(0.25, spec.durationSec);
  const scale = Number.isFinite(amplitudeScale) ? Math.min(1.5, Math.max(0, amplitudeScale)) : 1;
  let clampedKeyframes = 0;

  const euler = new THREE.Euler(0, 0, 0, 'XYZ');
  const quat = new THREE.Quaternion();

  for (const bone of ALLOWED_PRESET_BONES) {
    const frames: BoneKeyframe[] | undefined = spec.tracks[bone];
    if (!frames || frames.length < 2) continue;
    const nodeName = resolveBoneNodeName(bone);
    if (!nodeName) continue;

    const [restX, restY, restZ] = NATURAL_REST_POSE_DEG[bone];
    const sorted = [...frames].sort((a, b) => a.t - b.t);
    const times: number[] = [];
    const values: number[] = [];

    for (const kf of sorted) {
      const clamped = clampBoneEulerDeg(
        bone,
        kf.rx * scale,
        kf.ry * scale,
        kf.rz * scale,
        safetyEnabled,
      );
      if (clamped.clamped) clampedKeyframes += 1;

      euler.set(
        (restX + clamped.rx) * DEG2RAD,
        (restY + clamped.ry) * DEG2RAD,
        (restZ + clamped.rz) * DEG2RAD,
        'XYZ',
      );
      quat.setFromEuler(euler);

      times.push(Math.min(1, Math.max(0, kf.t)) * duration);
      values.push(quat.x, quat.y, quat.z, quat.w);
    }

    tracks.push(new THREE.QuaternionKeyframeTrack(`${nodeName}.quaternion`, times, values));
  }

  const clipName = `${spec.id}@a${scale.toFixed(2)}`;
  return {
    clip: new THREE.AnimationClip(clipName, duration, tracks),
    clampedKeyframes,
  };
}
