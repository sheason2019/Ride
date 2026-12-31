/**
 * `@pixiv/three-vrm` & `@pixiv/three-vrm-animation` loader and AvatarRigAdapter wrapper.
 * Supports VRM 0.x and VRM 1.0 `.vrm` files as well as `.vrma` animation clips.
 */

import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { VRM, VRMLoaderPlugin, VRMUtils, type VRMHumanBoneName } from '@pixiv/three-vrm';
import {
  VRMAnimationLoaderPlugin,
  createVRMAnimationClip,
  type VRMAnimation,
} from '@pixiv/three-vrm-animation';
import type { AvatarRigAdapter, AvatarRigMetadata } from './types';

function createGltfLoader(): GLTFLoader {
  const loader = new GLTFLoader();
  loader.register((parser) => new VRMLoaderPlugin(parser));
  loader.register((parser) => new VRMAnimationLoaderPlugin(parser));
  return loader;
}

function readVrmMetadata(vrm: VRM, fallbackName: string): AvatarRigMetadata {
  const meta = vrm.meta;
  if (meta.metaVersion === '1') {
    return {
      name: meta.name || fallbackName,
      author: meta.authors?.join(', ') || 'Unknown',
      license: meta.licenseUrl || 'VRM 1.0',
      kind: 'vrm',
      vrmVersion: '1.0',
    };
  }
  return {
    name: meta.title || fallbackName,
    author: meta.author || 'Unknown',
    license: meta.licenseName || 'VRM 0.x',
    kind: 'vrm',
    vrmVersion: '0.x',
  };
}

export interface LoadedVrmHandle {
  adapter: AvatarRigAdapter;
  vrm: VRM;
}

export async function loadVrmFromBuffer(
  buffer: ArrayBuffer,
  fallbackName: string,
): Promise<LoadedVrmHandle> {
  const loader = createGltfLoader();
  const gltf = await loader.parseAsync(buffer, '');
  const vrm = gltf.userData.vrm as VRM | undefined;
  if (!vrm) {
    throw new Error('File does not contain valid VRM humanoid metadata.');
  }

  VRMUtils.removeUnnecessaryVertices(gltf.scene);
  VRMUtils.combineSkeletons(gltf.scene);
  VRMUtils.rotateVRM0(vrm);

  // After VRMUtils.rotateVRM0, both VRM 0.x and VRM 1.0 face +Z toward our studio camera.
  vrm.scene.traverse((obj) => {
    obj.frustumCulled = false;
    if (obj instanceof THREE.Mesh) {
      obj.castShadow = true;
      obj.receiveShadow = true;
    }
  });

  const lookAtTarget = new THREE.Object3D();
  lookAtTarget.position.set(0, 1.48, 2.2);
  vrm.scene.add(lookAtTarget);
  if (vrm.lookAt) {
    vrm.lookAt.target = lookAtTarget;
  }

  const metadata = readVrmMetadata(vrm, fallbackName);
  const hipsNode = vrm.humanoid?.getNormalizedBoneNode('hips') ?? null;
  const baseHipsPos = hipsNode ? hipsNode.position.clone() : new THREE.Vector3();

  const adapter: AvatarRigAdapter = {
    root: vrm.scene,
    metadata,
    getBoneNode(bone: string) {
      return vrm.humanoid?.getNormalizedBoneNode(bone as VRMHumanBoneName) ?? null;
    },
    setHipsOffset(dx: number, dy: number, dz: number) {
      if (!hipsNode) return;
      hipsNode.position.set(baseHipsPos.x + dx, baseHipsPos.y + dy, baseHipsPos.z + dz);
    },
    setExpression(name: string, weight: number) {
      const clamped = Math.min(1, Math.max(0, weight));
      const mapped =
        name === 'wink_left' ? 'blinkLeft' : name === 'wink_right' ? 'blinkRight' : name;
      vrm.expressionManager?.setValue(mapped, clamped);
    },
    setLookAtTarget(worldPos: THREE.Vector3) {
      lookAtTarget.position.copy(worldPos);
    },
    update(dt: number) {
      vrm.update(dt);
    },
    dispose() {
      VRMUtils.deepDispose(vrm.scene);
    },
  };

  return { adapter, vrm };
}

export async function loadVrmaClipFromBuffer(
  buffer: ArrayBuffer,
  vrm: VRM,
  clipName: string,
): Promise<THREE.AnimationClip> {
  const loader = createGltfLoader();
  const gltf = await loader.parseAsync(buffer, '');
  const animations = gltf.userData.vrmAnimations as VRMAnimation[] | undefined;
  const first = animations?.[0];
  if (!first) {
    throw new Error('File does not contain a valid VRMAnimation (.vrma) track.');
  }
  const clip = createVRMAnimationClip(first, vrm);
  clip.name = clipName;
  return clip;
}
