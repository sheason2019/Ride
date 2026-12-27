import { Fragment, memo } from 'react';
import { ChevronRight, FileText } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  ResolvedMediaImg,
  ResolvedMediaLink,
  ResolvedMediaVideo,
} from '../shared/useMediaUrl';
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
import { ACTIVITY_TRIGGER_CLASS, ToolActivityGroup } from './ToolActivityGroup';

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

export const ChatRow = memo(function ChatRow({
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
        className="mx-auto flex w-full max-w-[760px] flex-col items-end gap-2 py-3 rounded-2xl"
      >
        {headerBadges.length > 0 && <SlotBadges badges={headerBadges} />}
        {row.images.length > 0 && (
          <div className="flex flex-wrap justify-end gap-2">
            {row.images.map((img, idx) => {
              const hasDims =
                img.width != null && img.height != null && img.width > 0 && img.height > 0;
              return (
                <ResolvedMediaImg
                  key={`${img.url}-${idx}`}
                  scope={agentId}
                  handle={img.url}
                  alt=""
                  width={hasDims ? img.width! : undefined}
                  height={hasDims ? img.height! : undefined}
                  style={hasDims ? { aspectRatio: `${img.width} / ${img.height}` } : undefined}
                  onClickResolved={onPreviewImage ? (src) => onPreviewImage(src, '') : undefined}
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
      className="mx-auto flex w-full max-w-[760px] flex-col gap-2.5 rounded-xl py-[5px] select-text"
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
            >
              <CollapsibleTrigger
                className={cn(
                  ACTIVITY_TRIGGER_CLASS,
                  'w-fit font-medium text-muted-foreground hover:text-foreground',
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
                {running && <ProgressRing size={13} className="shrink-0 text-primary" />}
                <span className={cn(running && 'animate-pulse')}>
                  {running ? t('agentStatusThinking') : t('thinking')}
                </span>
                <SlotBadges badges={seg.part.badges} />
              </CollapsibleTrigger>
              {hasText && (
                <CollapsibleContent>
                  <div className="pt-1 pl-5">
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
            >
              <CollapsibleTrigger
                className={cn(
                  ACTIVITY_TRIGGER_CLASS,
                  'w-fit font-medium text-muted-foreground hover:text-foreground',
                )}
              >
                <ChevronRight
                  size={14}
                  aria-hidden="true"
                  className={cn(
                    'shrink-0 transition-transform duration-200 ease-[var(--ease-out-quint)] motion-reduce:transition-none',
                    open && 'rotate-90',
                  )}
                />
                <span>{header}</span>
                {fold.summary && (
                  <span className="font-normal text-muted-foreground/85">{fold.summary}</span>
                )}
                <SlotBadges badges={fold.badges} />
              </CollapsibleTrigger>
              {fold.text.trim().length > 0 && (
                <CollapsibleContent>
                  <div className="pt-1 pl-5">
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
          const hasDims =
            part.Video.width != null &&
            part.Video.height != null &&
            part.Video.width > 0 &&
            part.Video.height > 0;
          return (
            <ResolvedMediaVideo
              key={`${row.id}-part-${seg.index}`}
              scope={agentId}
              handle={part.Video.url}
              controls
              aria-label={part.Video.alt}
              width={hasDims ? part.Video.width! : undefined}
              height={hasDims ? part.Video.height! : undefined}
              style={
                hasDims ? { aspectRatio: `${part.Video.width} / ${part.Video.height}` } : undefined
              }
              className="max-w-full rounded-xl bg-glass-inset"
            />
          );
        }

        if ('File' in part) {
          return (
            <ResolvedMediaLink
              key={`${row.id}-part-${seg.index}`}
              scope={agentId}
              handle={part.File.url}
              target="_blank"
              rel="noopener noreferrer"
              className="inline-flex w-fit items-center gap-1.5 rounded-md px-1.5 py-0.5 text-sm text-primary no-underline transition-colors hover:bg-accent/45 hover:underline underline-offset-4"
            >
              <FileText size={15} className="shrink-0" />
              <span>{part.File.name}</span>
            </ResolvedMediaLink>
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
});
