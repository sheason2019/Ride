import { useEffect, useState } from 'react';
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
  }
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem('ride.theme', pref);
    }
  } catch {
    // ignore storage errors in restricted contexts
  }
}

export function useTheme(preference: ThemePreference) {
  const [resolved, setResolved] = useState<ResolvedThemeMode>(() => resolveThemeMode(preference));

  useEffect(() => {
    const nextResolved = resolveThemeMode(preference);
    applyThemeAttribute(preference, nextResolved);
    setResolved(nextResolved);
    if (preference !== 'system' || typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
      return;
    }
    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    const onChange = () => {
      const next = mq.matches ? 'dark' : 'light';
      applyThemeAttribute('system', next);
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
