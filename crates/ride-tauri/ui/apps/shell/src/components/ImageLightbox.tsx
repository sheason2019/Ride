import { useEffect, useState } from 'react';
import { RotateCcw, X, ZoomIn, ZoomOut } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { IconButton } from '@ride/ui';

export interface LightboxImage {
  src: string;
  alt?: string;
}

export interface ImageLightboxProps {
  image: LightboxImage | null;
  onClose: () => void;
}

const MIN_SCALE = 0.5;
const MAX_SCALE = 4;

export function ImageLightbox({ image, onClose }: ImageLightboxProps) {
  const { t } = useTranslation();
  const [scale, setScale] = useState(1);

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
      aria-label={image.alt || t('preview')}
      onClick={onClose}
      onWheel={(e) => {
        if (e.deltaY === 0) return;
        const delta = e.deltaY < 0 ? 0.15 : -0.15;
        setScale((s) => Math.min(MAX_SCALE, Math.max(MIN_SCALE, Number((s + delta).toFixed(2)))));
      }}
      style={{
        position: 'fixed',
        inset: 0,
        zIndex: 120,
        background: 'rgb(0 0 0 / 0.82)',
        display: 'flex',
        flexDirection: 'column',
        alignItems: 'center',
        justifyContent: 'center',
        padding: '24px',
      }}
    >
      <div
        onClick={(e) => e.stopPropagation()}
        style={{
          position: 'fixed',
          top: 'calc(16px + var(--inset-top, 0px))',
          right: 'calc(16px + var(--inset-right, 0px))',
          display: 'flex',
          alignItems: 'center',
          gap: '6px',
          padding: '6px 10px',
          borderRadius: 'var(--md-sys-shape-corner-full)',
          background: 'var(--md-sys-color-surface-container-high)',
          color: 'var(--md-sys-color-on-surface)',
          boxShadow: 'var(--md-sys-elevation-level3)',
        }}
      >
        <IconButton
          label={t('zoomOut')}
          data-testid="lightbox-zoom-out"
          onClick={() => setScale((s) => Math.max(MIN_SCALE, Number((s - 0.25).toFixed(2))))}
        >
          <ZoomOut size={18} />
        </IconButton>
        <span style={{ fontSize: '12px', minWidth: '42px', textAlign: 'center' }}>
          {Math.round(scale * 100)}%
        </span>
        <IconButton
          label={t('zoomIn')}
          data-testid="lightbox-zoom-in"
          onClick={() => setScale((s) => Math.min(MAX_SCALE, Number((s + 0.25).toFixed(2))))}
        >
          <ZoomIn size={18} />
        </IconButton>
        <IconButton
          label={t('resetZoom')}
          data-testid="lightbox-zoom-reset"
          onClick={() => setScale(1)}
        >
          <RotateCcw size={16} />
        </IconButton>
        <IconButton label={t('close')} data-testid="lightbox-close" onClick={onClose}>
          <X size={18} />
        </IconButton>
      </div>

      <img
        src={image.src}
        alt={image.alt || t('preview')}
        onClick={(e) => e.stopPropagation()}
        style={{
          maxWidth: '90vw',
          maxHeight: '85vh',
          objectFit: 'contain',
          borderRadius: '12px',
          transform: `scale(${scale})`,
          transition: 'transform 120ms ease-out',
        }}
      />
    </div>
  );
}
