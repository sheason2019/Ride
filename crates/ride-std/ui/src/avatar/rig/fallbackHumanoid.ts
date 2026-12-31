/**
 * Zero-download procedural 3D Studio Humanoid fallback rig.
 * Uses the exact same humanoid hierarchy, natural standing pose, expression hooks,
 * and lookAt interface as `@pixiv/three-vrm` so the entire motion engine works offline.
 */

import * as THREE from 'three';
import type { AllowedPresetBone } from '../protocol/schema';
import type { AvatarRigAdapter } from './types';

function makeJoint(name: string, x: number, y: number, z: number): THREE.Group {
  const g = new THREE.Group();
  g.name = name;
  g.position.set(x, y, z);
  return g;
}

export function createFallbackHumanoidRig(): AvatarRigAdapter {
  const root = new THREE.Group();
  root.name = 'ride_studio_humanoid';

  const bodyMat = new THREE.MeshStandardMaterial({
    color: 0xdbe4f0,
    roughness: 0.42,
    metalness: 0.08,
  });
  const accentMat = new THREE.MeshStandardMaterial({
    color: 0x3b82f6,
    roughness: 0.3,
    metalness: 0.18,
  });
  const jointMat = new THREE.MeshStandardMaterial({
    color: 0x64748b,
    roughness: 0.45,
    metalness: 0.25,
  });
  const eyeMat = new THREE.MeshStandardMaterial({
    color: 0x0f172a,
    roughness: 0.15,
    metalness: 0.1,
  });
  const mouthMat = new THREE.MeshStandardMaterial({
    color: 0xe11d48,
    roughness: 0.35,
    metalness: 0.05,
  });

  const hips = makeJoint('hips', 0, 0.92, 0);
  const baseHipsPos = hips.position.clone();
  root.add(hips);

  // Pelvis & articulated upper/lower legs (grounded anchors with subtle weight-shift bends)
  const pelvisMesh = new THREE.Mesh(new THREE.CapsuleGeometry(0.11, 0.08, 8, 16), accentMat);
  pelvisMesh.rotation.z = Math.PI / 2;
  pelvisMesh.castShadow = true;
  hips.add(pelvisMesh);

  const leftUpperLeg = makeJoint('leftUpperLeg', 0.1, -0.05, 0);
  const leftLowerLeg = makeJoint('leftLowerLeg', 0, -0.41, 0);
  const rightUpperLeg = makeJoint('rightUpperLeg', -0.1, -0.05, 0);
  const rightLowerLeg = makeJoint('rightLowerLeg', 0, -0.41, 0);
  for (const [upper, lower] of [
    [leftUpperLeg, leftLowerLeg],
    [rightUpperLeg, rightLowerLeg],
  ] as const) {
    const thigh = new THREE.Mesh(new THREE.CapsuleGeometry(0.055, 0.34, 6, 12), bodyMat);
    thigh.position.y = -0.2;
    thigh.castShadow = true;
    upper.add(thigh);
    const shin = new THREE.Mesh(new THREE.CapsuleGeometry(0.048, 0.34, 6, 12), bodyMat);
    shin.position.y = -0.21;
    shin.castShadow = true;
    lower.add(shin);
    const foot = new THREE.Mesh(new THREE.BoxGeometry(0.1, 0.06, 0.2), jointMat);
    foot.position.set(0, -0.43, 0.04);
    foot.castShadow = true;
    lower.add(foot);
    upper.add(lower);
    hips.add(upper);
  }

  // Spine -> Chest -> UpperChest -> Neck -> Head
  const spine = makeJoint('spine', 0, 0.1, 0);
  hips.add(spine);
  const waistMesh = new THREE.Mesh(new THREE.CylinderGeometry(0.125, 0.11, 0.2, 16), bodyMat);
  waistMesh.position.y = 0.08;
  waistMesh.castShadow = true;
  spine.add(waistMesh);

  const chest = makeJoint('chest', 0, 0.18, 0);
  spine.add(chest);
  const torsoMesh = new THREE.Mesh(new THREE.CapsuleGeometry(0.145, 0.16, 10, 18), accentMat);
  torsoMesh.position.y = 0.14;
  torsoMesh.scale.set(1.12, 1, 0.72);
  torsoMesh.castShadow = true;
  chest.add(torsoMesh);

  const upperChest = makeJoint('upperChest', 0, 0.19, 0);
  chest.add(upperChest);

  const neck = makeJoint('neck', 0, 0.13, 0);
  upperChest.add(neck);
  const neckMesh = new THREE.Mesh(new THREE.CylinderGeometry(0.045, 0.052, 0.09, 12), bodyMat);
  neckMesh.position.y = 0.04;
  neck.add(neckMesh);

  const head = makeJoint('head', 0, 0.09, 0);
  neck.add(head);
  const headMesh = new THREE.Mesh(new THREE.SphereGeometry(0.125, 24, 20), bodyMat);
  headMesh.position.y = 0.11;
  headMesh.scale.set(0.95, 1.08, 1.0);
  headMesh.castShadow = true;
  head.add(headMesh);

  // Subtle visor headband accent
  const bandMesh = new THREE.Mesh(
    new THREE.TorusGeometry(0.122, 0.012, 8, 24, Math.PI * 1.1),
    accentMat,
  );
  bandMesh.position.set(0, 0.16, 0);
  bandMesh.rotation.set(Math.PI / 2.2, 0, -Math.PI * 0.05);
  head.add(bandMesh);

  // Eyes (animated gaze & blink)
  const leftEyePivot = makeJoint('leftEyePivot', -0.044, 0.125, 0.11);
  const rightEyePivot = makeJoint('rightEyePivot', 0.044, 0.125, 0.11);
  const eyeGeo = new THREE.SphereGeometry(0.017, 12, 12);
  const leftEye = new THREE.Mesh(eyeGeo, eyeMat);
  const rightEye = new THREE.Mesh(eyeGeo, eyeMat);
  leftEyePivot.add(leftEye);
  rightEyePivot.add(rightEye);
  head.add(leftEyePivot, rightEyePivot);

  // Mouth (animated lip-sync & emotion smile curve)
  const mouthMesh = new THREE.Mesh(new THREE.CapsuleGeometry(0.01, 0.036, 6, 10), mouthMat);
  mouthMesh.rotation.z = Math.PI / 2;
  mouthMesh.position.set(0, 0.055, 0.118);
  head.add(mouthMesh);

  // Shoulders & Arms aligned in T-pose rest frame (+X left, -X right)
  const leftShoulder = makeJoint('leftShoulder', 0.07, 0.07, 0);
  upperChest.add(leftShoulder);
  const leftUpperArm = makeJoint('leftUpperArm', 0.13, 0, 0);
  leftShoulder.add(leftUpperArm);
  const lShoulder = new THREE.Mesh(new THREE.SphereGeometry(0.05, 12, 12), jointMat);
  leftUpperArm.add(lShoulder);
  const lUpperMesh = new THREE.Mesh(new THREE.CapsuleGeometry(0.04, 0.2, 8, 12), bodyMat);
  lUpperMesh.rotation.z = Math.PI / 2;
  lUpperMesh.position.x = 0.13;
  lUpperMesh.castShadow = true;
  leftUpperArm.add(lUpperMesh);

  const leftLowerArm = makeJoint('leftLowerArm', 0.26, 0, 0);
  leftUpperArm.add(leftLowerArm);
  const lElbow = new THREE.Mesh(new THREE.SphereGeometry(0.038, 10, 10), jointMat);
  leftLowerArm.add(lElbow);
  const lLowerMesh = new THREE.Mesh(new THREE.CapsuleGeometry(0.034, 0.18, 8, 12), bodyMat);
  lLowerMesh.rotation.z = Math.PI / 2;
  lLowerMesh.position.x = 0.12;
  lLowerMesh.castShadow = true;
  leftLowerArm.add(lLowerMesh);

  const leftHand = makeJoint('leftHand', 0.24, 0, 0);
  leftLowerArm.add(leftHand);
  const lHandMesh = new THREE.Mesh(new THREE.BoxGeometry(0.08, 0.028, 0.06), accentMat);
  lHandMesh.position.x = 0.04;
  lHandMesh.castShadow = true;
  leftHand.add(lHandMesh);

  const rightShoulder = makeJoint('rightShoulder', -0.07, 0.07, 0);
  upperChest.add(rightShoulder);
  const rightUpperArm = makeJoint('rightUpperArm', -0.13, 0, 0);
  rightShoulder.add(rightUpperArm);
  const rShoulder = new THREE.Mesh(new THREE.SphereGeometry(0.05, 12, 12), jointMat);
  rightUpperArm.add(rShoulder);
  const rUpperMesh = new THREE.Mesh(new THREE.CapsuleGeometry(0.04, 0.2, 8, 12), bodyMat);
  rUpperMesh.rotation.z = Math.PI / 2;
  rUpperMesh.position.x = -0.13;
  rUpperMesh.castShadow = true;
  rightUpperArm.add(rUpperMesh);

  const rightLowerArm = makeJoint('rightLowerArm', -0.26, 0, 0);
  rightUpperArm.add(rightLowerArm);
  const rElbow = new THREE.Mesh(new THREE.SphereGeometry(0.038, 10, 10), jointMat);
  rightLowerArm.add(rElbow);
  const rLowerMesh = new THREE.Mesh(new THREE.CapsuleGeometry(0.034, 0.18, 8, 12), bodyMat);
  rLowerMesh.rotation.z = Math.PI / 2;
  rLowerMesh.position.x = -0.12;
  rLowerMesh.castShadow = true;
  rightLowerArm.add(rLowerMesh);

  const rightHand = makeJoint('rightHand', -0.24, 0, 0);
  rightLowerArm.add(rightHand);
  const rHandMesh = new THREE.Mesh(new THREE.BoxGeometry(0.08, 0.028, 0.06), accentMat);
  rHandMesh.position.x = -0.04;
  rHandMesh.castShadow = true;
  rightHand.add(rHandMesh);

  const bones: Record<AllowedPresetBone, THREE.Object3D> = {
    hips,
    spine,
    chest,
    upperChest,
    neck,
    head,
    leftShoulder,
    leftUpperArm,
    leftLowerArm,
    leftHand,
    rightShoulder,
    rightUpperArm,
    rightLowerArm,
    rightHand,
    leftUpperLeg,
    leftLowerLeg,
    rightUpperLeg,
    rightLowerLeg,
  };

  const exprState: Record<string, number> = {};
  const eyeOffset = new THREE.Vector2();

  return {
    root,
    metadata: {
      name: 'Studio Humanoid (Built-in)',
      author: 'Ride Avatar Rig',
      license: 'MIT OR Apache-2.0',
      kind: 'procedural',
    },
    getBoneNode(bone) {
      return bones[bone as AllowedPresetBone] ?? null;
    },
    setHipsOffset(dx, dy, dz) {
      hips.position.set(baseHipsPos.x + dx, baseHipsPos.y + dy, baseHipsPos.z + dz);
    },
    setExpression(name, weight) {
      exprState[name] = Math.min(1, Math.max(0, weight));
    },
    setLookAtTarget(worldPos) {
      eyeOffset.x = THREE.MathUtils.clamp(worldPos.x * 0.012, -0.012, 0.012);
      eyeOffset.y = THREE.MathUtils.clamp((worldPos.y - 1.48) * 0.014, -0.01, 0.01);
    },
    update() {
      const blink = exprState.blink ?? 0;
      const blinkLeft = Math.max(blink, exprState.blinkLeft ?? exprState.wink_left ?? 0);
      const blinkRight = Math.max(blink, exprState.blinkRight ?? exprState.wink_right ?? 0);
      const surprised = exprState.surprised ?? 0;
      const eyeBoost = 1 + surprised * 0.25;
      leftEye.scale.set(eyeBoost, Math.max(0.12, 1 - blinkLeft * 0.88) * eyeBoost, 1);
      rightEye.scale.set(eyeBoost, Math.max(0.12, 1 - blinkRight * 0.88) * eyeBoost, 1);
      leftEye.position.set(eyeOffset.x, eyeOffset.y, 0);
      rightEye.position.set(eyeOffset.x, eyeOffset.y, 0);

      const mouthOpen = Math.max(
        exprState.aa ?? 0,
        (exprState.oh ?? 0) * 0.85,
        (exprState.ee ?? 0) * 0.65,
        (exprState.ih ?? 0) * 0.55,
        (exprState.ou ?? 0) * 0.6,
      );
      const happy = exprState.happy ?? 0;
      mouthMesh.scale.set(
        1 + mouthOpen * 2.1 + surprised * 0.8,
        1 + happy * 0.35 + (exprState.ee ?? 0) * 0.25,
        1,
      );
      mouthMesh.position.y = 0.055 + happy * 0.005 - mouthOpen * 0.006;
    },
    dispose() {
      root.traverse((obj) => {
        if (obj instanceof THREE.Mesh) {
          obj.geometry.dispose();
        }
      });
      bodyMat.dispose();
      accentMat.dispose();
      jointMat.dispose();
      eyeMat.dispose();
      mouthMat.dispose();
    },
  };
}
