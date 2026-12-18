import { useEffect, useState, type ReactNode } from 'react';
import {
  Bot,
  ChevronDown,
  ChevronRight,
  FileEdit,
  FileText,
  Globe,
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
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
  ProgressRing,
  cn,
} from '@ride/ui';
import { mediaAssetUrl } from '@ride/sdk';
import type { ToolChatPart } from '../shared/types';

export interface ToolActivityGroupProps {
  rowId: string;
  agentId: string | null;
  items: ToolChatPart['Tool'][];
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

export function ElapsedClock({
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
    const endMs = endedAt ? Date.parse(endedAt) : running ? Date.now() : Number.NaN;
    if (!Number.isNaN(startMs) && !Number.isNaN(endMs) && endMs >= startMs) {
      ms = endMs - startMs;
    }
  }
  if (ms === null || ms < 0 || (running && ms === 0)) return null;

  return (
    <span className="shrink-0 text-[11.5px] text-muted-foreground tabular-nums">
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
      className="flex flex-col gap-0.5 py-0.5"
    >
      {items.map((tool) => {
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
        const chevronClass = running
          ? 'text-primary/80'
          : failed
            ? 'text-destructive/80'
            : 'text-muted-foreground/80';

        return (
          <Collapsible
            key={key}
            open={open}
            onOpenChange={() => onToggle(key)}
          >
            <CollapsibleTrigger
              className={cn(
                'flex w-full items-center gap-1.5 bg-transparent py-0.5 text-left text-[12.5px] transition-colors cursor-pointer outline-none select-none',
                failed
                  ? 'text-destructive hover:text-destructive'
                  : 'text-muted-foreground hover:text-foreground',
              )}
            >
              {open ? (
                <ChevronDown size={14} className={chevronClass} />
              ) : (
                <ChevronRight size={14} className={chevronClass} />
              )}
              <span
                className={cn(
                  'inline-flex shrink-0',
                  failed
                    ? 'text-destructive'
                    : running
                      ? 'text-primary'
                      : 'text-muted-foreground/80',
                )}
              >
                {running ? <ProgressRing size={13} /> : icon}
              </span>
              <span className="shrink-0 font-medium">{shownLabel}</span>
              {line && (
                <span
                  className={cn(
                    'min-w-0 flex-1 truncate text-muted-foreground/85',
                    tool.display_style === 'Prose'
                      ? 'text-[12px]'
                      : 'font-mono text-[11.5px]',
                  )}
                >
                  {line}
                </span>
              )}
              {!line && <span className="flex-1" />}
              {tool.media.length > 0 && (
                <span className="text-[11px] text-muted-foreground/80">
                  {t('toolReferenceImages', { count: tool.media.length })}
                </span>
              )}
              <ElapsedClock
                startedAt={tool.started_at}
                running={running}
                fixedMs={tool.elapsed_ms}
              />
              {unfinished && (
                <span className="text-[11px] text-muted-foreground/80">{t('toolUnfinished')}</span>
              )}
            </CollapsibleTrigger>

            {printedTail && (
              <pre className="mt-0.5 pl-5 font-mono text-[11.5px] leading-relaxed whitespace-pre-wrap break-words text-muted-foreground/80">
                {printedTail}
              </pre>
            )}

            <CollapsibleContent>
              <div className="mt-1 mb-1.5 flex flex-col gap-2 pl-5">
                {tool.arguments && (
                  <DetailBlock label={t('toolArguments')} text={tool.arguments} />
                )}
                {tool.media.length > 0 && (
                  <div className="flex flex-wrap gap-2">
                    {tool.media.map((handle, mIdx) => {
                      const src = agentId ? mediaAssetUrl(agentId, handle) : handle;
                      return (
                        <img
                          key={`${handle}-${mIdx}`}
                          src={src}
                          alt={handle}
                          onClick={() => onPreviewImage?.(src, handle)}
                          className={cn(
                            'size-18 rounded-lg object-cover',
                            onPreviewImage ? 'cursor-zoom-in' : 'cursor-default',
                          )}
                        />
                      );
                    })}
                  </div>
                )}
                {tool.output && <DetailBlock label={t('toolOutput')} text={tool.output} />}
                {tool.stderr && <DetailBlock label={t('toolStderr')} text={tool.stderr} error />}
                {(tool.status === 'TimedOut' || tool.exit_code != null) && (
                  <div
                    className={cn(
                      'text-[11px]',
                      tool.exit_code != null && tool.exit_code !== 0
                        ? 'text-destructive'
                        : 'text-muted-foreground',
                    )}
                  >
                    {tool.status === 'TimedOut'
                      ? t('toolTimedOut')
                      : t('toolExitCode', { code: tool.exit_code })}
                  </div>
                )}
              </div>
            </CollapsibleContent>
          </Collapsible>
        );
      })}
    </div>
  );
}

function DetailBlock({
  label,
  text,
  error = false,
}: {
  label: string;
  text: string;
  error?: boolean;
}) {
  return (
    <div>
      <div className="mb-1 text-[11px] text-muted-foreground/80">{label}</div>
      <pre
        className={cn(
          'm-0 overflow-x-auto border-l-2 border-glass-lead-line-subtle pl-3 font-mono text-xs leading-relaxed whitespace-pre-wrap break-words select-text',
          error ? 'text-destructive' : 'text-muted-foreground',
        )}
      >
        {text.trimEnd()}
      </pre>
    </div>
  );
}
