import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent,
  type DragEvent,
  type KeyboardEvent,
  type RefObject,
} from 'react';
import { ArrowUp, ImagePlus, Square, X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  IconButton,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
  cn,
  useImeComposition,
} from '@ride/ui';
import { ResolvedMediaImg } from '../shared/useMediaUrl';
import type { ModelView, SlashCommand, TokenMeter } from '../shared/types';
import { ContextIndicator } from './ContextIndicator';
import { getModelStatus, ModelSelector } from './ModelSelector';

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
  inputRef?: RefObject<HTMLTextAreaElement | null>;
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
  modelsLoaded?: boolean;
  selectedModel: string;
  selectedEffort: string | null;
  modelMenuOpen?: boolean;
  onModelMenuOpenChange?: (open: boolean) => void;
  onSelectModel: (model: string, effort: string | null) => void;
  onConfigureModels?: () => void;
  usage?: TokenMeter | null;
  onCompact?: () => Promise<void>;
  commands: SlashCommand[];
  placeholder?: string;
  uploading?: boolean;
}

export function Composer({
  agentId,
  value,
  onChange,
  inputRef,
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
  modelsLoaded = true,
  selectedModel,
  selectedEffort,
  modelMenuOpen,
  onModelMenuOpenChange,
  onSelectModel,
  onConfigureModels,
  usage,
  onCompact,
  commands,
  placeholder,
  uploading = false,
}: ComposerProps) {
  const { t } = useTranslation();
  const internalRef = useRef<HTMLTextAreaElement>(null);
  const textareaRef = inputRef ?? internalRef;
  const fileInputRef = useRef<HTMLInputElement>(null);
  const [slashIndex, setSlashIndex] = useState(0);
  const [dragging, setDragging] = useState(false);
  const { compositionProps, isComposingKeyDown } = useImeComposition();

  const slashPrefix = useMemo(() => {
    if (!value.startsWith('/') || value.includes('\n') || value.includes(' ')) {
      return null;
    }
    return value.slice(1).toLowerCase();
  }, [value]);

  const slashMatches = useMemo(() => {
    if (slashPrefix === null) return [];
    return commands
      .filter((cmd) => (agentId ? true : cmd.scope === 'Local'))
      .filter((cmd) => cmd.name.toLowerCase().startsWith(slashPrefix))
      .slice(0, 6);
  }, [agentId, commands, slashPrefix]);

  useEffect(() => {
    setSlashIndex(0);
  }, [slashPrefix]);

  useEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = `${Math.min(el.scrollHeight, 180)}px`;
  }, [value]);

  const currentModelObj = useMemo(
    () => models.find((m) => m.name === selectedModel),
    [models, selectedModel],
  );
  const modelStatus = useMemo(
    () => getModelStatus(models, selectedModel, modelsLoaded),
    [models, selectedModel, modelsLoaded],
  );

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
    if (isComposingKeyDown(e)) return;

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

    if (e.key === 'Enter' && (e.metaKey || e.ctrlKey || !e.shiftKey)) {
      e.preventDefault();
      if (value.trim().startsWith('/')) {
        void onRunSlash(value.trim());
        onChange('');
      } else if (value.trim().length > 0 || attachments.length > 0) {
        void onSend();
      }
    }
  };

  const hasContent = value.trim().length > 0 || attachments.length > 0;
  const isSlash = value.trim().startsWith('/');
  const modelBlocked =
    !isSlash &&
    (modelStatus === 'missing' ||
      modelStatus === 'invalid' ||
      modelStatus === 'no_models' ||
      (modelStatus === 'loading' && !selectedModel.trim()));
  const canSubmit = hasContent && !uploading && !modelBlocked;
  const showStop = busy && !hasContent;

  return (
    <div className="relative mx-auto w-full max-w-[760px]">
      {slashMatches.length > 0 && (
        <div
          data-testid="slash-menu"
          role="listbox"
          className="glass-pane-overlay absolute right-0 bottom-[calc(100%+8px)] left-0 z-20 flex flex-col gap-0.5 rounded-2xl p-1.5"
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
                className={cn(
                  'flex items-center justify-between gap-3 rounded-xl px-3 py-2 text-left transition-colors cursor-pointer outline-none',
                  active
                    ? 'bg-primary/14 text-primary dark:bg-primary/22'
                    : 'text-foreground hover:bg-accent/60',
                )}
              >
                <span className="font-mono text-[13px] font-semibold">
                  {cmd.usage || `/${cmd.name}`}
                </span>
                <span className="truncate text-xs text-muted-foreground">{cmd.description}</span>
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
        className={cn(
          'glass-pane-card flex flex-col gap-2 rounded-[24px] px-3.5 pt-3 pb-2.5 transition-shadow',
          dragging && 'ring-2 ring-primary ring-offset-2 ring-offset-transparent',
        )}
      >
        {attachments.length > 0 && (
          <div className="flex flex-wrap gap-2">
            {attachments.map((att) => (
              <div
                key={att.id}
                data-testid={`attachment-chip-${att.id}`}
                className="glass-mosaic-cobalt inline-flex items-center gap-1.5 rounded-xl py-1 pr-2 pl-1"
              >
                <ResolvedMediaImg
                  scope={agentId}
                  handle={agentId ? att.handle : att.previewUrl}
                  alt={att.label}
                  onClickResolved={
                    onPreviewImage ? (src) => onPreviewImage(src, att.label) : undefined
                  }
                  className={cn(
                    'size-7 rounded-lg object-cover',
                    onPreviewImage ? 'cursor-zoom-in' : 'cursor-default',
                  )}
                />
                <span className="max-w-36 truncate text-xs text-foreground">{att.label}</span>
                  <IconButton
                    label={t('delete')}
                    onClick={() => onRemoveAttachment(att.id)}
                    className="size-6 rounded-full"
                  >
                    <X size={13} />
                  </IconButton>
                </div>
              ))}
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
          {...compositionProps}
          onKeyDown={handleKeyDown}
          placeholder={placeholder ?? t('messagePlaceholder')}
          className="max-h-[180px] min-h-7 w-full resize-none overflow-y-auto border-0 bg-transparent px-1 py-0.5 text-base leading-normal text-foreground outline-none placeholder:text-muted-foreground"
        />

        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-1.5">
            <input
              ref={fileInputRef}
              type="file"
              accept="image/*"
              multiple
              className="hidden"
              onChange={(e) => {
                if (e.target.files && e.target.files.length > 0) {
                  void onAttachFiles(e.target.files);
                  e.target.value = '';
                }
              }}
            />
            <Tooltip>
              <TooltipTrigger
                render={
                  <IconButton
                    label={t('attachImage')}
                    title=""
                    data-testid="attach-image-btn"
                    onClick={() => fileInputRef.current?.click()}
                    className="size-8 rounded-full"
                  >
                    <ImagePlus size={17} />
                  </IconButton>
                }
              />
              <TooltipContent>{t('attachImage')}</TooltipContent>
            </Tooltip>

            <ModelSelector
              models={models}
              modelsLoaded={modelsLoaded}
              selectedModel={selectedModel}
              selectedEffort={selectedEffort}
              open={modelMenuOpen}
              onOpenChange={onModelMenuOpenChange}
              onSelect={onSelectModel}
              onConfigureModels={onConfigureModels}
            />
          </div>

          <div className="flex items-center gap-2">
            <ContextIndicator
              usage={usage}
              fallbackWindow={currentModelObj?.context_length ?? null}
              busy={busy}
              onCompact={onCompact}
            />
            {showStop ? (
              <Tooltip>
                <TooltipTrigger
                  render={
                    <IconButton
                      label={t('stop')}
                      title=""
                      variant="tonal"
                      data-testid="interrupt-btn"
                      onClick={() => void onInterrupt()}
                      className="size-8 rounded-full text-foreground"
                    >
                      <Square size={13} fill="currentColor" />
                    </IconButton>
                  }
                />
                <TooltipContent>{t('stop')}</TooltipContent>
              </Tooltip>
            ) : (
              <Tooltip>
                <TooltipTrigger
                  render={
                    <IconButton
                      label={t('send')}
                      title=""
                      variant="filled"
                      data-testid="send-btn"
                      disabled={!canSubmit}
                      onClick={() => {
                        if (value.trim().startsWith('/')) {
                          void onRunSlash(value.trim());
                          onChange('');
                        } else {
                          void onSend();
                        }
                      }}
                      className="size-8 rounded-full"
                    >
                      <ArrowUp size={17} />
                    </IconButton>
                  }
                />
                <TooltipContent>{t('send')}</TooltipContent>
              </Tooltip>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
