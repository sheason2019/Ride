import type { PlatformName } from './types';

export function detectPlatform(): PlatformName {
  if (typeof navigator === 'undefined') return 'macos';
  const ua = navigator.userAgent.toLowerCase();
  if (ua.includes('android')) return 'android';
  if (ua.includes('iphone') || ua.includes('ipad') || ua.includes('ipod')) return 'ios';
  if (ua.includes('windows')) return 'windows';
  if (ua.includes('linux')) return 'linux';
  return 'macos';
}

function isHttpTauriLocalhostOrigin(origin: string): boolean {
  try {
    const parsed = new URL(origin);
    return parsed.protocol === 'http:' && parsed.hostname === 'tauri.localhost';
  } catch {
    return origin === 'http://tauri.localhost';
  }
}

export function customSchemeUrlBase(
  scheme: string,
  platform: PlatformName,
  pageOrigin?: string,
): string {
  if (platform !== 'windows' && platform !== 'android') {
    return `${scheme}://`;
  }
  const origin =
    pageOrigin ??
    (typeof window !== 'undefined' ? (window.location?.origin ?? '') : '');
  // Mirror lib.rs use_https_scheme: Android dev serves the hub over
  // http://tauri.localhost and Wry only intercepts http://<scheme>.localhost
  // there, while https://tauri.localhost (release/Windows) intercepts https.
  const protocol = isHttpTauriLocalhostOrigin(origin) ? 'http' : 'https';
  return `${protocol}://${scheme}.localhost/`;
}

export function isDirectMediaUrl(handleOrUrl: string): boolean {
  return (
    handleOrUrl.startsWith('data:') ||
    handleOrUrl.startsWith('http://') ||
    handleOrUrl.startsWith('https://') ||
    handleOrUrl.startsWith('blob:') ||
    handleOrUrl.startsWith('asset://')
  );
}

export function normalizeMediaRelPath(handleOrUrl: string): string {
  if (handleOrUrl.startsWith('asset:') && !handleOrUrl.startsWith('asset://')) {
    return handleOrUrl.slice('asset:'.length).replace(/^\/+/, '');
  }
  return handleOrUrl.replace(/^\/+/, '');
}

export function fallbackMediaAssetUrl(
  scope: string,
  handleOrUrl: string,
  platform: PlatformName = detectPlatform(),
  pageOrigin?: string,
): string {
  if (isDirectMediaUrl(handleOrUrl)) {
    return handleOrUrl;
  }
  const cleanRel = normalizeMediaRelPath(handleOrUrl);
  return `${customSchemeUrlBase('asset', platform, pageOrigin)}${encodeURIComponent(scope)}/${cleanRel}`;
}

export type MediaUrlResolver = (scope: string, relPath: string) => Promise<string>;

let activeResolver: MediaUrlResolver | null = null;
const resolvedCache = new Map<string, string>();
const inFlightCache = new Map<string, Promise<string>>();

function mediaCacheKey(scope: string, cleanRel: string): string {
  return `${scope}\0${cleanRel}`;
}

export function setMediaUrlResolver(resolver: MediaUrlResolver | null): void {
  activeResolver = resolver;
}

export function clearMediaUrlCache(): void {
  resolvedCache.clear();
  inFlightCache.clear();
}

export function peekMediaAssetUrl(scope: string, handleOrUrl: string): string {
  if (!handleOrUrl) return '';
  if (isDirectMediaUrl(handleOrUrl)) return handleOrUrl;
  const cleanRel = normalizeMediaRelPath(handleOrUrl);
  const cached = resolvedCache.get(mediaCacheKey(scope, cleanRel));
  if (cached) return cached;
  if (!activeResolver) {
    return fallbackMediaAssetUrl(scope, handleOrUrl);
  }
  return '';
}

export function resolveMediaAssetUrl(scope: string, handleOrUrl: string): Promise<string> {
  if (!handleOrUrl) return Promise.resolve('');
  if (isDirectMediaUrl(handleOrUrl)) return Promise.resolve(handleOrUrl);
  const cleanRel = normalizeMediaRelPath(handleOrUrl);
  const key = mediaCacheKey(scope, cleanRel);
  const cached = resolvedCache.get(key);
  if (cached) return Promise.resolve(cached);
  const resolver = activeResolver;
  if (!resolver) {
    return Promise.resolve(fallbackMediaAssetUrl(scope, handleOrUrl));
  }
  const existing = inFlightCache.get(key);
  if (existing) return existing;
  const promise = resolver(scope, cleanRel)
    .then((url) => {
      if (url) resolvedCache.set(key, url);
      return url;
    })
    .finally(() => {
      inFlightCache.delete(key);
    });
  inFlightCache.set(key, promise);
  return promise;
}
