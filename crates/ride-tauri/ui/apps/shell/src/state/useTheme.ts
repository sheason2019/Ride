import { useEffect, useState } from 'react';
import { hostApi, isTauriEnvironment } from '@ride/sdk';
import {
  getThemeTokenSnapshot,
  type ResolvedThemeMode,
  type ThemePreference,
} from '@ride/tokens';

export function resolveThemeMode(pref: ThemePreference): ResolvedThemeMode {
  if (pref === 'light' || pref === 'dark') return pref;
  if (typeof window !== 'undefined' && typeof window.matchMedia === 'function') {
    return window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light';
  }
  return 'light';
}

export function applyThemeAttribute(
  pref: ThemePreference,
  resolved: ResolvedThemeMode = resolveThemeMode(pref),
) {
  if (typeof document !== 'undefined') {
    document.documentElement.setAttribute('data-theme', pref);
    document.documentElement.classList.toggle('dark', resolved === 'dark');
    const hasNativeVibrancy =
      typeof window !== 'undefined' &&
      ((window as { __RIDE_NATIVE_VIBRANCY__?: boolean }).__RIDE_NATIVE_VIBRANCY__ === true ||
        (isTauriEnvironment() &&
          typeof navigator !== 'undefined' &&
          !/android|iphone|ipad|ipod/i.test(navigator.userAgent) &&
          /mac|windows/i.test(navigator.userAgent)));
    if (hasNativeVibrancy) {
      document.documentElement.dataset.nativeVibrancy = 'true';
    }
  }
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem('ride.theme', pref);
    }
  } catch {
    // ignore storage errors in restricted contexts
  }
}

export function syncNativeWindowTheme(pref: ThemePreference): void {
  if (!isTauriEnvironment()) return;
  try {
    void hostApi.windowSetTheme(pref).catch(() => {});
  } catch {
    // ignore native theme sync errors in non-desktop or restricted hosts
  }
}

export function useTheme(preference: ThemePreference) {
  const [resolved, setResolved] = useState<ResolvedThemeMode>(() => resolveThemeMode(preference));

  useEffect(() => {
    const nextResolved = resolveThemeMode(preference);
    applyThemeAttribute(preference, nextResolved);
    syncNativeWindowTheme(preference);
    setResolved(nextResolved);
    if (preference !== 'system' || typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
      return;
    }
    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    const onChange = () => {
      const next = mq.matches ? 'dark' : 'light';
      applyThemeAttribute('system', next);
      syncNativeWindowTheme('system');
      setResolved(next);
    };
    mq.addEventListener('change', onChange);
    return () => mq.removeEventListener('change', onChange);
  }, [preference]);

  return {
    preference,
    resolved,
    tokens: getThemeTokenSnapshot(resolved),
  };
}
