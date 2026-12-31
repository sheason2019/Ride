import type * as THREE from 'three';

export interface AvatarRigMetadata {
  name: string;
  author: string;
  license: string;
  kind: 'procedural' | 'vrm';
  vrmVersion?: string;
}

/**
 * Uniform humanoid interface shared by `@pixiv/three-vrm` VRM 0.x/1.0 models
 * and the built-in procedural Studio Humanoid fallback rig.
 */
export interface AvatarRigAdapter {
  readonly root: THREE.Object3D;
  readonly metadata: AvatarRigMetadata;
  /** Resolves any VRM normalized humanoid bone name (18 core bones + finger joints). */
  getBoneNode(bone: string): THREE.Object3D | null;
  /** Applies a drift-free translation offset relative to the rig's rest hips position. */
  setHipsOffset(dx: number, dy: number, dz: number): void;
  setExpression(name: string, weight: number): void;
  setLookAtTarget(worldPos: THREE.Vector3): void;
  update(dt: number): void;
  dispose(): void;
}
