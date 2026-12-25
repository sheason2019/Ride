import type { AnchorHTMLAttributes, ImgHTMLAttributes, VideoHTMLAttributes } from 'react';
import { resolveMediaUrl } from './api';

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
  const src = resolveMediaUrl(scope, handle);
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
  const src = resolveMediaUrl(scope, handle);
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
  const href = resolveMediaUrl(scope, handle);
  return <a {...props} href={href || undefined} />;
}
