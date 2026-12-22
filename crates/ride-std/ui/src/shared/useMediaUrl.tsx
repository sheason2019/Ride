import { useEffect, useState, type AnchorHTMLAttributes, type ImgHTMLAttributes, type VideoHTMLAttributes } from 'react';
import { isDirectMediaUrl, peekMediaAssetUrl, resolveMediaAssetUrl } from '@ride/sdk';

export function useMediaUrl(
  scope: string | null | undefined,
  handleOrUrl: string | null | undefined,
): string {
  const syncUrl = !handleOrUrl
    ? ''
    : !scope || isDirectMediaUrl(handleOrUrl)
      ? handleOrUrl
      : peekMediaAssetUrl(scope, handleOrUrl);

  const cacheKey = scope && handleOrUrl ? `${scope}\0${handleOrUrl}` : '';
  const [resolved, setResolved] = useState<{ key: string; url: string } | null>(null);

  useEffect(() => {
    if (syncUrl || !scope || !handleOrUrl) {
      return;
    }
    let cancelled = false;
    void resolveMediaAssetUrl(scope, handleOrUrl)
      .then((nextUrl) => {
        if (!cancelled) setResolved({ key: cacheKey, url: nextUrl });
      })
      .catch(() => {
        if (!cancelled) setResolved({ key: cacheKey, url: '' });
      });
    return () => {
      cancelled = true;
    };
  }, [syncUrl, scope, handleOrUrl, cacheKey]);

  if (syncUrl) return syncUrl;
  return resolved && resolved.key === cacheKey ? resolved.url : '';
}

export function ResolvedMediaImg({
  scope,
  handle,
  onClickResolved,
  ...props
}: Omit<ImgHTMLAttributes<HTMLImageElement>, 'src'> & {
  scope: string | null | undefined;
  handle: string;
  onClickResolved?: (resolvedUrl: string) => void;
}) {
  const src = useMediaUrl(scope, handle);
  if (!src) return null;
  return (
    <img
      {...props}
      src={src}
      onClick={onClickResolved ? () => onClickResolved(src) : props.onClick}
    />
  );
}

export function ResolvedMediaVideo({
  scope,
  handle,
  ...props
}: Omit<VideoHTMLAttributes<HTMLVideoElement>, 'src'> & {
  scope: string | null | undefined;
  handle: string;
}) {
  const src = useMediaUrl(scope, handle);
  if (!src) return null;
  return <video {...props} src={src} />;
}

export function ResolvedMediaLink({
  scope,
  handle,
  ...props
}: Omit<AnchorHTMLAttributes<HTMLAnchorElement>, 'href'> & {
  scope: string | null | undefined;
  handle: string;
}) {
  const href = useMediaUrl(scope, handle);
  return <a {...props} href={href || undefined} />;
}
