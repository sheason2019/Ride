import type { ReactNode } from 'react';
import {
  Bot,
  Check,
  ChevronRight,
  Clock,
  Code,
  Database,
  FileEdit,
  FileText,
  Folder,
  GitBranch,
  Globe,
  History,
  MessageSquare,
  Monitor,
  Package,
  Plug,
  Save,
  Search,
  Settings,
  Sparkles,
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
import { ResolvedMediaImg } from '../shared/useMediaUrl';
import { resolveI18nLabel, type BadgeTone, type ToolChatPart } from '../shared/types';
import { SlotBadges } from './SlotBadges';

export const ACTIVITY_TRIGGER_CLASS =
  'flex items-center gap-1.5 bg-transparent py-1 text-left text-[12.5px] leading-5 transition-colors cursor-pointer outline-none select-none';

export interface ToolActivityGroupProps {
  rowId: string;
  agentId: string | null;
  items: ToolChatPart['Tool'][];
  openState: Record<string, boolean>;
  onToggle: (key: string) => void;
  onPreviewImage?: (src: string, alt?: string) => void;
}

function renderToolIcon(icon?: string | null): ReactNode {
  switch (icon) {
    case 'terminal':
      return <Terminal size={14} />;
    case 'file-text':
      return <FileText size={14} />;
    case 'save':
      return <Save size={14} />;
    case 'file-edit':
      return <FileEdit size={14} />;
    case 'search':
      return <Search size={14} />;
    case 'globe':
      return <Globe size={14} />;
    case 'bot':
      return <Bot size={14} />;
    case 'users':
      return <Users size={14} />;
    case 'monitor':
      return <Monitor size={14} />;
    case 'user':
      return <User size={14} />;
    case 'plug':
      return <Plug size={14} />;
    case 'package':
      return <Package size={14} />;
    case 'git-branch':
      return <GitBranch size={14} />;
    case 'history':
      return <History size={14} />;
    case 'message-square':
      return <MessageSquare size={14} />;
    case 'code':
      return <Code size={14} />;
    case 'database':
      return <Database size={14} />;
    case 'folder':
      return <Folder size={14} />;
    case 'sparkles':
      return <Sparkles size={14} />;
    case 'clock':
      return <Clock size={14} />;
    case 'settings':
      return <Settings size={14} />;
    case 'check':
      return <Check size={14} />;
    case 'wrench':
      return <Wrench size={14} />;
    default: {
      if (icon) {
        const chars = Array.from(icon.trim());
        if (chars.length >= 1 && chars.length <= 2 && /[^\x00-\x7F]/.test(icon)) {
          return <span className="text-[12px] leading-none">{icon.trim()}</span>;
        }
      }
      return <Wrench size={14} />;
    }
  }
}

function tailLines(text: string): string {
  const lines = text.trimEnd().split('\n');
  return lines.length <= 3 ? lines.join('\n') : lines.slice(-3).join('\n');
}

function sectionToneError(tone: BadgeTone): boolean {
  return tone === 'Error';
}

export function ToolActivityGroup({
  rowId,
  agentId,
  items,
  openState,
  onToggle,
  onPreviewImage,
}: ToolActivityGroupProps) {
  const { t, i18n } = useTranslation();

  return (
    <div data-testid="activity-group" className="flex flex-col gap-2.5">
      {items.map((tool) => {
        const key = `${rowId}:tool:${tool.call_id}`;
        const open = Boolean(openState[key]);
        const running = tool.status === 'Running';
        const failed = tool.status === 'Failed' || tool.status === 'TimedOut';
        const unfinished = tool.status === 'Unfinished';
        const icon = renderToolIcon(tool.icon);
        const label = running
          ? tool.running_label
            ? resolveI18nLabel(tool.running_label, tool.running_label_i18n, i18n.language)
            : tool.label
              ? resolveI18nLabel(tool.label, tool.label_i18n, i18n.language)
              : null
          : tool.label
            ? resolveI18nLabel(tool.label, tool.label_i18n, i18n.language)
            : null;
        const shownLabel = failed ? t('toolFailed') : (label ?? tool.name);
        const line =
          tool.summary && tool.location
            ? t('toolTargetInLocation', { target: tool.summary, location: tool.location })
            : (tool.summary ?? tool.location ?? '');
        const tailText = running && tool.preview ? tailLines(tool.preview) : '';
        const chevronClass = running
          ? 'text-primary/80'
          : failed
            ? 'text-destructive/80'
            : 'text-muted-foreground/80';

        return (
          <Collapsible key={key} open={open} onOpenChange={() => onToggle(key)}>
            <CollapsibleTrigger
              className={cn(
                ACTIVITY_TRIGGER_CLASS,
                'w-full',
                failed
                  ? 'text-destructive hover:text-destructive'
                  : 'text-muted-foreground hover:text-foreground',
              )}
            >
              <ChevronRight
                size={14}
                aria-hidden="true"
                className={cn(
                  'shrink-0 transition-transform duration-200 ease-[var(--ease-out-quint)] motion-reduce:transition-none',
                  open && 'rotate-90',
                  chevronClass,
                )}
              />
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
              <SlotBadges badges={tool.badges} />
              {unfinished && (
                <span className="text-[11px] text-muted-foreground/80">{t('toolUnfinished')}</span>
              )}
            </CollapsibleTrigger>

            {tailText && (
              <CollapsibleContent open={!open}>
                <pre className="pt-0.5 pl-5 font-mono text-[11.5px] leading-relaxed whitespace-pre-wrap break-words text-muted-foreground/80">
                  {tailText}
                </pre>
              </CollapsibleContent>
            )}

            <CollapsibleContent>
              <div className="flex flex-col gap-2 pt-1 pb-1.5 pl-5">
                {tool.arguments && (
                  <DetailBlock label={t('toolArguments')} text={tool.arguments} />
                )}
                {tool.media.length > 0 && (
                  <div className="flex flex-wrap gap-2">
                    {tool.media.map((handle, mIdx) => (
                      <ResolvedMediaImg
                        key={`${handle}-${mIdx}`}
                        scope={agentId}
                        handle={handle}
                        alt={handle}
                        onClickResolved={
                          onPreviewImage ? (src) => onPreviewImage(src, handle) : undefined
                        }
                        className={cn(
                          'size-18 rounded-lg object-cover',
                          onPreviewImage ? 'cursor-zoom-in' : 'cursor-default',
                        )}
                      />
                    ))}
                  </div>
                )}
                {(tool.sections ?? []).map((sec, sIdx) => (
                  <DetailBlock
                    key={`${sec.label}-${sIdx}`}
                    label={sec.label}
                    text={sec.text}
                    error={sectionToneError(sec.tone)}
                  />
                ))}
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
