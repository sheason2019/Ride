import { Fragment } from 'react';
import { FileText } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { mediaAssetUrl } from '@ride/sdk';
import type { ChatPart, PromptView } from '../../state/legacyTypes';
import { cn } from '@ride/ui';
import { MarkdownBody } from './MarkdownBody';
import { ToolActivityGroup, type ActivityItem } from './ToolActivityGroup';

export interface ChatRowProps {
  row: PromptView;
  agentId: string | null;
  openState: Record<string, boolean>;
  onToggleActivity: (key: string) => void;
  findQuery?: string;
  isActiveMatch?: boolean;
  onPreviewImage?: (src: string, alt?: string) => void;
}

type RenderSegment =
  | { kind: 'activity'; items: ActivityItem[] }
  | { kind: 'part'; index: number; part: ChatPart };

export function groupRowParts(parts: ChatPart[]): RenderSegment[] {
  const segments: RenderSegment[] = [];
  let activityBuffer: ActivityItem[] = [];
  let thinkingIdx = 0;

  const flush = () => {
    if (activityBuffer.length > 0) {
      segments.push({ kind: 'activity', items: activityBuffer });
      activityBuffer = [];
    }
  };

  parts.forEach((part, index) => {
    if ('Thinking' in part) {
      activityBuffer.push({ kind: 'thinking', blockIndex: thinkingIdx++, part: part.Thinking });
    } else if ('Tool' in part) {
      activityBuffer.push({ kind: 'tool', part: part.Tool });
    } else {
      flush();
      segments.push({ kind: 'part', index, part });
    }
  });
  flush();
  return segments;
}

export function promptRowMatchesQuery(row: PromptView, query: string): boolean {
  const needle = query.trim().toLowerCase();
  if (!needle) return false;
  for (const part of row.parts) {
    if ('Content' in part && part.Content.text.toLowerCase().includes(needle)) return true;
    if ('Thinking' in part && part.Thinking.text.toLowerCase().includes(needle)) return true;
    if ('Tool' in part) {
      const hay = [part.Tool.name, part.Tool.summary, part.Tool.output, part.Tool.stderr]
        .filter(Boolean)
        .join('\n')
        .toLowerCase();
      if (hay.includes(needle)) return true;
    }
  }
  return false;
}

export function ChatRow({
  row,
  agentId,
  openState,
  onToggleActivity,
  findQuery = '',
  isActiveMatch = false,
  onPreviewImage,
}: ChatRowProps) {
  const { t } = useTranslation();
  const isUser = row.role === 'User';
  const isStreaming = row.status === 'Streaming';
  const segments = groupRowParts(row.parts);
  const matched = findQuery.trim().length > 0 && promptRowMatchesQuery(row, findQuery);

  if (isUser) {
    const userTexts = row.parts
      .filter(
        (
          p,
        ): p is {
          Content: {
            text: string;
            image_sizes: Array<{ path: string; width: number; height: number }>;
          };
        } => 'Content' in p,
      )
      .map((p) => p.Content.text);

    return (
      <div
        data-testid={`chat-row-${row.id}`}
        data-role="user"
        className={cn(
          'mx-auto flex w-full max-w-[760px] flex-col items-end gap-2 py-2 rounded-2xl',
          isActiveMatch && 'ring-2 ring-primary',
          !isActiveMatch && matched && 'ring-1 ring-primary/50',
        )}
      >
        {row.images.length > 0 && (
          <div className="flex flex-wrap justify-end gap-2">
            {row.images.map((img, idx) => {
              const src = agentId ? mediaAssetUrl(agentId, img.url) : img.url;
              return (
                <img
                  key={`${img.url}-${idx}`}
                  src={src}
                  alt=""
                  onClick={() => onPreviewImage?.(src, '')}
                  className={cn(
                    'max-h-44 max-w-60 rounded-xl border border-border/60 object-cover shadow-xs',
                    onPreviewImage ? 'cursor-zoom-in' : 'cursor-default',
                  )}
                />
              );
            })}
          </div>
        )}
        <div
          data-testid="user-bubble"
          className="max-w-[min(620px,90%)] border border-primary/15 px-4 py-3 text-base leading-normal whitespace-pre-wrap break-words select-text shadow-xs"
          style={{
            background: 'var(--md-sys-color-secondary-container)',
            color: 'var(--md-sys-color-on-secondary-container)',
            borderRadius: '16px',
          }}
        >
          {userTexts.join('\n')}
        </div>
      </div>
    );
  }

  return (
    <div
      data-testid={`chat-row-${row.id}`}
      data-role="assistant"
      className={cn(
        'mx-auto flex w-full max-w-[760px] flex-col gap-2.5 rounded-xl py-2.5 select-text',
        isActiveMatch && 'ring-2 ring-primary',
        !isActiveMatch && matched && 'ring-1 ring-primary/50',
      )}
    >
      {row.sender && (
        <div className="flex items-center gap-2 text-xs text-muted-foreground">
          <span className="font-semibold text-foreground/85">{row.sender.label}</span>
          {row.sender.sent_at && <span>{row.sender.sent_at}</span>}
        </div>
      )}

      {segments.map((seg, sIdx) => {
        if (seg.kind === 'activity') {
          return (
            <ToolActivityGroup
              key={`${row.id}-act-${sIdx}`}
              rowId={row.id}
              agentId={agentId}
              items={seg.items}
              openState={openState}
              onToggle={onToggleActivity}
              onPreviewImage={onPreviewImage}
            />
          );
        }

        const part = seg.part;
        if ('Content' in part) {
          return (
            <MarkdownBody
              key={`${row.id}-part-${seg.index}`}
              text={part.Content.text}
              streaming={isStreaming}
              agentId={agentId}
              onPreviewImage={onPreviewImage}
            />
          );
        }

        if ('Video' in part) {
          const src = agentId ? mediaAssetUrl(agentId, part.Video.url) : part.Video.url;
          return (
            <video
              key={`${row.id}-part-${seg.index}`}
              src={src}
              controls
              aria-label={part.Video.alt}
              className="max-w-full rounded-xl border border-border/70 bg-muted/50"
            />
          );
        }

        if ('File' in part) {
          const href = agentId ? mediaAssetUrl(agentId, part.File.url) : part.File.url;
          return (
            <a
              key={`${row.id}-part-${seg.index}`}
              href={href}
              target="_blank"
              rel="noopener noreferrer"
              className="inline-flex w-fit items-center gap-2 rounded-xl border border-border/70 bg-card/80 px-3.5 py-2.5 text-sm text-foreground no-underline hover:bg-accent/60"
            >
              <FileText size={16} className="text-primary" />
              <span>{part.File.name}</span>
            </a>
          );
        }

        if ('Notice' in part) {
          const isFailed = typeof part.Notice === 'object' && 'Failed' in part.Notice;
          const label = part.Notice === 'Interrupted' ? t('interrupted') : part.Notice.Failed;
          return (
            <div
              key={`${row.id}-part-${seg.index}`}
              className={cn(
                'py-1 text-center text-xs',
                isFailed ? 'text-destructive' : 'text-muted-foreground',
              )}
            >
              {label}
            </div>
          );
        }

        return <Fragment key={`${row.id}-part-${seg.index}`} />;
      })}
    </div>
  );
}
