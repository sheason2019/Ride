import { useState } from 'react';
import {
  Mic,
  MicOff,
  Plug,
  Radio,
  Send,
  ShieldAlert,
  Unplug,
} from 'lucide-react';
import {
  Badge,
  Button,
  GlassSection,
  GlassSectionEmpty,
  GlassSectionHeader,
  Switch,
  TextField,
  Textarea,
} from '@ride/ui';
import {
  MINICPM_DIRECTOR_SYSTEM_PROMPT,
  type AvatarSettings,
} from '../protocol/schema';
import {
  detectProtocolKind,
  type RealtimeConnState,
  type RealtimeLogEntry,
  type UnitMetrics,
} from '../realtime/minicpmClient';

const QUICK_REAL_PROMPTS = [
  '你好！请热情地向我挥手打个招呼，并做个手势介绍一下你自己',
  '请停下来认真思考一下为什么天空是蓝色的，语气慢一点温柔一点',
  '太棒了！请兴奋地庆祝一下并点头表示赞同',
] as const;

export interface DuplexPanelProps {
  settings: AvatarSettings;
  connState: RealtimeConnState;
  sseConnected: boolean;
  micActive: boolean;
  fcDuplex: boolean;
  lastUnitMetrics: UnitMetrics | null;
  spokenCaption: string;
  logs: readonly RealtimeLogEntry[];
  onUpdateSettings: (patch: Partial<AvatarSettings>) => void;
  onToggleFcDuplex: (enabled: boolean) => void;
  onConnect: (systemPrompt: string) => void;
  onDisconnect: () => void;
  onToggleMic: () => void;
  onBargeIn: () => void;
  onSendText: (text: string) => void;
}

export function DuplexPanel({
  settings,
  connState,
  sseConnected,
  micActive,
  fcDuplex,
  lastUnitMetrics,
  spokenCaption,
  logs,
  onUpdateSettings,
  onToggleFcDuplex,
  onConnect,
  onDisconnect,
  onToggleMic,
  onBargeIn,
  onSendText,
}: DuplexPanelProps) {
  const [promptInput, setPromptInput] = useState('');
  const [systemPrompt, setSystemPrompt] = useState(MINICPM_DIRECTOR_SYSTEM_PROMPT);
  const [showPrompt, setShowPrompt] = useState(false);

  const isConnected = connState === 'connected';
  const protoKind = detectProtocolKind(settings.wsUrl);

  const handleSend = () => {
    const trimmed = promptInput.trim();
    if (!trimmed) return;
    onSendText(trimmed);
    setPromptInput('');
  };

  return (
    <div className="flex flex-col gap-4">
      <GlassSection variant="card">
        <GlassSectionHeader
          title="MiniCPM-o 5.5 真实模型连接"
          description="直连本机 llama-omni-server 或远端 vLLM-Omni，全链路真实语音与受限工具调用"
          badge={
            <Badge
              variant={
                isConnected
                  ? 'success'
                  : connState === 'error'
                    ? 'destructive'
                    : 'secondary'
              }
            >
              {connState}
            </Badge>
          }
          actions={
            isConnected ? (
              <Button variant="tonal" size="sm" onClick={onDisconnect}>
                <Unplug size={14} />
                断开
              </Button>
            ) : (
              <Button variant="cobalt" size="sm" onClick={() => onConnect(systemPrompt)}>
                <Plug size={14} />
                连接模型
              </Button>
            )
          }
        />

        <div className="flex flex-col gap-3 px-4 py-3">
          <div className="flex flex-wrap items-center gap-1.5">
            <Button
              variant={protoKind === 'llama-omni-backend' ? 'cobalt' : 'tonal'}
              size="xs"
              onClick={() => onUpdateSettings({ wsUrl: 'ws://127.0.0.1:19095/backend' })}
            >
              本机 llama-omni (:19095/backend)
            </Button>
            <Button
              variant={protoKind === 'vllm-realtime' ? 'cobalt' : 'tonal'}
              size="xs"
              onClick={() =>
                onUpdateSettings({ wsUrl: 'ws://127.0.0.1:8099/v1/realtime?duplex=1' })
              }
            >
              远端 vLLM-Omni (:8099/v1/realtime)
            </Button>
          </div>

          <label className="flex flex-col gap-1">
            <span className="flex items-center justify-between text-xs text-muted-foreground">
              <span>WebSocket Endpoint</span>
              <span className="font-mono text-[10px]">
                {protoKind}
                {lastUnitMetrics
                  ? ` · unit #${lastUnitMetrics.unitIndex} (${lastUnitMetrics.latencyMs} ms)`
                  : ''}
              </span>
            </span>
            <TextField
              value={settings.wsUrl}
              onChange={(e) => onUpdateSettings({ wsUrl: e.target.value })}
              placeholder="ws://127.0.0.1:19095/backend"
              className="font-mono text-xs"
            />
          </label>

          {protoKind === 'llama-omni-backend' ? (
            <div className="flex items-center justify-between gap-2 py-0.5">
              <div>
                <div className="text-xs font-medium text-foreground">
                  OmniAgent-Flow FC 工具模式
                </div>
                <div className="text-[11px] text-muted-foreground">
                  通过受限解码在非口语槽位静默调用 set_avatar_performance
                </div>
              </div>
              <Switch checked={fcDuplex} onCheckedChange={onToggleFcDuplex} />
            </div>
          ) : (
            <label className="flex flex-col gap-1">
              <span className="text-xs text-muted-foreground">Model ID</span>
              <TextField
                value={settings.modelName}
                onChange={(e) => onUpdateSettings({ modelName: e.target.value })}
                placeholder="openbmb/MiniCPM-o-5_5"
                className="font-mono text-xs"
              />
            </label>
          )}

          <div className="flex flex-wrap items-center gap-2">
            <Button
              variant={micActive ? 'destructive' : 'tonal'}
              size="sm"
              disabled={!isConnected}
              onClick={onToggleMic}
            >
              {micActive ? <MicOff size={14} /> : <Mic size={14} />}
              {micActive ? '关闭麦克风' : '开启麦克风 (16 kHz)'}
            </Button>
            <Button variant="tonal" size="sm" disabled={!isConnected} onClick={onBargeIn}>
              <ShieldAlert size={14} />
              发送打断 (Barge-In)
            </Button>
            <Button variant="ghost" size="sm" onClick={() => setShowPrompt((v) => !v)}>
              {showPrompt ? '收起导演 Prompt' : '编辑导演 Prompt'}
            </Button>
          </div>

          {showPrompt ? (
            <Textarea
              rows={6}
              value={systemPrompt}
              onChange={(e) => setSystemPrompt(e.target.value)}
              className="font-mono text-xs"
            />
          ) : null}

          <div className="flex items-center gap-2">
            <TextField
              value={promptInput}
              onChange={(e) => setPromptInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') handleSend();
              }}
              placeholder={
                isConnected
                  ? '输入文字发送给真实 MiniCPM-o 5.5（Enter 发送）…'
                  : '先点击上方「连接模型」，即可打字或语音对话'
              }
              disabled={!isConnected}
              className="flex-1 text-xs"
            />
            <Button variant="cobalt" size="sm" disabled={!isConnected} onClick={handleSend}>
              <Send size={14} />
            </Button>
          </div>

          <div className="flex flex-wrap gap-1.5">
            {QUICK_REAL_PROMPTS.map((sample) => (
              <Button
                key={sample}
                variant="tonal"
                size="xs"
                disabled={!isConnected}
                className="max-w-full truncate text-[11px]"
                onClick={() => onSendText(sample)}
                title={sample}
              >
                <span className="truncate">{sample}</span>
              </Button>
            ))}
          </div>
        </div>
      </GlassSection>

      <GlassSection variant="card">
        <GlassSectionHeader
          title="模型实时输出与表演指令流"
          description="展示 MiniCPM-o 5.5 真实口语字幕与静默工具调用 JSON（及 Ride Agent SSE 推送）"
          badge={
            <Badge variant={sseConnected ? 'success' : 'secondary'}>
              <Radio size={12} className="mr-1" />
              {sseConnected ? 'Ride SSE 已连接' : '直连模式'}
            </Badge>
          }
        />
        {spokenCaption ? (
          <div className="px-4 py-2.5 text-xs text-foreground">
            <span className="mr-2 font-mono text-primary">SPOKEN</span>
            {spokenCaption}
          </div>
        ) : null}
        {logs.length === 0 ? (
          <GlassSectionEmpty>
            尚未连接模型。点击上方「连接模型」后打字或开麦即可查看实时输出。
          </GlassSectionEmpty>
        ) : (
          <div className="max-h-72 overflow-y-auto overscroll-contain px-4 py-2 font-mono text-[11px] leading-relaxed">
            {logs.map((entry) => (
              <div key={entry.id} className="flex gap-2 py-0.5 text-muted-foreground">
                <span className="shrink-0 uppercase text-primary">{entry.kind}</span>
                <span className="min-w-0 break-all text-foreground">{entry.text}</span>
              </div>
            ))}
          </div>
        )}
      </GlassSection>
    </div>
  );
}
