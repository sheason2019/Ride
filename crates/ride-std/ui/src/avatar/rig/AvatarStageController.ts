/**
 * Three.js WebGL Stage Controller managing scene lighting, OrbitControls,
 * active VRM / fallback humanoid rig, and the 4-layer AvatarMotionEngine loop.
 */

import * as THREE from 'three';
import { OrbitControls } from 'three/examples/jsm/controls/OrbitControls.js';
import type { VRM } from '@pixiv/three-vrm';
import type { ParametricPresetSpec, PerformanceDirective } from '../protocol/schema';
import {
  AvatarMotionEngine,
  SILENT_AUDIO_TELEMETRY,
  type AudioTelemetry,
  type HybridMotionOptions,
  type MotionEngineTelemetry,
} from '../motion/stateMachine';
import { createFallbackHumanoidRig } from './fallbackHumanoid';
import { loadVrmFromBuffer, loadVrmaClipFromBuffer } from './vrmAdapter';
import type { AvatarRigAdapter, AvatarRigMetadata } from './types';

export interface StageFrameStats {
  fps: number;
  telemetry: MotionEngineTelemetry;
  rigMeta: AvatarRigMetadata;
}

export class AvatarStageController {
  private readonly container: HTMLElement;
  private readonly renderer: THREE.WebGLRenderer;
  private readonly scene: THREE.Scene;
  private readonly camera: THREE.PerspectiveCamera;
  private readonly controls: OrbitControls;
  private readonly resizeObserver: ResizeObserver;
  private readonly gridHelper: THREE.GridHelper;
  private readonly rimLight: THREE.DirectionalLight;

  readonly motion = new AvatarMotionEngine();

  private activeRig: AvatarRigAdapter | null = null;
  private activeVrm: VRM | null = null;
  private rafId = 0;
  private lastTs = 0;
  private fpsFrames = 0;
  private fpsAccum = 0;
  private currentFps = 60;
  private statsTimer = 0;
  private disposed = false;

  private audioProvider: () => AudioTelemetry = () => SILENT_AUDIO_TELEMETRY;
  private onStats?: (stats: StageFrameStats) => void;

  constructor(container: HTMLElement, onStats?: (stats: StageFrameStats) => void) {
    this.container = container;
    this.onStats = onStats;

    this.scene = new THREE.Scene();

    const width = Math.max(container.clientWidth, 320);
    const height = Math.max(container.clientHeight, 320);

    this.camera = new THREE.PerspectiveCamera(30, width / height, 0.1, 40);
    this.camera.position.set(0, 1.32, 2.65);

    this.renderer = new THREE.WebGLRenderer({
      antialias: true,
      alpha: true,
      powerPreference: 'high-performance',
    });
    this.renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
    this.renderer.setSize(width, height, false);
    this.renderer.shadowMap.enabled = true;
    this.renderer.shadowMap.type = THREE.PCFSoftShadowMap;
    this.renderer.toneMapping = THREE.ACESFilmicToneMapping;
    this.renderer.toneMappingExposure = 1.05;
    this.renderer.domElement.style.display = 'block';
    this.renderer.domElement.style.width = '100%';
    this.renderer.domElement.style.height = '100%';
    container.appendChild(this.renderer.domElement);

    // Three-point studio lighting
    const hemi = new THREE.HemisphereLight(0xf8fafc, 0x334155, 1.15);
    this.scene.add(hemi);

    const key = new THREE.DirectionalLight(0xffffff, 1.55);
    key.position.set(1.8, 2.8, 2.4);
    key.castShadow = true;
    key.shadow.mapSize.set(1024, 1024);
    key.shadow.bias = -0.0004;
    this.scene.add(key);

    this.rimLight = new THREE.DirectionalLight(0x60a5fa, 0.9);
    this.rimLight.position.set(-2.0, 2.2, -1.8);
    this.scene.add(this.rimLight);

    // Subtle studio floor shadow catcher + grid
    const floor = new THREE.Mesh(
      new THREE.CircleGeometry(3.2, 48),
      new THREE.ShadowMaterial({ opacity: 0.18 }),
    );
    floor.rotation.x = -Math.PI / 2;
    floor.receiveShadow = true;
    this.scene.add(floor);

    this.gridHelper = new THREE.GridHelper(4.8, 16, 0x64748b, 0x94a3b8);
    const gridMat = this.gridHelper.material as THREE.Material;
    gridMat.transparent = true;
    gridMat.opacity = 0.22;
    this.scene.add(this.gridHelper);

    this.controls = new OrbitControls(this.camera, this.renderer.domElement);
    this.controls.enableDamping = true;
    this.controls.dampingFactor = 0.08;
    this.controls.minDistance = 0.9;
    this.controls.maxDistance = 4.6;
    this.controls.maxPolarAngle = Math.PI * 0.56;
    this.controls.target.set(0, 1.18, 0);
    this.controls.update();

    this.resizeObserver = new ResizeObserver(() => this.handleResize());
    this.resizeObserver.observe(container);

    this.mountFallbackRig();
    this.lastTs = performance.now();
    this.rafId = requestAnimationFrame(this.tick);
  }

  setAudioProvider(provider: () => AudioTelemetry): void {
    this.audioProvider = provider;
  }

  setThemeMode(dark: boolean): void {
    this.rimLight.color.setHex(dark ? 0x60a5fa : 0x3b82f6);
    const mat = this.gridHelper.material as THREE.Material;
    mat.opacity = dark ? 0.2 : 0.14;
  }

  setMotionOptions(opts: Partial<HybridMotionOptions>): void {
    this.motion.setOptions(opts);
  }

  setCustomPresets(presets: readonly ParametricPresetSpec[]): void {
    this.motion.setCustomPresets(presets);
  }

  applyDirective(directive: PerformanceDirective): void {
    this.motion.applyDirective(directive);
  }

  bargeInInterrupt(): void {
    this.motion.bargeInInterrupt();
  }

  resetCamera(): void {
    this.camera.position.set(0, 1.32, 2.65);
    this.controls.target.set(0, 1.18, 0);
    this.controls.update();
  }

  mountFallbackRig(): AvatarRigMetadata {
    this.replaceRig(createFallbackHumanoidRig(), null);
    return this.activeRig!.metadata;
  }

  async loadVrmBuffer(buffer: ArrayBuffer, filename: string): Promise<AvatarRigMetadata> {
    const loaded = await loadVrmFromBuffer(buffer, filename);
    this.replaceRig(loaded.adapter, loaded.vrm);
    return loaded.adapter.metadata;
  }

  async loadVrmaBuffer(buffer: ArrayBuffer, clipId: string): Promise<string> {
    if (!this.activeVrm) {
      throw new Error('Load a .vrm character before importing .vrma animation clips.');
    }
    const clip = await loadVrmaClipFromBuffer(buffer, this.activeVrm, clipId);
    this.motion.registerExternalClip(clipId, clip);
    return clip.name;
  }

  private replaceRig(next: AvatarRigAdapter, vrm: VRM | null): void {
    this.motion.detachRig();
    if (this.activeRig) {
      this.scene.remove(this.activeRig.root);
      this.activeRig.dispose();
    }
    this.activeRig = next;
    this.activeVrm = vrm;
    this.scene.add(next.root);
    this.motion.attachRig(next);
  }

  private handleResize(): void {
    if (this.disposed) return;
    const width = Math.max(this.container.clientWidth, 1);
    const height = Math.max(this.container.clientHeight, 1);
    this.camera.aspect = width / height;
    this.camera.updateProjectionMatrix();
    this.renderer.setSize(width, height, false);
  }

  private readonly tick = (now: number): void => {
    if (this.disposed) return;
    this.rafId = requestAnimationFrame(this.tick);

    const dt = Math.min(Math.max((now - this.lastTs) / 1000, 0.001), 0.05);
    this.lastTs = now;

    this.fpsFrames += 1;
    this.fpsAccum += dt;
    if (this.fpsAccum >= 0.5) {
      this.currentFps = Math.round(this.fpsFrames / this.fpsAccum);
      this.fpsFrames = 0;
      this.fpsAccum = 0;
    }

    const audio = this.audioProvider();
    const telemetry = this.motion.update(dt, audio);
    this.controls.update();
    this.renderer.render(this.scene, this.camera);

    this.statsTimer += dt;
    if (this.onStats && this.activeRig && this.statsTimer >= 0.12) {
      this.statsTimer = 0;
      this.onStats({
        fps: this.currentFps,
        telemetry,
        rigMeta: this.activeRig.metadata,
      });
    }
  };

  dispose(): void {
    this.disposed = true;
    cancelAnimationFrame(this.rafId);
    this.resizeObserver.disconnect();
    this.controls.dispose();
    this.motion.detachRig();
    if (this.activeRig) {
      this.scene.remove(this.activeRig.root);
      this.activeRig.dispose();
      this.activeRig = null;
    }
    this.renderer.dispose();
    this.renderer.domElement.remove();
  }
}
