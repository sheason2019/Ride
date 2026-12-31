/**
 * Unified MiniCPM-o 5.5 Full-Duplex WebSocket client supporting BOTH:
 *   1. `llama-omni-server` native `/backend` protocol (macOS Apple Silicon Metal,
 *      both `fc_duplex: true` OmniAgent-Flow constrained tool calling & plain duplex,
 *      1 s 16 kHz float32 PCM units uplink -> 24 kHz float32 PCM downlink).
 *   2. `vLLM-Omni` / OpenAI-compatible `/v1/realtime?duplex=1` protocol
 *      (16 kHz pcm16 uplink -> 24 kHz pcm16 downlink + `response.function_call_arguments.*`).
 */

import {
  LLAMA_OMNI_PERFORMANCE_TOOL_SPEC,
  MINICPM_DIRECTOR_SYSTEM_PROMPT,
  MINICPM_PERFORMANCE_TOOL_SPEC,
  parseDirectiveFromPayload,
  sanitizeDirective,
  type PerformanceDirective,
} from '../protocol/schema';
import { float32ToBase64 } from './audioPipeline';

export type RealtimeConnState = 'disconnected' | 'connecting' | 'connected' | 'error';
export type DuplexProtocolKind = 'llama-omni-backend' | 'vllm-realtime';

export interface RealtimeLogEntry {
  id: string;
  ts: number;
  kind: 'system' | 'spoken' | 'directive' | 'barge_in' | 'error';
  text: string;
}

export interface UnitMetrics {
  unitIndex: number;
  latencyMs: number;
}

export interface MiniCpmClientCallbacks {
  onStateChange: (state: RealtimeConnState, detail?: string) => void;
  onDirective: (directive: PerformanceDirective, strippedForbidden: boolean) => void;
  onAudioDelta: (base64Pcm: string, format: 'pcm16' | 'f32', sampleRate: number) => void;
  onSpokenDelta: (delta: string) => void;
  onBargeIn: (reason: string) => void;
  onUnitMetrics?: (metrics: UnitMetrics) => void;
  onLog: (entry: RealtimeLogEntry) => void;
}

export interface RealtimeParserState {
  fnBuffers: Map<string, string>;
  textBuffer: string;
  unitSendTs: Map<string, number>;
  wasSpeaking: boolean;
}

export function createParserState(): RealtimeParserState {
  return {
    fnBuffers: new Map(),
    textBuffer: '',
    unitSendTs: new Map(),
    wasSpeaking: false,
  };
}

export function detectProtocolKind(wsUrl: string): DuplexProtocolKind {
  try {
    const parsed = new URL(wsUrl);
    if (parsed.pathname.endsWith('/backend')) {
      return 'llama-omni-backend';
    }
  } catch {
    if (wsUrl.trim().endsWith('/backend')) {
      return 'llama-omni-backend';
    }
  }
  return 'vllm-realtime';
}

export interface ParsedServerAction {
  audioDelta?: string;
  audioFormat?: 'pcm16' | 'f32';
  sampleRate?: number;
  spokenDelta?: string;
  directive?: PerformanceDirective;
  strippedForbidden?: boolean;
  bargeInReason?: string;
  ackToolCallId?: string;
  ackProtocol?: DuplexProtocolKind;
  unitCommitted?: number;
  unitMetrics?: UnitMetrics;
  sessionCreatedId?: string;
  sessionClosedReason?: string;
  logText?: string;
  errorText?: string;
}

function extractStepsText(steps: unknown): string {
  if (!Array.isArray(steps)) return '';
  let out = '';
  for (const step of steps) {
    if (step && typeof step === 'object' && typeof (step as { text?: unknown }).text === 'string') {
      out += (step as { text: string }).text;
    }
  }
  return out;
}

/**
 * Pure protocol event dispatcher covering both `llama-omni-server /backend`
 * (FC duplex & plain duplex) and `vLLM-Omni /v1/realtime?duplex=1`.
 */
export function processRealtimeServerEvent(
  event: Record<string, unknown>,
  state: RealtimeParserState,
): ParsedServerAction {
  const type = typeof event.type === 'string' ? event.type : '';

  // --- llama-omni-server /backend lifecycle & FC events ---
  if (type === 'session.created' && typeof event.session_id === 'string') {
    return { sessionCreatedId: event.session_id, logText: `session.created (${event.session_id})` };
  }

  if (type === 'session.closed') {
    const reason = typeof event.reason === 'string' ? event.reason : 'closed';
    const detail = typeof event.message === 'string' ? ` (${event.message})` : '';
    return { sessionClosedReason: reason, logText: `session.closed: ${reason}${detail}` };
  }

  if (type === 'response.unit.started') {
    const unitIndex = typeof event.unit_index === 'number' ? event.unit_index : 0;
    const inputId = typeof event.input_id === 'string' ? event.input_id : '';
    const sent = inputId ? state.unitSendTs.get(inputId) : undefined;
    if (inputId) state.unitSendTs.delete(inputId);
    const latencyMs = sent ? Math.max(0, Math.round(Date.now() - sent)) : 0;
    return { unitMetrics: { unitIndex, latencyMs } };
  }

  if (type === 'response.unit.committed') {
    const unitIndex = typeof event.unit_index === 'number' ? event.unit_index : 0;
    return { unitCommitted: unitIndex };
  }

  if (type === 'response.spoken.delta' || type === 'response.spoken.delta.audio') {
    const audio = typeof event.audio === 'string' ? event.audio : '';
    const sampleRate = typeof event.sample_rate === 'number' ? event.sample_rate : 24_000;
    if (audio) {
      state.wasSpeaking = true;
      return { audioDelta: audio, audioFormat: 'f32', sampleRate };
    }
    const text = extractStepsText(event.steps);
    if (text) {
      state.wasSpeaking = true;
      return { spokenDelta: text };
    }
    return {};
  }

  if (type === 'response.spoken.end') {
    const reason = typeof event.reason === 'string' ? event.reason : '';
    if (reason === 'listen' || reason === 'turn_eos') {
      state.wasSpeaking = false;
      return {};
    }
    return { logText: `spoken.end (${reason})` };
  }

  if (type === 'response.tool_call.done') {
    const callId =
      typeof event.tool_call_id === 'string'
        ? event.tool_call_id
        : typeof (event.call as Record<string, unknown> | undefined)?.id === 'string'
          ? String((event.call as Record<string, unknown>).id)
          : undefined;
    const call = event.call as Record<string, unknown> | undefined;
    const rawArgs = call?.arguments;
    if (rawArgs && typeof rawArgs === 'object' && !Array.isArray(rawArgs)) {
      const obj = rawArgs as Record<string, unknown>;
      const strippedForbidden =
        'quaternions' in obj || 'skeleton' in obj || 'bones' in obj || 'joints' in obj;
      return {
        directive: sanitizeDirective(obj, 'minicpm-fc'),
        strippedForbidden,
        ackToolCallId: callId,
        ackProtocol: 'llama-omni-backend',
      };
    }
    if (typeof rawArgs === 'string') {
      const parsed = parseDirectiveFromPayload(rawArgs, 'minicpm-fc');
      if (parsed) {
        return {
          directive: parsed.directive,
          strippedForbidden: parsed.strippedForbidden,
          ackToolCallId: callId,
          ackProtocol: 'llama-omni-backend',
        };
      }
    }
    return { ackToolCallId: callId, ackProtocol: 'llama-omni-backend' };
  }

  if (type === 'response.think.end') {
    const full = typeof event.full_text === 'string' ? event.full_text : '';
    const parsed = parseDirectiveFromPayload(full, 'minicpm-think');
    if (parsed) {
      return {
        directive: parsed.directive,
        strippedForbidden: parsed.strippedForbidden,
      };
    }
    return full ? { logText: `think: ${full.slice(0, 120)}` } : {};
  }

  // Plain full-duplex /backend (fc_duplex=false) output deltas
  if (type === 'response.output.delta') {
    const kind = typeof event.kind === 'string' ? event.kind : '';
    if (kind === 'audio' && typeof event.data === 'string' && event.data) {
      const sampleRate = typeof event.sample_rate === 'number' ? event.sample_rate : 24_000;
      return { audioDelta: event.data, audioFormat: 'f32', sampleRate };
    }
    if (kind === 'text' && typeof event.data === 'string' && event.data) {
      state.textBuffer += event.data;
      if (state.textBuffer.includes('}')) {
        const parsed = parseDirectiveFromPayload(state.textBuffer, 'minicpm');
        if (parsed) {
          state.textBuffer = '';
          return {
            directive: parsed.directive,
            strippedForbidden: parsed.strippedForbidden,
          };
        }
      }
      return state.textBuffer.trimStart().startsWith('{') ? {} : { spokenDelta: event.data };
    }
    return {};
  }

  if (type === 'response.warning') {
    const msg = typeof event.message === 'string' ? event.message : JSON.stringify(event);
    return { logText: `warning: ${msg}` };
  }

  // --- vLLM-Omni / OpenAI Realtime /v1/realtime?duplex=1 events ---
  if (type === 'response.output_audio.delta' || type === 'response.audio.delta') {
    const delta = typeof event.delta === 'string' ? event.delta : '';
    return delta ? { audioDelta: delta, audioFormat: 'pcm16', sampleRate: 24_000 } : {};
  }

  if (type === 'input_audio_buffer.speech_started' || type === 'response.cancelled') {
    return { bargeInReason: type };
  }

  if (type === 'response.function_call_arguments.delta') {
    const callId = String(event.call_id ?? 'default');
    const delta = typeof event.delta === 'string' ? event.delta : '';
    state.fnBuffers.set(callId, (state.fnBuffers.get(callId) ?? '') + delta);
    return {};
  }

  if (type === 'response.function_call_arguments.done') {
    const callId = String(event.call_id ?? 'default');
    const rawArgs =
      typeof event.arguments === 'string'
        ? event.arguments
        : (state.fnBuffers.get(callId) ?? '');
    state.fnBuffers.delete(callId);
    const parsed = parseDirectiveFromPayload(rawArgs, 'minicpm');
    if (parsed) {
      return {
        directive: parsed.directive,
        strippedForbidden: parsed.strippedForbidden,
        ackToolCallId: callId,
        ackProtocol: 'vllm-realtime',
      };
    }
    return { ackToolCallId: callId, ackProtocol: 'vllm-realtime' };
  }

  if (type === 'response.output_item.done') {
    const item = event.item as Record<string, unknown> | undefined;
    if (item?.type === 'function_call' && typeof item.arguments === 'string') {
      const parsed = parseDirectiveFromPayload(item.arguments, 'minicpm');
      if (parsed) {
        return {
          directive: parsed.directive,
          strippedForbidden: parsed.strippedForbidden,
          ackToolCallId: typeof item.call_id === 'string' ? item.call_id : undefined,
          ackProtocol: 'vllm-realtime',
        };
      }
    }
    return {};
  }

  if (
    type === 'response.output_text.delta' ||
    type === 'response.text.delta' ||
    type === 'response.audio_transcript.delta' ||
    type === 'response.output_audio_transcript.delta'
  ) {
    const delta = typeof event.delta === 'string' ? event.delta : '';
    if (!delta) return {};
    state.textBuffer += delta;
    if (state.textBuffer.includes('}')) {
      const parsed = parseDirectiveFromPayload(state.textBuffer, 'minicpm');
      if (parsed) {
        state.textBuffer = '';
        return {
          directive: parsed.directive,
          strippedForbidden: parsed.strippedForbidden,
        };
      }
    }
    const looksLikeJson = state.textBuffer.trimStart().startsWith('{');
    return looksLikeJson ? {} : { spokenDelta: delta };
  }

  if (type === 'response.done') {
    state.textBuffer = '';
    return { unitCommitted: typeof event.unit_index === 'number' ? event.unit_index : undefined };
  }

  if (type === 'error') {
    const errObj = event.error as Record<string, unknown> | undefined;
    const msg =
      typeof errObj?.message === 'string'
        ? errObj.message
        : JSON.stringify(event.error ?? event);
    return { errorText: msg };
  }

  if (type === 'session.created' || type === 'session.updated') {
    return { logText: type };
  }

  return {};
}

export interface ConnectOptions {
  url: string;
  modelName: string;
  systemPrompt?: string;
  fcDuplex?: boolean;
}

const ONE_SEC_16K = 16_000;

export class MiniCpmRealtimeClient {
  private ws: WebSocket | null = null;
  private parser = createParserState();
  private callbacks: MiniCpmClientCallbacks;
  private protocol: DuplexProtocolKind = 'llama-omni-backend';
  private fcDuplex = true;
  private sessionReady = false;
  private unitInFlight = false;
  private unitCounter = 0;
  private unitTimer: number | null = null;
  private nextUnitDueAt = 0;
  private micAccumulator: number[] = [];
  private seq = 0;

  constructor(callbacks: MiniCpmClientCallbacks) {
    this.callbacks = callbacks;
  }

  get connected(): boolean {
    return this.ws !== null && this.ws.readyState === WebSocket.OPEN;
  }

  get activeProtocol(): DuplexProtocolKind {
    return this.protocol;
  }

  connect(opts: ConnectOptions): void {
    this.disconnect();
    this.parser = createParserState();
    this.protocol = detectProtocolKind(opts.url);
    this.fcDuplex = opts.fcDuplex ?? true;
    this.sessionReady = false;
    this.unitInFlight = false;
    this.unitCounter = 0;
    this.micAccumulator = [];

    const prompt = opts.systemPrompt ?? MINICPM_DIRECTOR_SYSTEM_PROMPT;
    this.callbacks.onStateChange('connecting', opts.url);
    this.emitLog(
      'system',
      `Connecting (${this.protocol}${this.protocol === 'llama-omni-backend' ? (this.fcDuplex ? ', FC' : ', Plain') : ''}) -> ${opts.url}`,
    );

    let socket: WebSocket;
    try {
      socket = new WebSocket(opts.url);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      this.callbacks.onStateChange('error', msg);
      this.emitLog('error', `WebSocket open failed: ${msg}`);
      return;
    }

    this.ws = socket;

    socket.onopen = () => {
      if (this.ws !== socket) return;
      if (this.protocol === 'llama-omni-backend') {
        this.emitLog('system', 'Socket open — initializing llama-omni-server session (model context warm-up)…');
        if (this.fcDuplex) {
          this.sendJson({
            type: 'session.init',
            payload: {
              mode: 'full_duplex',
              fc_duplex: true,
              input_mode: 'audio',
              use_tts: true,
              generate_audio: true,
              system: {
                segments: [{ kind: 'text', text: prompt }],
                tools: [LLAMA_OMNI_PERFORMANCE_TOOL_SPEC],
              },
              config: {
                decoding_policy: 'constrained_decoding',
                decode_mode: 'sampling',
                // Keep non-spoken tool steps lean during active speech so each 1 s unit
                // stays under the 1000 ms real-time audio budget (zero speech stutter).
                non_spoken_budget_while_speaking: 10,
                non_spoken_budget_while_listening: 45,
              },
            },
          });
        } else {
          this.sendJson({
            type: 'session.init',
            payload: {
              mode: 'full_duplex',
              fc_duplex: false,
              use_tts: true,
              system_prompt: prompt,
            },
          });
        }
      } else {
        this.sessionReady = true;
        this.callbacks.onStateChange('connected', opts.url);
        this.emitLog('system', 'Connected — sending vLLM-Omni session.update');
        this.sendJson({
          type: 'session.update',
          session: {
            model: opts.modelName,
            modalities: ['text', 'audio'],
            instructions: prompt,
            input_audio_format: 'pcm16',
            output_audio_format: 'pcm16',
            turn_detection: {
              type: 'server_vad',
              interrupt_response: true,
            },
            tools: [MINICPM_PERFORMANCE_TOOL_SPEC],
            tool_choice: 'auto',
          },
        });
      }
    };

    socket.onmessage = (ev) => {
      if (this.ws !== socket || typeof ev.data !== 'string') return;
      let parsed: unknown;
      try {
        parsed = JSON.parse(ev.data);
      } catch {
        return;
      }
      if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return;
      const action = processRealtimeServerEvent(parsed as Record<string, unknown>, this.parser);

      if (action.sessionCreatedId) {
        this.sessionReady = true;
        this.callbacks.onStateChange('connected', opts.url);
        this.startLlamaOmniPacer();
      }
      if (action.sessionClosedReason) {
        this.stopLlamaOmniPacer();
      }
      if (action.unitMetrics) {
        this.callbacks.onUnitMetrics?.(action.unitMetrics);
      }
      if (action.unitCommitted !== undefined) {
        this.unitInFlight = false;
        if (this.protocol === 'llama-omni-backend' && this.sessionReady) {
          this.scheduleNextUnit();
        }
      }
      if (action.audioDelta) {
        this.callbacks.onAudioDelta(
          action.audioDelta,
          action.audioFormat ?? 'pcm16',
          action.sampleRate ?? 24_000,
        );
      }
      if (action.spokenDelta) {
        this.callbacks.onSpokenDelta(action.spokenDelta);
      }
      if (action.directive) {
        this.callbacks.onDirective(action.directive, Boolean(action.strippedForbidden));
        this.emitLog(
          'directive',
          JSON.stringify({
            emotion: action.directive.emotion,
            gesture: action.directive.gesture,
            gaze: action.directive.gaze,
            intensity: Number(action.directive.intensity.toFixed(2)),
            ...(action.directive.amplitude !== undefined
              ? { amplitude: Number(action.directive.amplitude.toFixed(2)) }
              : {}),
            ...(action.directive.tempo !== undefined
              ? { tempo: Number(action.directive.tempo.toFixed(2)) }
              : {}),
          }),
        );
      }
      if (action.ackToolCallId) {
        if (action.ackProtocol === 'llama-omni-backend') {
          this.sendJson({
            type: 'input.tool_result',
            tool_call_id: action.ackToolCallId,
            content: { status: 'ok', applied: true },
          });
        } else {
          this.sendJson({
            type: 'conversation.item.create',
            item: {
              type: 'function_call_output',
              call_id: action.ackToolCallId,
              output: '{"ok":true}',
            },
          });
        }
      }
      if (action.bargeInReason) {
        this.callbacks.onBargeIn(action.bargeInReason);
        this.emitLog('barge_in', `Duplex barge-in: ${action.bargeInReason}`);
      }
      if (action.errorText) {
        this.emitLog('error', action.errorText);
      } else if (action.logText) {
        this.emitLog('system', action.logText);
      }
    };

    socket.onerror = () => {
      if (this.ws !== socket) return;
      this.stopLlamaOmniPacer();
      this.callbacks.onStateChange('error', 'WebSocket transport error');
      this.emitLog('error', 'WebSocket error — verify llama-omni-server (:19095) or vLLM-Omni (:8099) is listening');
    };

    socket.onclose = (ev) => {
      if (this.ws !== socket) return;
      this.stopLlamaOmniPacer();
      this.ws = null;
      this.sessionReady = false;
      this.callbacks.onStateChange('disconnected', `closed (${ev.code})`);
      this.emitLog('system', `Disconnected (code ${ev.code})`);
    };
  }

  private startLlamaOmniPacer(): void {
    this.stopLlamaOmniPacer();
    this.nextUnitDueAt = Date.now();
    this.scheduleNextUnit();
  }

  private scheduleNextUnit(): void {
    if (!this.connected || !this.sessionReady || this.unitInFlight) return;
    if (this.unitTimer !== null) {
      window.clearTimeout(this.unitTimer);
      this.unitTimer = null;
    }
    const delayMs = Math.max(0, this.nextUnitDueAt - Date.now());
    this.unitTimer = window.setTimeout(() => {
      this.unitTimer = null;
      if (!this.connected || !this.sessionReady || this.unitInFlight) return;
      this.pushOneSecondAudioUnit();
    }, delayMs);
  }

  private stopLlamaOmniPacer(): void {
    if (this.unitTimer !== null) {
      window.clearTimeout(this.unitTimer);
      this.unitTimer = null;
    }
    this.unitInFlight = false;
  }

  private pushOneSecondAudioUnit(): void {
    if (this.unitTimer !== null) {
      window.clearTimeout(this.unitTimer);
      this.unitTimer = null;
    }
    const now = Date.now();
    this.nextUnitDueAt = now + 1000;
    const unit = new Float32Array(ONE_SEC_16K);
    if (this.micAccumulator.length > 0) {
      const take = Math.min(ONE_SEC_16K, this.micAccumulator.length);
      for (let i = 0; i < take; i++) {
        unit[i] = this.micAccumulator[i];
      }
      this.micAccumulator.splice(0, take);
    }
    const inputId = `unit_${this.unitCounter++}`;
    this.parser.unitSendTs.set(inputId, Date.now());
    this.unitInFlight = true;
    this.sendJson({
      type: 'input.append',
      input: {
        input_id: inputId,
        sample_rate: ONE_SEC_16K,
        audio: float32ToBase64(unit),
      },
    });
  }

  sendAudioChunk(base64Pcm16: string, float32Samples16k?: Float32Array): void {
    if (!this.connected || !this.sessionReady) return;
    if (this.protocol === 'llama-omni-backend') {
      if (float32Samples16k) {
        for (let i = 0; i < float32Samples16k.length; i++) {
          this.micAccumulator.push(float32Samples16k[i]);
        }
        // Keep at most 2 seconds buffered to prevent drift
        if (this.micAccumulator.length > ONE_SEC_16K * 2) {
          this.micAccumulator.splice(0, this.micAccumulator.length - ONE_SEC_16K);
        }
      }
      return;
    }
    this.sendJson({
      type: 'input_audio_buffer.append',
      audio: base64Pcm16,
    });
  }

  sendUserText(text: string): void {
    const clean = text.trim();
    if (!clean || !this.connected || !this.sessionReady) return;
    if (this.protocol === 'llama-omni-backend') {
      if (this.fcDuplex) {
        this.sendJson({
          type: 'input.standalone_event',
          event_id: `txt_${Date.now()}`,
          content: `[USER MESSAGE]: ${clean}`,
        });
        if (!this.unitInFlight) {
          this.pushOneSecondAudioUnit();
        }
      } else {
        const inputId = `txt_${this.unitCounter++}`;
        this.parser.unitSendTs.set(inputId, Date.now());
        this.unitInFlight = true;
        this.sendJson({
          type: 'input.append',
          input: {
            input_id: inputId,
            text: clean,
            audio: float32ToBase64(new Float32Array(ONE_SEC_16K)),
          },
        });
      }
      this.emitLog('system', `Sent event: ${clean}`);
      return;
    }
    this.sendJson({
      type: 'conversation.item.create',
      item: {
        type: 'message',
        role: 'user',
        content: [{ type: 'input_text', text: clean }],
      },
    });
    this.sendJson({ type: 'response.create' });
    this.emitLog('system', `Sent prompt: ${clean}`);
  }

  sendBargeInCancel(): void {
    if (!this.connected) return;
    if (this.protocol === 'llama-omni-backend') {
      if (this.fcDuplex) {
        this.sendJson({
          type: 'input.standalone_event',
          event_id: `barge_${Date.now()}`,
          content: '[USER INTERRUPTED — stop speaking immediately and listen]',
        });
      }
      this.emitLog('barge_in', 'Sent FC barge-in interrupt event');
      return;
    }
    this.sendJson({ type: 'response.cancel' });
    this.emitLog('barge_in', 'Sent response.cancel');
  }

  disconnect(): void {
    this.stopLlamaOmniPacer();
    if (this.ws) {
      const s = this.ws;
      this.ws = null;
      if (this.protocol === 'llama-omni-backend' && s.readyState === WebSocket.OPEN) {
        try {
          s.send(JSON.stringify({ type: 'session.close' }));
        } catch {
          // ignore
        }
      }
      s.close();
    }
    this.sessionReady = false;
    this.callbacks.onStateChange('disconnected');
  }

  private sendJson(payload: Record<string, unknown>): void {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) return;
    this.ws.send(JSON.stringify(payload));
  }

  private emitLog(kind: RealtimeLogEntry['kind'], text: string): void {
    this.seq += 1;
    this.callbacks.onLog({
      id: `rt-${this.seq}`,
      ts: Date.now(),
      kind,
      text,
    });
  }
}
