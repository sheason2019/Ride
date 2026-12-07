import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent,
  type DragEvent,
  type KeyboardEvent,
} from 'react';
import { ArrowUp, Cpu, ImagePlus, Square, X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Chip, IconButton, PopupMenu } from '@ride/ui';
import { mediaAssetUrl, type ModelView, type SlashCommand } from '@ride/sdk';

export interface ComposerAttachment {
  id: string;
  handle: string;
  previewUrl: string;
  label: string;
}

export interface ComposerProps {
  agentId: string | null;
  value: string;
  onChange: (next: string) => void;
  attachments: ComposerAttachment[];
  onAttachFiles: (files: FileList | File[]) => Promise<void>;
  onRemoveAttachment: (id: string) => void;
  onPreviewImage?: (src: string, alt?: string) => void;
  onSend: () => Promise<void>;
  onInterrupt: () => Promise<void>;
  onWithdraw: () => Promise<void>;
  onRunSlash: (line: string) => Promise<void>;
  onResolveSlash?: (line: string, selected: number) => Promise<string | null>;
  busy: boolean;
  models: ModelView[];
  selectedModel: string;
  selectedEffort: string | null;
  onSelectModel: (model: string) => void;
  onSelectEffort: (effort: string | null) => void;
  commands: SlashCommand[];
  placeholder?: string;
  uploading?: boolean;
}

export function Composer({
  agentId,
  value,
  onChange,
  attachments,
  onAttachFiles,
  onRemoveAttachment,
  onPreviewImage,
  onSend,
  onInterrupt,
  onWithdraw,
  onRunSlash,
  onResolveSlash,
  busy,
  models,
  selectedModel,
  selectedEffort,
  onSelectModel,
  onSelectEffort,
  commands,
  placeholder,
  uploading = false,
}: ComposerProps) {
  const { t } = useTranslation();
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const [slashIndex, setSlashIndex] = useState(0);
  const [dragging, setDragging] = useState(false);

  const slashPrefix = useMemo(() => {
    if (!agentId) return null;
    if (!value.startsWith('/') || value.includes('\n') || value.includes(' ')) {
      return null;
    }
    return value.slice(1).toLowerCase();
  }, [agentId, value]);

  const slashMatches = useMemo(() => {
    if (slashPrefix === null) return [];
    return commands.filter((cmd) => cmd.name.toLowerCase().startsWith(slashPrefix)).slice(0, 6);
  }, [commands, slashPrefix]);

  useEffect(() => {
    setSlashIndex(0);
  }, [slashPrefix]);

  const currentModelObj = useMemo(
    () => models.find((m) => m.name === selectedModel) ?? models.find((m) => m.default) ?? models[0],
    [models, selectedModel],
  );
  const availableEfforts = currentModelObj?.effort ?? [];

  const handlePaste = (e: ClipboardEvent<HTMLTextAreaElement>) => {
    const files: File[] = [];
    const items = e.clipboardData?.items;
    if (items) {
      for (const item of Array.from(items)) {
        if (item.kind === 'file' && item.type.startsWith('image/')) {
          const f = item.getAsFile();
          if (f) files.push(f);
        }
      }
    }
    if (files.length === 0 && e.clipboardData?.files?.length) {
      for (const f of Array.from(e.clipboardData.files)) {
        if (!f.type || f.type.startsWith('image/')) {
          files.push(f);
        }
      }
    }
    if (files.length > 0) {
      e.preventDefault();
      void onAttachFiles(files);
    }
  };

  const handleDragOver = (e: DragEvent<HTMLDivElement>) => {
    if (e.dataTransfer?.types?.includes('Files')) {
      e.preventDefault();
      setDragging(true);
    }
  };

  const handleDragLeave = () => {
    setDragging(false);
  };

  const handleDrop = (e: DragEvent<HTMLDivElement>) => {
    setDragging(false);
    const files = e.dataTransfer?.files;
    if (files && files.length > 0) {
      e.preventDefault();
      void onAttachFiles(files);
    }
  };

  const applySlashCompletion = async (idx: number) => {
    const resolved = onResolveSlash ? await onResolveSlash(value, idx) : null;
    if (resolved) {
      onChange(resolved);
      return;
    }
    const item = slashMatches[idx];
    if (item) {
      onChange(`/${item.name} `);
    }
  };

  const handleKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.nativeEvent.isComposing) return;

    if (e.key === 'Escape' && busy) {
      e.preventDefault();
      void onInterrupt();
      return;
    }

    if (slashMatches.length > 0) {
      if (e.key === 'ArrowDown') {
        e.preventDefault();
        setSlashIndex((i) => (i + 1) % slashMatches.length);
        return;
      }
      if (e.key === 'ArrowUp') {
        e.preventDefault();
        setSlashIndex((i) => (i - 1 + slashMatches.length) % slashMatches.length);
        return;
      }
      if (e.key === 'Tab') {
        e.preventDefault();
        void applySlashCompletion(slashIndex);
        return;
      }
      if (e.key === 'Enter' && !e.shiftKey) {
        e.preventDefault();
        const picked = slashMatches[slashIndex];
        if (picked && value.trim() === `/${picked.name}`) {
          void onRunSlash(value.trim());
          onChange('');
        } else {
          void applySlashCompletion(slashIndex);
        }
        return;
      }
    }

    if (e.key === 'ArrowUp' && value.length === 0 && attachments.length === 0 && agentId) {
      e.preventDefault();
      void onWithdraw();
      return;
    }

    if (e.key === 'Enter' && ((e.metaKey || e.ctrlKey) || !e.shiftKey)) {
      e.preventDefault();
      if (agentId && value.trim().startsWith('/')) {
        void onRunSlash(value.trim());
        onChange('');
      } else if (value.trim().length > 0 || attachments.length > 0) {
        void onSend();
      }
    }
  };

  const canSubmit = (value.trim().length > 0 || attachments.length > 0) && !uploading;

  return (
    <div
      style={{
        maxWidth: '760px',
        width: '100%',
        marginInline: 'auto',
        position: 'relative',
      }}
    >
      {slashMatches.length > 0 && (
        <div
          data-testid="slash-menu"
          role="listbox"
          style={{
            position: 'absolute',
            bottom: 'calc(100% + 8px)',
            left: 0,
            right: 0,
            background: 'var(--md-sys-color-surface-container-high)',
            borderRadius: '16px',
            padding: '6px',
            boxShadow: 'var(--md-sys-elevation-level3)',
            zIndex: 20,
            display: 'flex',
            flexDirection: 'column',
            gap: '2px',
          }}
        >
          {slashMatches.map((cmd, idx) => {
            const active = idx === slashIndex;
            return (
              <button
                key={cmd.name}
                type="button"
                role="option"
                aria-selected={active}
                onClick={() => void applySlashCompletion(idx)}
                style={{
                  display: 'flex',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  gap: '12px',
                  padding: '8px 12px',
                  border: 0,
                  borderRadius: '10px',
                  cursor: 'pointer',
                  textAlign: 'left',
                  background: active
                    ? 'var(--md-sys-color-secondary-container)'
                    : 'transparent',
                  color: active
                    ? 'var(--md-sys-color-on-secondary-container)'
                    : 'var(--md-sys-color-on-surface)',
                }}
              >
                <span style={{ fontFamily: 'var(--md-sys-typescale-mono-font)', fontSize: '13px', fontWeight: 600 }}>
                  {cmd.usage || `/${cmd.name}`}
                </span>
                <span style={{ fontSize: '12px', color: 'var(--md-sys-color-on-surface-variant)' }}>
                  {cmd.description}
                </span>
              </button>
            );
          })}
        </div>
      )}

      <div
        data-testid="composer-box"
        data-dragging={dragging ? 'true' : 'false'}
        onDragOver={handleDragOver}
        onDragLeave={handleDragLeave}
        onDrop={handleDrop}
        style={{
          background: 'var(--md-sys-color-surface-container-high)',
          borderRadius: '28px',
          padding: '12px 14px 10px',
          display: 'flex',
          flexDirection: 'column',
          gap: '8px',
          outline: dragging ? '2px dashed var(--md-sys-color-primary)' : 'none',
          outlineOffset: '2px',
        }}
      >
        {attachments.length > 0 && (
          <div style={{ display: 'flex', flexWrap: 'wrap', gap: '8px' }}>
            {attachments.map((att) => {
              const src = agentId ? mediaAssetUrl(agentId, att.handle) : att.previewUrl;
              return (
                <div
                  key={att.id}
                  data-testid={`attachment-chip-${att.id}`}
                  style={{
                    display: 'inline-flex',
                    alignItems: 'center',
                    gap: '6px',
                    padding: '4px 8px 4px 4px',
                    borderRadius: '12px',
                    background: 'var(--md-sys-color-surface-container)',
                  }}
                >
                  <img
                    src={src}
                    alt={att.label}
                    onClick={() => onPreviewImage?.(src, att.label)}
                    style={{
                      width: '28px',
                      height: '28px',
                      borderRadius: '8px',
                      objectFit: 'cover',
                      cursor: onPreviewImage ? 'zoom-in' : 'default',
                    }}
                  />
                <span style={{ fontSize: '12px', maxWidth: '140px', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                  {att.label}
                </span>
                <IconButton
                  label={t('delete')}
                  onClick={() => onRemoveAttachment(att.id)}
                  style={{ width: '24px', height: '24px', minWidth: '24px', minHeight: '24px' }}
                >
                  <X size={14} />
                </IconButton>
              </div>
              );
            })}
          </div>
        )}

        <textarea
          ref={textareaRef}
          aria-label={placeholder ?? t('messagePlaceholder')}
          data-testid="composer-input"
          rows={1}
          value={value}
          onChange={(e) => onChange(e.target.value)}
          onPaste={handlePaste}
          onKeyDown={handleKeyDown}
          placeholder={placeholder ?? (agentId ? t('messagePlaceholder') : t('newAgentPlaceholder'))}
          style={{
            width: '100%',
            resize: 'none',
            border: 0,
            outline: 'none',
            background: 'transparent',
            color: 'var(--md-sys-color-on-surface)',
            fontSize: 'var(--md-sys-typescale-body-large-size)',
            lineHeight: 1.5,
            minHeight: '28px',
            maxHeight: '180px',
            overflowY: 'auto',
            padding: '2px 4px',
            fontFamily: 'inherit',
          }}
        />

        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: '8px',
            flexWrap: 'wrap',
          }}
        >
          <div style={{ display: 'flex', alignItems: 'center', gap: '6px', flexWrap: 'wrap' }}>
            <input
              ref={fileInputRef}
              type="file"
              accept="image/*"
              multiple
              style={{ display: 'none' }}
              onChange={(e) => {
                if (e.target.files && e.target.files.length > 0) {
                  void onAttachFiles(e.target.files);
                  e.target.value = '';
                }
              }}
            />
            <IconButton
              label={t('attachImage')}
              data-testid="attach-image-btn"
              onClick={() => fileInputRef.current?.click()}
            >
              <ImagePlus size={18} />
            </IconButton>

            {models.length > 0 && (
              <PopupMenu
                trigger={
                  <Chip variant="assist" data-testid="model-chip">
                    <Cpu size={14} style={{ marginRight: '4px' }} />
                    {currentModelObj?.name || t('selectModel')}
                  </Chip>
                }
                items={models.map((m) => ({
                  id: m.name,
                  label: `${m.name} (${m.provider})`,
                  onSelect: () => onSelectModel(m.name),
                }))}
              />
            )}

            {availableEfforts.length > 0 && (
              <PopupMenu
                trigger={
                  <Chip variant="assist" data-testid="effort-chip">
                    {selectedEffort || t('thinkingEffortDefault')}
                  </Chip>
                }
                items={[
                  {
                    id: 'default',
                    label: t('thinkingEffortDefault'),
                    onSelect: () => onSelectEffort(null),
                  },
                  ...availableEfforts.map((eff) => ({
                    id: eff,
                    label: eff,
                    onSelect: () => onSelectEffort(eff),
                  })),
                ]}
              />
            )}
          </div>

          <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
            {busy && (
              <IconButton
                label={t('stop')}
                variant="tonal"
                data-testid="interrupt-btn"
                onClick={() => void onInterrupt()}
              >
                <Square size={16} />
              </IconButton>
            )}
            <IconButton
              label={t('send')}
              variant="filled"
              data-testid="send-btn"
              disabled={!canSubmit}
              onClick={() => {
                if (agentId && value.trim().startsWith('/')) {
                  void onRunSlash(value.trim());
                  onChange('');
                } else {
                  void onSend();
                }
              }}
            >
              <ArrowUp size={18} />
            </IconButton>
          </div>
        </div>
      </div>
    </div>
  );
}
