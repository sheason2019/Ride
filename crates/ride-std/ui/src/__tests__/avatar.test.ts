import { describe, expect, it } from 'vitest';
import {
  parseDirectiveFromPayload,
  sanitizeDirective,
  type ParametricPresetSpec,
} from '../avatar/protocol/schema';
import {
  MOTION_BUFFER_CAPACITY,
  MotionBuffer,
  clampBoneEulerDeg,
} from '../avatar/motion/safety';
import {
  BUILTIN_PARAMETRIC_PRESETS,
  compileParametricClip,
} from '../avatar/motion/presets';
import {
  createParserState,
  detectProtocolKind,
  processRealtimeServerEvent,
} from '../avatar/realtime/minicpmClient';
import {
  downsampleToPcm16,
  float32ToBase64,
  int16ToBase64,
  pcm16Base64ToFloat32,
  pcmFloat32Base64ToFloat32,
} from '../avatar/realtime/audioPipeline';
import { AvatarMotionEngine } from '../avatar/motion/stateMachine';
import { createFallbackHumanoidRig } from '../avatar/rig/fallbackHumanoid';

describe('Avatar performance directive schema & red-line guards', () => {
  it('sanitizes and clamps extreme directive values', () => {
    const d = sanitizeDirective(
      {
        emotion: 'enthusiastic',
        gesture: 'Explain Right Hand!',
        gaze: 'side',
        intensity: 2.5,
        amplitude: 5.0,
        tempo: 0.2,
        fadeMs: 20,
        bodyMask: 'arms',
      },
      'minicpm',
    );
    expect(d.emotion).toBe('enthusiastic');
    expect(d.gesture).toBe('explain_right_hand');
    expect(d.gaze).toBe('side');
    expect(d.intensity).toBe(1);
    expect(d.amplitude).toBe(1.5);
    expect(d.tempo).toBe(0.5);
    expect(d.fadeMs).toBe(80);
    expect(d.bodyMask).toBe('arms');
  });

  it('flags and strips forbidden raw skeleton payloads', () => {
    const parsed = parseDirectiveFromPayload(
      JSON.stringify({
        emotion: 'gentle',
        gesture: 'nod',
        gaze: 'user',
        intensity: 0.7,
        quaternions: [[0, 0, 0, 1]],
      }),
    );
    expect(parsed).not.toBeNull();
    expect(parsed!.strippedForbidden).toBe(true);
    expect(parsed!.directive.gesture).toBe('nod');
    expect('quaternions' in parsed!.directive).toBe(false);
  });
});

describe('MiniCPM-o 5.5 /v1/realtime?duplex=1 event parser', () => {
  it('parses streamed silent set_avatar_performance tool calls', () => {
    const state = createParserState();
    const part1 = processRealtimeServerEvent(
      {
        type: 'response.function_call_arguments.delta',
        call_id: 'call_1',
        delta: '{"emotion":"thinking","gesture":"think_chin",',
      },
      state,
    );
    expect(part1.directive).toBeUndefined();

    const part2 = processRealtimeServerEvent(
      {
        type: 'response.function_call_arguments.delta',
        call_id: 'call_1',
        delta: '"gaze":"side","intensity":0.8,"amplitude":1.2}',
      },
      state,
    );
    expect(part2.directive).toBeUndefined();

    const done = processRealtimeServerEvent(
      {
        type: 'response.function_call_arguments.done',
        call_id: 'call_1',
      },
      state,
    );
    expect(done.ackToolCallId).toBe('call_1');
    expect(done.directive?.emotion).toBe('thinking');
    expect(done.directive?.gesture).toBe('think_chin');
    expect(done.directive?.amplitude).toBe(1.2);
  });

  it('detects audio deltas and barge-in interruption events', () => {
    const state = createParserState();
    const audio = processRealtimeServerEvent(
      { type: 'response.output_audio.delta', delta: 'AAAA' },
      state,
    );
    expect(audio.audioDelta).toBe('AAAA');

    const bargeIn = processRealtimeServerEvent(
      { type: 'input_audio_buffer.speech_started' },
      state,
    );
    expect(bargeIn.bargeInReason).toBe('input_audio_buffer.speech_started');
  });

  it('handles llama-omni-server /backend FC tool_call, float32 audio, and protocol detection', () => {
    expect(detectProtocolKind('ws://127.0.0.1:19095/backend')).toBe('llama-omni-backend');
    expect(detectProtocolKind('ws://127.0.0.1:8099/v1/realtime?duplex=1')).toBe('vllm-realtime');

    const state = createParserState();
    const fc = processRealtimeServerEvent(
      {
        type: 'response.tool_call.done',
        tool_call_id: 'tc_42',
        call: {
          name: 'set_avatar_performance',
          arguments: {
            emotion: 'enthusiastic',
            gesture: 'wave',
            gaze: 'user',
            intensity: 0.9,
            amplitude: 1.25,
          },
        },
      },
      state,
    );
    expect(fc.ackToolCallId).toBe('tc_42');
    expect(fc.ackProtocol).toBe('llama-omni-backend');
    expect(fc.directive?.gesture).toBe('wave');
    expect(fc.directive?.amplitude).toBe(1.25);

    const sample = new Float32Array([0.25, -0.5, 0.75]);
    const b64 = float32ToBase64(sample);
    const audioEv = processRealtimeServerEvent(
      { type: 'response.spoken.delta', audio: b64, sample_rate: 24000 },
      state,
    );
    expect(audioEv.audioFormat).toBe('f32');
    expect(audioEv.sampleRate).toBe(24000);
    const decoded = pcmFloat32Base64ToFloat32(audioEv.audioDelta!);
    expect(decoded[0]).toBeCloseTo(0.25, 5);
    expect(decoded[1]).toBeCloseTo(-0.5, 5);
  });
});

describe('Safety net: MotionBuffer & parameterized preset compiler', () => {
  it('enforces anatomical joint bounds and smooths 30-frame buffer', () => {
    const head = clampBoneEulerDeg('head', 90, -120, 45, true);
    expect(head.clamped).toBe(true);
    expect(head.rx).toBe(28);
    expect(head.ry).toBe(-48);
    expect(head.rz).toBe(24);

    const hip = clampBoneEulerDeg('hips', 40, -50, 30, true);
    expect(hip.clamped).toBe(true);
    expect(hip.rx).toBe(18);
    expect(hip.ry).toBe(-28);
    expect(hip.rz).toBe(16);

    const buf = new MotionBuffer(MOTION_BUFFER_CAPACITY);
    let lastOut = 0;
    for (let i = 0; i < 40; i++) {
      const res = buf.pushAndFilter(
        {
          headPitch: 40, // exceeds 28 deg limit
          headYaw: 0,
          headRoll: 0,
          spinePitch: 5,
          spineRoll: 0,
          chestYaw: 0,
        },
        1 / 60,
        true,
      );
      expect(res.clampedCount).toBe(1);
      lastOut = res.frame.headPitch;
    }
    expect(buf.fill).toBe(MOTION_BUFFER_CAPACITY);
    expect(lastOut).toBeLessThanOrEqual(28);
    expect(lastOut).toBeGreaterThan(22);
  });

  it('compiles parameterized preset clips with amplitude scaling and clamping', () => {
    const nod = BUILTIN_PARAMETRIC_PRESETS.find((p) => p.id === 'nod')!;
    const subtle = compileParametricClip(nod, (bone) => bone, 0.4, true);
    const intense = compileParametricClip(nod, (bone) => bone, 1.5, true);
    expect(subtle.clip.tracks.length).toBe(2);
    expect(intense.clip.tracks.length).toBe(2);
    expect(subtle.clampedKeyframes).toBe(0);

    const extremeSpec: ParametricPresetSpec = {
      id: 'extreme_test',
      label: 'Extreme',
      description: 'Test clamp',
      durationSec: 1.0,
      loopClip: false,
      bodyMask: 'head',
      defaultAmplitude: 1.0,
      defaultTempo: 1.0,
      defaultFadeMs: 200,
      tracks: {
        head: [
          { t: 0, rx: 0, ry: 0, rz: 0 },
          { t: 1, rx: 80, ry: 0, rz: 0 },
        ],
      },
    };
    const compiled = compileParametricClip(extremeSpec, (b) => b, 1.0, true);
    expect(compiled.clampedKeyframes).toBe(1);
  });

  it('roundtrips PCM16 downsampling and base64 decoding', () => {
    const input = new Float32Array(480);
    for (let i = 0; i < input.length; i++) {
      input[i] = Math.sin((i / 480) * Math.PI * 2) * 0.5;
    }
    const pcm16 = downsampleToPcm16(input, 48_000, 16_000);
    expect(pcm16.length).toBe(160);
    const decoded = pcm16Base64ToFloat32(int16ToBase64(pcm16));
    expect(decoded.length).toBe(160);
    expect(Math.max(...decoded)).toBeGreaterThan(0.45);
    expect(Math.min(...decoded)).toBeLessThan(-0.45);
  });

  it('never accumulates rotational drift on un-keyed bones over 300 frames', () => {
    const rig = createFallbackHumanoidRig();
    const engine = new AvatarMotionEngine();
    engine.attachRig(rig);
    engine.applyDirective({
      emotion: 'thinking',
      gesture: 'explain_right_hand',
      gaze: 'side',
      intensity: 0.9,
      source: 'test',
    });

    for (let i = 0; i < 300; i++) {
      engine.update(1 / 60, {
        rms: 0.25,
        onset: i % 20 === 0 ? 0.3 : 0,
        lowEnergy: 0.3,
        midEnergy: 0.5,
        highEnergy: 0.2,
        speaking: true,
      });
    }

    const head = rig.getBoneNode('head')!;
    const spine = rig.getBoneNode('spine')!;
    const radToDeg = 180 / Math.PI;
    expect(Math.abs(head.rotation.x * radToDeg)).toBeLessThanOrEqual(29);
    expect(Math.abs(head.rotation.y * radToDeg)).toBeLessThanOrEqual(49);
    expect(Math.abs(head.rotation.z * radToDeg)).toBeLessThanOrEqual(25);
    expect(Math.abs(spine.rotation.x * radToDeg)).toBeLessThanOrEqual(21);
    expect(Math.abs(spine.rotation.z * radToDeg)).toBeLessThanOrEqual(17);
    rig.dispose();
  });

  it('advances multi-step choreography sequences and cancels cleanly on barge-in', () => {
    const rig = createFallbackHumanoidRig();
    const engine = new AvatarMotionEngine();
    engine.attachRig(rig);
    engine.applyDirective({
      emotion: 'playful',
      gesture: 'think_chin',
      gaze: 'side',
      intensity: 0.85,
      source: 'test_combo',
      sequence: [
        {
          gesture: 'think_chin',
          durationMs: 300,
          stance: 'shy_inward',
          handPose: 'relaxed',
          facialCue: 'none',
        },
        {
          gesture: 'peace_pose',
          durationMs: 500,
          stance: 'playful_tilt',
          handPose: 'peace',
          facialCue: 'wink_right',
        },
        {
          gesture: 'wave',
          durationMs: 500,
          stance: 'confident_hip',
          handPose: 'open',
          facialCue: 'sparkle',
        },
      ],
    });

    const silent = {
      rms: 0,
      onset: 0,
      lowEnergy: 0,
      midEnergy: 0,
      highEnergy: 0,
      speaking: false,
    };

    const t0 = engine.update(0.02, silent);
    expect(t0.gesture).toBe('think_chin');
    expect(t0.stance).toBe('shy_inward');
    expect(t0.sequenceRemaining).toBe(2);

    // Advance past first 300 ms beat
    let t1 = t0;
    for (let i = 0; i < 20; i++) {
      t1 = engine.update(0.02, silent);
    }
    expect(t1.gesture).toBe('peace_pose');
    expect(t1.stance).toBe('playful_tilt');
    expect(t1.handPose).toBe('peace');
    expect(t1.facialCue).toBe('wink_right');
    expect(t1.sequenceRemaining).toBe(1);

    // Barge-in must immediately flush queued combo steps
    engine.bargeInInterrupt();
    const t2 = engine.update(0.02, silent);
    expect(t2.gesture).toBe('listen');
    expect(t2.stance).toBe('attentive_lean');
    expect(t2.handPose).toBe('relaxed');
    expect(t2.facialCue).toBe('none');
    expect(t2.sequenceRemaining).toBe(0);
    rig.dispose();
  });
});
