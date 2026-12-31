import '../styles/module.css';
import { StrictMode, type ReactNode } from 'react';
import { createRoot } from 'react-dom/client';
import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import {
  applyRemainingInsets,
  connectHostBridge,
  type RideModuleSdk,
  type RideThemeSnapshot,
} from '@ride/sdk';
import { RideMotionProvider, ToastProvider, TooltipProvider } from '@ride/ui';
import en from '../i18n/en.json';
import zh from '../i18n/zh.json';

function normalizeLang(raw: string | undefined): 'en' | 'zh' {
  const lower = (raw ?? '').toLowerCase();
  return lower.startsWith('zh') ? 'zh' : 'en';
}

function applyRideStdTheme(snapshot: RideThemeSnapshot): void {
  const root = document.documentElement;
  if (!root) return;
  root.setAttribute('data-theme', snapshot.mode);
  root.classList.toggle('dark', snapshot.mode === 'dark');
  root.style.colorScheme = snapshot.mode;
  if (snapshot.nativeVibrancy) {
    root.dataset.nativeVibrancy = 'true';
  } else {
    delete root.dataset.nativeVibrancy;
  }
  const glassTier =
    snapshot.glassTier ?? (snapshot.nativeVibrancy ? 'native-vibrancy' : undefined);
  if (glassTier) {
    root.dataset.glassTier = glassTier;
  } else {
    delete root.dataset.glassTier;
  }
}

export async function mountRideModule(
  render: (sdk: RideModuleSdk) => ReactNode,
): Promise<void> {
  const sdk = connectHostBridge();

  applyRideStdTheme(sdk.theme.getSnapshot());
  sdk.theme.onChange(applyRideStdTheme);

  sdk.layout.subscribeInsets(
    (insets, meta) => {
      const platform = sdk.layout.getPlatform();
      applyRemainingInsets(
        insets,
        document.documentElement,
        meta.keyboardAnimating,
        meta.windowChromeTop,
      );
      const topBarOffset =
        meta.windowChromeTop > 0
          ? platform === 'macos'
            ? meta.windowChromeTop
            : meta.windowChromeTop + 12
          : 12;
      document.documentElement.style.setProperty('--ride-top-bar-offset', `${topBarOffset}px`);
      document.documentElement.style.setProperty('--ride-chrome-top', `${topBarOffset + 60}px`);
    },
    { includeAnimationFrames: true },
  );
  void sdk.layout.requestInsets?.().catch(() => {});

  if (!i18n.isInitialized) {
    await i18n.use(initReactI18next).init({
      resources: {
        en: { translation: en },
        zh: { translation: zh },
      },
      lng: normalizeLang(sdk.layout.getLocale()),
      fallbackLng: 'en',
      interpolation: { escapeValue: false },
    });
  } else {
    await i18n.changeLanguage(normalizeLang(sdk.layout.getLocale()));
  }

  sdk.layout.onLocaleChange?.((locale) => {
    const next = normalizeLang(locale);
    if (i18n.language !== next) {
      void i18n.changeLanguage(next);
    }
  });
  const latestLocale = normalizeLang(sdk.layout.getLocale());
  if (i18n.language !== latestLocale) {
    await i18n.changeLanguage(latestLocale);
  }

  const rootEl = document.getElementById('root');
  if (!rootEl) return;
  // Embedded sub-apps stay transparent by default to inherit the shell's
  // frosted-glass canvas; only paint a standalone ambient canvas when opened
  // directly outside the Ride shell iframe.
  const isStandalone = typeof window !== 'undefined' && window.self === window.top;

  createRoot(rootEl).render(
    <StrictMode>
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <div className="relative flex h-full w-full flex-col overflow-hidden text-foreground">
              {isStandalone && <div aria-hidden="true" className="ride-ambient-canvas" />}
              {render(sdk)}
            </div>
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>
    </StrictMode>,
  );
}
