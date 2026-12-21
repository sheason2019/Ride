import { useEffect, useState, type AnchorHTMLAttributes, type ImgHTMLAttributes, type VideoHTMLAttributes } from 'react';
import { isDirectMediaUrl, peekMediaAssetUrl, resolveMediaAssetUrl } from '@ride/sdk';

export function useMediaUrl(
  scope: string | null | undefined,
  handleOrUrl: string | null | undefined,
): string {
  const initial = (() => {
    if (!handleOrUrl) return '';
    if (!scope || isDirectMediaUrl(handleOrUrl)) return handleOrUrl;
    return peekMediaAssetUrl(scope, handleOrUrl);
  })();
  const [url, setUrl] = useState<string>(initial);

  useEffect(() => {
    if (!handleOrUrl) {
      setUrl('');
      return;
    }
    if (!scope || isDirectMediaUrl(handleOrUrl)) {
      setUrl(handleOrUrl);
      return;
    }
    const peeked = peekMediaAssetUrl(scope, handleOrUrl);
    if (peeked) {
      setUrl(peeked);
      return;
    }
    let cancelled = false;
    setUrl('');
    void resolveMediaAssetUrl(scope, handleOrUrl)
      .then((resolved) => {
        if (!cancelled) setUrl(resolved);
      })
      .catch(() => {
        if (!cancelled) setUrl('');
      });
    return () => {
      cancelled = true;
    };
  }, [scope, handleOrUrl]);

  return url;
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
