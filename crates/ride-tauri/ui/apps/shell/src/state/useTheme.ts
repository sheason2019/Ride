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

export function applyThemeAttribute(pref: ThemePreference) {
  if (typeof document !== 'undefined') {
    document.documentElement.setAttribute('data-theme', pref);
  }
}

export function useTheme(preference: ThemePreference) {
  const [resolved, setResolved] = useState<ResolvedThemeMode>(() => resolveThemeMode(preference));

  useEffect(() => {
    applyThemeAttribute(preference);
    setResolved(resolveThemeMode(preference));
    if (preference !== 'system' || typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
      return;
    }
    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    const onChange = () => setResolved(mq.matches ? 'dark' : 'light');
    mq.addEventListener('change', onChange);
    return () => mq.removeEventListener('change', onChange);
  }, [preference]);

  return {
    preference,
    resolved,
    tokens: getThemeTokenSnapshot(resolved),
  };
}
