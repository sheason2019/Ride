/**
 * Full-duplex Web Audio pipeline:
 * - Downlink: gapless 24 kHz PCM16 scheduler + real-time frequency-band AnalyserNode
 *   producing AudioTelemetry for Lip-Sync and additive Prosody Micro-Motion.
 * - Uplink: microphone capture downsampled to 16 kHz PCM16 chunks + local VAD barge-in detector.
 */

import { SILENT_AUDIO_TELEMETRY, type AudioTelemetry } from '../motion/stateMachine';

export function base64ToBytes(b64: string): Uint8Array {
  const binary = atob(b64);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

export function bytesToBase64(bytes: Uint8Array): string {
  let bin = '';
  const chunkSize = 0x8000;
  for (let i = 0; i < bytes.length; i += chunkSize) {
    bin += String.fromCharCode(...bytes.subarray(i, i + chunkSize));
  }
  return btoa(bin);
}

export function pcm16Base64ToFloat32(b64: string): Float32Array {
  const bytes = base64ToBytes(b64);
  const count = Math.floor(bytes.byteLength / 2);
  const view = new DataView(bytes.buffer, bytes.byteOffset, count * 2);
  const out = new Float32Array(count);
  for (let i = 0; i < count; i++) {
    out[i] = view.getInt16(i * 2, true) / 32768;
  }
  return out;
}

export function pcmFloat32Base64ToFloat32(b64: string): Float32Array {
  const bytes = base64ToBytes(b64);
  const count = Math.floor(bytes.byteLength / 4);
  const view = new DataView(bytes.buffer, bytes.byteOffset, count * 4);
  const out = new Float32Array(count);
  for (let i = 0; i < count; i++) {
    out[i] = view.getFloat32(i * 4, true);
  }
  return out;
}

export function downsampleToFloat32(
  input: Float32Array,
  inputRate: number,
  targetRate = 16_000,
): Float32Array {
  if (inputRate <= 0 || input.length === 0) return new Float32Array(0);
  const ratio = inputRate / targetRate;
  const outLen = Math.max(1, Math.floor(input.length / ratio));
  const out = new Float32Array(outLen);
  for (let i = 0; i < outLen; i++) {
    const start = Math.floor(i * ratio);
    const end = Math.min(input.length, Math.max(start + 1, Math.floor((i + 1) * ratio)));
    let sum = 0;
    for (let j = start; j < end; j++) sum += input[j];
    out[i] = Math.max(-1, Math.min(1, sum / (end - start)));
  }
  return out;
}

export function float32ToBase64(samples: Float32Array): string {
  const buf = new ArrayBuffer(samples.length * 4);
  const view = new DataView(buf);
  for (let i = 0; i < samples.length; i++) {
    view.setFloat32(i * 4, samples[i], true);
  }
  return bytesToBase64(new Uint8Array(buf));
}

export function downsampleToPcm16(
  input: Float32Array,
  inputRate: number,
  targetRate = 16_000,
): Int16Array {
  if (inputRate <= 0 || input.length === 0) return new Int16Array(0);
  const ratio = inputRate / targetRate;
  const outLen = Math.max(1, Math.floor(input.length / ratio));
  const out = new Int16Array(outLen);
  for (let i = 0; i < outLen; i++) {
    const start = Math.floor(i * ratio);
    const end = Math.min(input.length, Math.max(start + 1, Math.floor((i + 1) * ratio)));
    let sum = 0;
    for (let j = start; j < end; j++) {
      sum += input[j];
    }
    const sample = Math.max(-1, Math.min(1, sum / (end - start)));
    out[i] = sample < 0 ? Math.round(sample * 32768) : Math.round(sample * 32767);
  }
  return out;
}

export function int16ToBase64(pcm: Int16Array): string {
  return bytesToBase64(new Uint8Array(pcm.buffer, pcm.byteOffset, pcm.byteLength));
}

export class PcmPlaybackEngine {
  private ctx: AudioContext | null = null;
  private analyser: AnalyserNode | null = null;
  private gainNode: GainNode | null = null;
  private activeSources = new Set<AudioBufferSourceNode>();
  private nextPlayTime = 0;
  private prevRms = 0;
  private timeData = new Float32Array(512);
  private freqData = new Uint8Array(256);

  private ensureContext(): AudioContext {
    if (!this.ctx) {
      // Use native hardware sample rate (e.g. 48 kHz on macOS) so WebAudio mixes
      // consecutive 24 kHz buffers seamlessly without per-node CoreAudio resampling clicks.
      this.ctx = new AudioContext();
      this.analyser = this.ctx.createAnalyser();
      this.analyser.fftSize = 512;
      this.analyser.smoothingTimeConstant = 0.6;
      this.gainNode = this.ctx.createGain();
      this.gainNode.gain.value = 0.92;
      this.gainNode.connect(this.analyser);
      this.analyser.connect(this.ctx.destination);
      this.timeData = new Float32Array(this.analyser.fftSize);
      this.freqData = new Uint8Array(this.analyser.frequencyBinCount);
    }
    if (this.ctx.state === 'suspended') {
      void this.ctx.resume();
    }
    return this.ctx;
  }

  /** Call from a user click/keypress gesture so browser autoplay policy never mutes 24 kHz TTS. */
  unlock(): void {
    this.ensureContext();
  }

  enqueuePcm16Base64(b64: string, sampleRate = 24_000): void {
    const samples = pcm16Base64ToFloat32(b64);
    this.enqueueFloat32(samples, sampleRate);
  }

  enqueueFloat32Base64(b64: string, sampleRate = 24_000): void {
    const samples = pcmFloat32Base64ToFloat32(b64);
    this.enqueueFloat32(samples, sampleRate);
  }

  enqueueFloat32(samples: Float32Array, sampleRate = 24_000): void {
    if (samples.length === 0) return;
    const ctx = this.ensureContext();
    const buffer = ctx.createBuffer(1, samples.length, sampleRate);
    const ch = buffer.getChannelData(0);
    ch.set(samples);

    // Subtle 3 ms boundary ramp prevents clicks if a chunk starts/ends away from zero crossing
    const rampSamples = Math.min(Math.floor(sampleRate * 0.003), Math.floor(samples.length / 4));
    const now = ctx.currentTime;
    const isFreshUtterance = this.nextPlayTime <= now + 0.02;
    if (isFreshUtterance) {
      for (let i = 0; i < rampSamples; i++) {
        ch[i] *= i / rampSamples;
      }
    }

    const src = ctx.createBufferSource();
    src.buffer = buffer;
    src.connect(this.gainNode!);

    // 320 ms jitter cushion on fresh utterances absorbs Token2Wav / FC variance cleanly
    const startAt = isFreshUtterance ? now + 0.32 : this.nextPlayTime;
    this.nextPlayTime = startAt + buffer.duration;

    this.activeSources.add(src);
    src.onended = () => {
      this.activeSources.delete(src);
    };
    src.start(startAt);
  }

  /** Immediately silence all queued speech frames on user barge-in. */
  flush(): void {
    for (const src of this.activeSources) {
      try {
        src.stop();
      } catch {
        // already ended
      }
      src.disconnect();
    }
    this.activeSources.clear();
    if (this.ctx) {
      this.nextPlayTime = this.ctx.currentTime;
    }
    this.prevRms = 0;
  }

  isSpeaking(): boolean {
    return this.activeSources.size > 0;
  }

  sampleTelemetry(): AudioTelemetry {
    if (!this.analyser || this.activeSources.size === 0) {
      this.prevRms *= 0.85;
      return SILENT_AUDIO_TELEMETRY;
    }
    this.analyser.getFloatTimeDomainData(this.timeData);
    this.analyser.getByteFrequencyData(this.freqData);

    let sumSq = 0;
    for (let i = 0; i < this.timeData.length; i++) {
      const s = this.timeData[i];
      sumSq += s * s;
    }
    const rms = Math.sqrt(sumSq / this.timeData.length);
    const onset = Math.max(0, rms - this.prevRms);
    this.prevRms = this.prevRms * 0.72 + rms * 0.28;

    const bandAvg = (from: number, to: number): number => {
      let acc = 0;
      const hi = Math.min(this.freqData.length, to);
      for (let i = from; i < hi; i++) acc += this.freqData[i];
      return hi > from ? acc / ((hi - from) * 255) : 0;
    };

    const lowEnergy = bandAvg(2, 16);
    const midEnergy = bandAvg(16, 48);
    const highEnergy = bandAvg(48, 120);

    return {
      rms,
      onset,
      lowEnergy,
      midEnergy,
      highEnergy,
      speaking: rms > 0.012 || this.activeSources.size > 0,
    };
  }

  dispose(): void {
    this.flush();
    if (this.ctx) {
      void this.ctx.close();
      this.ctx = null;
      this.analyser = null;
      this.gainNode = null;
    }
  }
}

export interface MicCaptureCallbacks {
  onPcm16Chunk: (base64Pcm16: string, rms: number) => void;
  onFloat32Chunk?: (samples16k: Float32Array, rms: number) => void;
  onVoiceActivity?: (rms: number) => void;
  onError?: (message: string) => void;
}

export class MicCaptureEngine {
  private stream: MediaStream | null = null;
  private ctx: AudioContext | null = null;
  private processor: ScriptProcessorNode | null = null;
  private source: MediaStreamAudioSourceNode | null = null;
  private running = false;

  get active(): boolean {
    return this.running;
  }

  async start(callbacks: MicCaptureCallbacks): Promise<void> {
    if (this.running) return;
    if (!navigator.mediaDevices?.getUserMedia) {
      throw new Error('Microphone API unavailable in this browser context.');
    }
    const stream = await navigator.mediaDevices.getUserMedia({
      audio: {
        echoCancellation: true,
        noiseSuppression: true,
        autoGainControl: true,
        channelCount: 1,
      },
    });
    const ctx = new AudioContext();
    const source = ctx.createMediaStreamSource(stream);
    // ScriptProcessorNode keeps zero extra worker asset path requirements inside CSP-isolated module iframes.
    const processor = ctx.createScriptProcessor(2048, 1, 1);

    processor.onaudioprocess = (ev) => {
      if (!this.running) return;
      const channel = ev.inputBuffer.getChannelData(0);
      let sumSq = 0;
      for (let i = 0; i < channel.length; i++) {
        sumSq += channel[i] * channel[i];
      }
      const rms = Math.sqrt(sumSq / channel.length);
      if (rms > 0.045) {
        callbacks.onVoiceActivity?.(rms);
      }
      const f32 = downsampleToFloat32(channel, ctx.sampleRate, 16_000);
      callbacks.onFloat32Chunk?.(f32, rms);
      const pcm = downsampleToPcm16(channel, ctx.sampleRate, 16_000);
      callbacks.onPcm16Chunk(int16ToBase64(pcm), rms);
    };

    source.connect(processor);
    processor.connect(ctx.destination);

    this.stream = stream;
    this.ctx = ctx;
    this.source = source;
    this.processor = processor;
    this.running = true;
  }

  stop(): void {
    this.running = false;
    this.processor?.disconnect();
    this.source?.disconnect();
    this.processor = null;
    this.source = null;
    if (this.stream) {
      for (const track of this.stream.getTracks()) track.stop();
      this.stream = null;
    }
    if (this.ctx) {
      void this.ctx.close();
      this.ctx = null;
    }
  }
}
