import { useEffect, useState, type ReactNode } from 'react';
import {
  Bot,
  ChevronDown,
  ChevronRight,
  FileEdit,
  FileText,
  Globe,
  Lightbulb,
  Monitor,
  Plug,
  Save,
  Search,
  Terminal,
  User,
  Users,
  Wrench,
} from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { ProgressRing } from '@ride/ui';
import { mediaAssetUrl, type ThinkingChatPart, type ToolChatPart } from '@ride/sdk';
import { MarkdownBody } from './MarkdownBody';

export type ActivityItem =
  | { kind: 'thinking'; blockIndex: number; part: ThinkingChatPart['Thinking'] }
  | { kind: 'tool'; part: ToolChatPart['Tool'] };

export interface ToolActivityGroupProps {
  rowId: string;
  agentId: string | null;
  items: ActivityItem[];
  openState: Record<string, boolean>;
  onToggle: (key: string) => void;
  onPreviewImage?: (src: string, alt?: string) => void;
}

export function formatElapsedMs(ms: number): string {
  if (ms < 1000) return `${Math.max(1, Math.round(ms))}ms`;
  const secs = ms / 1000;
  if (secs < 60) return `${secs.toFixed(1)}s`;
  const mins = Math.floor(secs / 60);
  const rem = Math.round(secs % 60);
  return `${mins}m ${rem}s`;
}

function ElapsedClock({
  startedAt,
  endedAt,
  running,
  fixedMs,
}: {
  startedAt?: string | null;
  endedAt?: string | null;
  running: boolean;
  fixedMs?: number | null;
}) {
  const [, setTick] = useState(0);

  useEffect(() => {
    if (!running || !startedAt) return;
    const timer = setInterval(() => setTick((t) => t + 1), 100);
    return () => clearInterval(timer);
  }, [running, startedAt]);

  let ms = fixedMs ?? null;
  if (ms === null && startedAt) {
    const startMs = Date.parse(startedAt);
    const endMs = endedAt ? Date.parse(endedAt) : Date.now();
    if (!Number.isNaN(startMs) && !Number.isNaN(endMs) && endMs > startMs) {
      ms = endMs - startMs;
    }
  }
  if (ms === null || ms <= 0) return null;

  return (
    <span
      style={{
        fontSize: '11.5px',
        color: 'var(--md-sys-color-on-surface-variant)',
        fontVariantNumeric: 'tabular-nums',
        flexShrink: 0,
      }}
    >
      {formatElapsedMs(ms)}
    </span>
  );
}

function toolMeta(
  verb: string | null | undefined,
  running: boolean,
  t: (k: string) => string,
): { label: string | null; icon: ReactNode } {
  switch (verb) {
    case 'run':
      return {
        label: running ? t('toolCommandRunning') : t('toolCommand'),
        icon: <Terminal size={14} />,
      };
    case 'read':
      return {
        label: running ? t('toolFileReading') : t('toolReadFile'),
        icon: <FileText size={14} />,
      };
    case 'write':
      return {
        label: running ? t('toolFileWriting') : t('toolWriteFile'),
        icon: <Save size={14} />,
      };
    case 'edit':
      return {
        label: running ? t('toolFileEditing') : t('toolEditFile'),
        icon: <FileEdit size={14} />,
      };
    case 'search':
      return {
        label: running ? t('toolFilesSearching') : t('toolSearchFiles'),
        icon: <Search size={14} />,
      };
    case 'web-search':
      return {
        label: running ? t('toolWebSearching') : t('toolWebSearch'),
        icon: <Globe size={14} />,
      };
    case 'fetch':
      return {
        label: running ? t('toolWebReading') : t('toolReadWeb'),
        icon: <Globe size={14} />,
      };
    case 'delegate':
      return {
        label: running ? t('toolAgentDelegating') : t('toolAgent'),
        icon: <Bot size={14} />,
      };
    case 'list-agents':
      return {
        label: running ? t('toolAgentsListing') : t('toolAgentsListed'),
        icon: <Users size={14} />,
      };
    case 'machines':
      return {
        label: running ? t('toolMachinesListing') : t('toolMachinesList'),
        icon: <Monitor size={14} />,
      };
    case 'persona-update':
      return {
        label: running ? t('toolPersonaUpdating') : t('toolPersonaUpdated'),
        icon: <User size={14} />,
      };
    case 'persona-read':
      return {
        label: running ? t('toolPersonaReading') : t('toolPersonaRead'),
        icon: <User size={14} />,
      };
    case 'sources-set':
      return {
        label: running ? t('toolSourcesUpdating') : t('toolSourcesUpdated'),
        icon: <Plug size={14} />,
      };
    case 'sources-remove':
      return {
        label: running ? t('toolSourcesRemoving') : t('toolSourcesRemoved'),
        icon: <Plug size={14} />,
      };
    case 'sources-read':
      return {
        label: running ? t('toolSourcesReading') : t('toolSourcesRead'),
        icon: <Plug size={14} />,
      };
    default:
      return { label: null, icon: <Wrench size={14} /> };
  }
}

function tailLines(text: string): string {
  const lines = text.trimEnd().split('\n');
  return lines.length <= 3 ? lines.join('\n') : lines.slice(-3).join('\n');
}

export function ToolActivityGroup({
  rowId,
  agentId,
  items,
  openState,
  onToggle,
  onPreviewImage,
}: ToolActivityGroupProps) {
  const { t } = useTranslation();

  return (
    <div
      data-testid="activity-group"
      style={{
        background: 'var(--md-sys-color-surface-container)',
        borderRadius: '12px',
        overflow: 'hidden',
      }}
    >
      {items.map((item, idx) => {
        const dividerStyle =
          idx > 0
            ? { borderTop: '1px solid var(--md-sys-color-outline-variant)' }
            : undefined;

        if (item.kind === 'thinking') {
          const key = `${rowId}:thinking:${item.blockIndex}`;
          const open = Boolean(openState[key]);
          return (
            <div key={key} style={dividerStyle}>
              <button
                type="button"
                aria-expanded={open}
                onClick={() => onToggle(key)}
                className="m3-interactive"
                style={{
                  width: '100%',
                  display: 'flex',
                  alignItems: 'center',
                  gap: '8px',
                  padding: '10px 14px',
                  background: 'transparent',
                  border: 0,
                  cursor: 'pointer',
                  color: 'var(--md-sys-color-on-surface)',
                  textAlign: 'left',
                  fontSize: '12.5px',
                  fontWeight: 600,
                }}
              >
                {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
                <Lightbulb size={14} style={{ color: 'var(--md-sys-color-on-surface-variant)' }} />
                <span>{t('thinking')}</span>
                <span style={{ flex: 1 }} />
                <ElapsedClock
                  startedAt={item.part.started_at}
                  endedAt={item.part.ended_at}
                  running={!item.part.ended}
                />
              </button>
              {open && (
                <div style={{ padding: '0 14px 12px 36px' }}>
                  <MarkdownBody
                    text={item.part.text}
                    streaming={!item.part.ended}
                    agentId={agentId}
                    muted
                    onPreviewImage={onPreviewImage}
                  />
                </div>
              )}
            </div>
          );
        }

        const tool = item.part;
        const key = `${rowId}:tool:${tool.call_id}`;
        const open = Boolean(openState[key]);
        const running = tool.status === 'Running';
        const failed = tool.status === 'Failed' || tool.status === 'TimedOut';
        const unfinished = tool.status === 'Unfinished';
        const { label, icon } = toolMeta(tool.verb, running, t);
        const shownLabel = failed ? t('toolFailed') : (label ?? tool.name);
        const line =
          tool.summary && tool.location
            ? t('toolTargetInLocation', { target: tool.summary, location: tool.location })
            : (tool.summary ?? tool.location ?? '');
        const printedTail = !open && running && tool.output ? tailLines(tool.output) : '';

        return (
          <div key={key} style={dividerStyle}>
            <button
              type="button"
              aria-expanded={open}
              onClick={() => onToggle(key)}
              className="m3-interactive"
              style={{
                width: '100%',
                display: 'flex',
                alignItems: 'center',
                gap: '8px',
                padding: '10px 14px',
                background: 'transparent',
                border: 0,
                cursor: 'pointer',
                color: failed
                  ? 'var(--md-sys-color-error)'
                  : 'var(--md-sys-color-on-surface)',
                textAlign: 'left',
                fontSize: '12.5px',
              }}
            >
              {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
              <span
                style={{
                  display: 'inline-flex',
                  color: failed
                    ? 'var(--md-sys-color-error)'
                    : 'var(--md-sys-color-on-surface-variant)',
                }}
              >
                {running ? <ProgressRing size={14} /> : icon}
              </span>
              <span style={{ fontWeight: 600, flexShrink: 0 }}>{shownLabel}</span>
              {line && (
                <span
                  style={{
                    flex: 1,
                    minWidth: 0,
                    overflow: 'hidden',
                    textOverflow: 'ellipsis',
                    whiteSpace: 'nowrap',
                    color: 'var(--md-sys-color-on-surface-variant)',
                    fontFamily:
                      tool.display_style === 'Prose'
                        ? 'inherit'
                        : 'var(--md-sys-typescale-mono-font)',
                    fontSize: tool.display_style === 'Prose' ? '12.5px' : '11.5px',
                  }}
                >
                  {line}
                </span>
              )}
              {!line && <span style={{ flex: 1 }} />}
              {tool.media.length > 0 && (
                <span style={{ fontSize: '11px', color: 'var(--md-sys-color-on-surface-variant)' }}>
                  {t('toolReferenceImages', { count: tool.media.length })}
                </span>
              )}
              <ElapsedClock
                startedAt={tool.started_at}
                running={running}
                fixedMs={tool.elapsed_ms}
              />
              {unfinished && (
                <span style={{ fontSize: '11px', color: 'var(--md-sys-color-on-surface-variant)' }}>
                  {t('toolUnfinished')}
                </span>
              )}
            </button>

            {printedTail && (
              <pre
                style={{
                  margin: '0 14px 10px 36px',
                  fontFamily: 'var(--md-sys-typescale-mono-font)',
                  fontSize: '11px',
                  color: 'var(--md-sys-color-on-surface-variant)',
                  whiteSpace: 'pre-wrap',
                  wordBreak: 'break-word',
                }}
              >
                {printedTail}
              </pre>
            )}

            {open && (
              <div
                style={{
                  padding: '0 14px 12px 36px',
                  display: 'flex',
                  flexDirection: 'column',
                  gap: '8px',
                }}
              >
                {tool.arguments && (
                  <DetailBlock label={t('toolArguments')} text={tool.arguments} />
                )}
                {tool.media.length > 0 && (
                  <div style={{ display: 'flex', flexWrap: 'wrap', gap: '8px' }}>
                    {tool.media.map((handle, mIdx) => {
                      const src = agentId ? mediaAssetUrl(agentId, handle) : handle;
                      return (
                        <img
                          key={`${handle}-${mIdx}`}
                          src={src}
                          alt={handle}
                          onClick={() => onPreviewImage?.(src, handle)}
                          style={{
                            width: '72px',
                            height: '72px',
                            borderRadius: '8px',
                            objectFit: 'cover',
                            cursor: onPreviewImage ? 'zoom-in' : 'default',
                          }}
                        />
                      );
                    })}
                  </div>
                )}
                {tool.output && <DetailBlock label={t('toolOutput')} text={tool.output} />}
                {tool.stderr && <DetailBlock label={t('toolStderr')} text={tool.stderr} error />}
                {(tool.status === 'TimedOut' || tool.exit_code != null) && (
                  <div
                    style={{
                      fontSize: '11px',
                      color:
                        tool.exit_code != null && tool.exit_code !== 0
                          ? 'var(--md-sys-color-error)'
                          : 'var(--md-sys-color-on-surface-variant)',
                    }}
                  >
                    {tool.status === 'TimedOut'
                      ? t('toolTimedOut')
                      : t('toolExitCode', { code: tool.exit_code })}
                  </div>
                )}
              </div>
            )}
          </div>
        );
      })}
    </div>
  );
}

function DetailBlock({ label, text, error = false }: { label: string; text: string; error?: boolean }) {
  return (
    <div>
      <div
        style={{
          fontSize: '11px',
          color: 'var(--md-sys-color-on-surface-variant)',
          marginBottom: '4px',
        }}
      >
        {label}
      </div>
      <pre
        style={{
          margin: 0,
          padding: '8px 10px',
          borderRadius: '8px',
          background: 'var(--md-sys-color-surface-container-low)',
          color: error ? 'var(--md-sys-color-error)' : 'var(--md-sys-color-on-surface)',
          fontFamily: 'var(--md-sys-typescale-mono-font)',
          fontSize: '12px',
          lineHeight: 1.45,
          overflowX: 'auto',
          whiteSpace: 'pre-wrap',
          wordBreak: 'break-word',
          userSelect: 'text',
        }}
      >
        {text.trimEnd()}
      </pre>
    </div>
  );
}
