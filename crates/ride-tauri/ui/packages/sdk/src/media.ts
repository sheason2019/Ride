import type { MediaProxyInfo, PlatformName } from './types';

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

let activeMediaProxy: MediaProxyInfo | null = null;

export function setMediaStreamProxy(info: MediaProxyInfo | null): void {
  activeMediaProxy = info;
}

export function mediaAssetUrl(
  scope: string,
  handleOrUrl: string,
  platform: PlatformName = detectPlatform(),
  proxyOverride?: MediaProxyInfo | null,
  pageOrigin?: string,
): string {
  if (
    handleOrUrl.startsWith('data:') ||
    handleOrUrl.startsWith('http://') ||
    handleOrUrl.startsWith('https://') ||
    handleOrUrl.startsWith('blob:') ||
    handleOrUrl.startsWith('ride-media://')
  ) {
    return handleOrUrl;
  }
  const cleanRel = handleOrUrl.startsWith('asset:')
    ? handleOrUrl.slice('asset:'.length).replace(/^\/+/, '')
    : handleOrUrl.replace(/^\/+/, '');
  const proxy = proxyOverride !== undefined ? proxyOverride : activeMediaProxy;
  if (platform === 'linux' && proxy) {
    const base = proxy.base_url.replace(/\/+$/, '');
    return `${base}/${encodeURIComponent(scope)}/${cleanRel}?token=${encodeURIComponent(proxy.token)}`;
  }
  return `${customSchemeUrlBase('ride-media', platform, pageOrigin)}${encodeURIComponent(scope)}/${cleanRel}`;
}
