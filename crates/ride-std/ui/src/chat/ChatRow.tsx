import { Fragment } from 'react';
import { ChevronDown, ChevronRight, FileText } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { mediaAssetUrl } from '@ride/sdk';
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
  ProgressRing,
  cn,
} from '@ride/ui';
import {
  resolveI18nLabel,
  type ChatPart,
  type PromptView,
  type ThinkingChatPart,
  type ToolChatPart,
} from '../shared/types';
import { MarkdownBody } from './MarkdownBody';
import { SlotBadges } from './SlotBadges';
import { ToolActivityGroup } from './ToolActivityGroup';

export interface ChatRowProps {
  row: PromptView;
  agentId: string | null;
  openState: Record<string, boolean>;
  onToggleActivity: (key: string) => void;
  onPreviewImage?: (src: string, alt?: string) => void;
}

type RenderSegment =
  | { kind: 'thinking'; blockIndex: number; part: ThinkingChatPart['Thinking'] }
  | { kind: 'tools'; items: ToolChatPart['Tool'][] }
  | { kind: 'part'; index: number; part: ChatPart };

export function groupRowParts(parts: ChatPart[]): RenderSegment[] {
  const segments: RenderSegment[] = [];
  let toolBuffer: ToolChatPart['Tool'][] = [];
  let thinkingIdx = 0;

  const flushTools = () => {
    if (toolBuffer.length > 0) {
      segments.push({ kind: 'tools', items: toolBuffer });
      toolBuffer = [];
    }
  };

  parts.forEach((part, index) => {
    if ('Tool' in part) {
      toolBuffer.push(part.Tool);
    } else if ('Thinking' in part) {
      flushTools();
      segments.push({ kind: 'thinking', blockIndex: thinkingIdx++, part: part.Thinking });
    } else {
      flushTools();
      segments.push({ kind: 'part', index, part });
    }
  });
  flushTools();
  return segments;
}

export function ChatRow({
  row,
  agentId,
  openState,
  onToggleActivity,
  onPreviewImage,
}: ChatRowProps) {
  const { t, i18n } = useTranslation();
  const isUser = row.role === 'User';
  const isStreaming = row.status === 'Streaming';
  const segments = groupRowParts(row.parts);
  const headerBadges = row.badges ?? [];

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

    const userText = userTexts.join('\n');
    const hasUserText = userText.trim().length > 0;

    if (!hasUserText && row.images.length === 0 && headerBadges.length === 0) {
      return null;
    }

    return (
      <div
        data-testid={`chat-row-${row.id}`}
        data-role="user"
        className="mx-auto flex w-full max-w-[760px] flex-col items-end gap-2 py-2 rounded-2xl"
      >
        {headerBadges.length > 0 && <SlotBadges badges={headerBadges} />}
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
                    'max-h-44 max-w-60 rounded-xl object-cover',
                    onPreviewImage ? 'cursor-zoom-in' : 'cursor-default',
                  )}
                />
              );
            })}
          </div>
        )}
        {hasUserText && (
          <div
            data-testid="user-bubble"
            className="glass-mosaic-cobalt max-w-[min(620px,90%)] rounded-2xl px-4 py-3 text-base leading-normal whitespace-pre-wrap break-words select-text"
            style={{
              color: 'var(--md-sys-color-on-secondary-container)',
            }}
          >
            {userText}
          </div>
        )}
      </div>
    );
  }

  if (segments.length === 0 && headerBadges.length === 0) {
    return null;
  }

  return (
    <div
      data-testid={`chat-row-${row.id}`}
      data-role="assistant"
      className="mx-auto flex w-full max-w-[760px] flex-col gap-2.5 rounded-xl py-2.5 select-text"
    >
      {headerBadges.length > 0 && <SlotBadges badges={headerBadges} />}

      {segments.map((seg, sIdx) => {
        if (seg.kind === 'thinking') {
          const key = `${row.id}:thinking:${seg.blockIndex}`;
          const open = Boolean(openState[key]);
          const running = isStreaming && !seg.part.ended;
          const hasText = seg.part.text.trim().length > 0;
          const chevronClass = running ? 'text-primary/80' : 'text-muted-foreground/80';
          return (
            <Collapsible
              key={key}
              data-testid="thinking-block"
              open={open}
              onOpenChange={() => onToggleActivity(key)}
              className="py-0.5"
            >
              <CollapsibleTrigger className="inline-flex w-fit items-center gap-1.5 bg-transparent py-0.5 text-left text-[12.5px] font-medium text-muted-foreground transition-colors hover:text-foreground cursor-pointer outline-none select-none">
                {open ? (
                  <ChevronDown size={14} className={chevronClass} />
                ) : (
                  <ChevronRight size={14} className={chevronClass} />
                )}
                {running && <ProgressRing size={13} className="shrink-0 text-primary" />}
                <span className={cn(running && 'animate-pulse')}>
                  {running ? t('agentStatusThinking') : t('thinking')}
                </span>
                <SlotBadges badges={seg.part.badges} />
              </CollapsibleTrigger>
              {hasText && (
                <CollapsibleContent>
                  <div className="mt-1 pl-5">
                    <MarkdownBody
                      text={seg.part.text}
                      streaming={running}
                      agentId={agentId}
                      muted
                      onPreviewImage={onPreviewImage}
                    />
                  </div>
                </CollapsibleContent>
              )}
            </Collapsible>
          );
        }

        if (seg.kind === 'tools') {
          return (
            <ToolActivityGroup
              key={`${row.id}-tools-${sIdx}`}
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
        if ('Folded' in part) {
          const key = `${row.id}:folded:${seg.index}`;
          const open = Boolean(openState[key]);
          const fold = part.Folded;
          const header = resolveI18nLabel(fold.header, fold.header_i18n, i18n.language);
          return (
            <Collapsible
              key={key}
              data-testid="folded-block"
              open={open}
              onOpenChange={() => onToggleActivity(key)}
              className="py-0.5"
            >
              <CollapsibleTrigger className="inline-flex w-fit items-center gap-1.5 bg-transparent py-0.5 text-left text-[12.5px] font-medium text-muted-foreground transition-colors hover:text-foreground cursor-pointer outline-none select-none">
                {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
                <span>{header}</span>
                {fold.summary && (
                  <span className="font-normal text-muted-foreground/85">{fold.summary}</span>
                )}
                <SlotBadges badges={fold.badges} />
              </CollapsibleTrigger>
              {fold.text.trim().length > 0 && (
                <CollapsibleContent>
                  <div className="mt-1 pl-5">
                    <MarkdownBody
                      text={fold.text}
                      streaming={false}
                      agentId={agentId}
                      muted
                      onPreviewImage={onPreviewImage}
                    />
                  </div>
                </CollapsibleContent>
              )}
            </Collapsible>
          );
        }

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
              className="max-w-full rounded-xl bg-glass-inset"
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
              className="inline-flex w-fit items-center gap-1.5 rounded-md px-1.5 py-0.5 text-sm text-primary no-underline transition-colors hover:bg-accent/45 hover:underline underline-offset-4"
            >
              <FileText size={15} className="shrink-0" />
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
