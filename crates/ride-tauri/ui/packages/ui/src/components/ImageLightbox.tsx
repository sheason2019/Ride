import { useEffect, useState } from 'react';
import { RotateCcw, X, ZoomIn, ZoomOut } from 'lucide-react';
import { IconButton } from './IconButton';
import { SafeArea } from './SafeArea';

export interface LightboxImage {
  src: string;
  alt?: string;
}

export interface ImageLightboxLabels {
  preview?: string;
  zoomOut?: string;
  zoomIn?: string;
  resetZoom?: string;
  close?: string;
}

export interface ImageLightboxProps {
  image: LightboxImage | null;
  onClose: () => void;
  labels?: ImageLightboxLabels;
}

const MIN_SCALE = 0.5;
const MAX_SCALE = 4;

export function ImageLightbox({ image, onClose, labels }: ImageLightboxProps) {
  const [scale, setScale] = useState(1);
  const previewLabel = labels?.preview ?? 'Preview';
  const zoomOutLabel = labels?.zoomOut ?? 'Zoom out';
  const zoomInLabel = labels?.zoomIn ?? 'Zoom in';
  const resetZoomLabel = labels?.resetZoom ?? 'Reset zoom';
  const closeLabel = labels?.close ?? 'Close';

  useEffect(() => {
    setScale(1);
  }, [image?.src]);

  useEffect(() => {
    if (!image) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      } else if (e.key === '+' || e.key === '=') {
        e.preventDefault();
        setScale((s) => Math.min(MAX_SCALE, Number((s + 0.25).toFixed(2))));
      } else if (e.key === '-') {
        e.preventDefault();
        setScale((s) => Math.max(MIN_SCALE, Number((s - 0.25).toFixed(2))));
      } else if (e.key === '0') {
        e.preventDefault();
        setScale(1);
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [image, onClose]);

  if (!image) return null;

  return (
    <div
      data-testid="image-lightbox"
      role="dialog"
      aria-modal="true"
      aria-label={image.alt || previewLabel}
      onClick={onClose}
      onWheel={(e) => {
        if (e.deltaY === 0) return;
        const delta = e.deltaY < 0 ? 0.15 : -0.15;
        setScale((s) => Math.min(MAX_SCALE, Math.max(MIN_SCALE, Number((s + delta).toFixed(2)))));
      }}
      className="fixed inset-0 z-120 flex flex-col items-center justify-center bg-black/80 p-6 backdrop-blur-md"
      style={{ paddingBottom: '5rem' }}
    >
      <img
        src={image.src}
        alt={image.alt || previewLabel}
        onClick={(e) => e.stopPropagation()}
        className="max-h-full max-w-full rounded-2xl object-contain shadow-2xl transition-transform duration-150 ease-out"
        style={{ transform: `scale(${scale})` }}
      />

      <div
        onClick={(e) => e.stopPropagation()}
        className="fixed bottom-5 left-1/2 max-w-[calc(100vw-2rem-var(--inset-left,0px)-var(--inset-right,0px))] -translate-x-1/2"
      >
        <SafeArea top={false}>
          <div className="glass-pane-elevated flex items-center gap-1 overflow-x-auto rounded-full px-2.5 py-1.5 text-foreground [scrollbar-width:none] [&::-webkit-scrollbar]:hidden">
            <IconButton
              variant="tonal"
              size="sm"
              label={zoomOutLabel}
              data-testid="lightbox-zoom-out"
              onClick={() => setScale((s) => Math.max(MIN_SCALE, Number((s - 0.25).toFixed(2))))}
              className="rounded-full"
            >
              <ZoomOut size={16} />
            </IconButton>
            <span className="min-w-11 text-center text-xs font-medium tabular-nums">
              {Math.round(scale * 100)}%
            </span>
            <IconButton
              variant="tonal"
              size="sm"
              label={zoomInLabel}
              data-testid="lightbox-zoom-in"
              onClick={() => setScale((s) => Math.min(MAX_SCALE, Number((s + 0.25).toFixed(2))))}
              className="rounded-full"
            >
              <ZoomIn size={16} />
            </IconButton>
            <IconButton
              variant="tonal"
              size="sm"
              label={resetZoomLabel}
              data-testid="lightbox-zoom-reset"
              onClick={() => setScale(1)}
              className="rounded-full"
            >
              <RotateCcw size={15} />
            </IconButton>
            <IconButton
              variant="tonal"
              size="sm"
              label={closeLabel}
              data-testid="lightbox-close"
              onClick={onClose}
              className="rounded-full"
            >
              <X size={16} />
            </IconButton>
          </div>
        </SafeArea>
      </div>
    </div>
  );
}
