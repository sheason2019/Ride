import { Fragment } from 'react';
import { FileText } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { mediaAssetUrl, type ChatPart, type PromptView } from '@ride/sdk';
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
      .filter((p): p is { Content: { text: string; image_sizes: Array<{ path: string; width: number; height: number }> } } => 'Content' in p)
      .map((p) => p.Content.text);

    return (
      <div
        data-testid={`chat-row-${row.id}`}
        data-role="user"
        style={{
          maxWidth: '760px',
          width: '100%',
          marginInline: 'auto',
          display: 'flex',
          flexDirection: 'column',
          alignItems: 'flex-end',
          gap: '8px',
          paddingBlock: '8px',
          outline: isActiveMatch
            ? '2px solid var(--md-sys-color-primary)'
            : matched
              ? '1px solid var(--md-sys-color-tertiary)'
              : 'none',
          borderRadius: '16px',
        }}
      >
        {row.images.length > 0 && (
          <div style={{ display: 'flex', flexWrap: 'wrap', gap: '8px', justifyContent: 'flex-end' }}>
            {row.images.map((img, idx) => {
              const src = agentId ? mediaAssetUrl(agentId, img.url) : img.url;
              return (
                <img
                  key={`${img.url}-${idx}`}
                  src={src}
                  alt=""
                  onClick={() => onPreviewImage?.(src, '')}
                  style={{
                    maxWidth: '240px',
                    maxHeight: '180px',
                    borderRadius: '12px',
                    objectFit: 'cover',
                    cursor: onPreviewImage ? 'zoom-in' : 'default',
                  }}
                />
              );
            })}
          </div>
        )}
        <div
          data-testid="user-bubble"
          style={{
            background: 'var(--md-sys-color-secondary-container)',
            color: 'var(--md-sys-color-on-secondary-container)',
            borderRadius: '16px',
            padding: '12px 16px',
            maxWidth: 'min(620px, 90%)',
            fontSize: 'var(--md-sys-typescale-body-large-size)',
            lineHeight: 1.5,
            whiteSpace: 'pre-wrap',
            wordBreak: 'break-word',
            userSelect: 'text',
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
      style={{
        maxWidth: '760px',
        width: '100%',
        marginInline: 'auto',
        display: 'flex',
        flexDirection: 'column',
        gap: '10px',
        paddingBlock: '10px',
        userSelect: 'text',
        outline: isActiveMatch
          ? '2px solid var(--md-sys-color-primary)'
          : matched
            ? '1px solid var(--md-sys-color-tertiary)'
            : 'none',
        borderRadius: '12px',
      }}
    >
      {row.sender && (
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            gap: '8px',
            fontSize: 'var(--md-sys-typescale-label-medium-size)',
            color: 'var(--md-sys-color-on-surface-variant)',
          }}
        >
          <span style={{ fontWeight: 600 }}>{row.sender.label}</span>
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
              style={{
                maxWidth: '100%',
                borderRadius: '12px',
                background: 'var(--md-sys-color-surface-container)',
              }}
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
              style={{
                display: 'inline-flex',
                alignItems: 'center',
                gap: '8px',
                padding: '10px 14px',
                borderRadius: '12px',
                background: 'var(--md-sys-color-surface-container)',
                color: 'var(--md-sys-color-on-surface)',
                textDecoration: 'none',
                width: 'fit-content',
              }}
            >
              <FileText size={16} />
              <span>{part.File.name}</span>
            </a>
          );
        }

        if ('Notice' in part) {
          const isFailed = typeof part.Notice === 'object' && 'Failed' in part.Notice;
          const label =
            part.Notice === 'Interrupted' ? t('interrupted') : part.Notice.Failed;
          return (
            <div
              key={`${row.id}-part-${seg.index}`}
              style={{
                textAlign: 'center',
                fontSize: '12.5px',
                color: isFailed
                  ? 'var(--md-sys-color-error)'
                  : 'var(--md-sys-color-on-surface-variant)',
                paddingBlock: '4px',
              }}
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
