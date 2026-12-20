import '../styles/module.css';
import { StrictMode, type ReactNode } from 'react';
import { createRoot } from 'react-dom/client';
import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import {
  applyRemainingInsets,
  createSandboxClientSdk,
  installNativeContextMenuGuard,
  setMediaStreamProxy,
  type RideModuleContext,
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
  render: (sdk: RideModuleSdk, context: RideModuleContext) => ReactNode,
): Promise<void> {
  installNativeContextMenuGuard();
  const sdk = await createSandboxClientSdk();
  const initialCtx = await sdk.context.get();

  applyRideStdTheme(sdk.theme.getSnapshot());
  sdk.theme.onChange(applyRideStdTheme);

  const platform = sdk.layout.getPlatform();
  sdk.layout.subscribeInsets(
    (insets, meta) => {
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

  if (!i18n.isInitialized) {
    await i18n.use(initReactI18next).init({
      resources: {
        en: { translation: en },
        zh: { translation: zh },
      },
      lng: normalizeLang(initialCtx.locale || sdk.layout.getLocale()),
      fallbackLng: 'en',
      interpolation: { escapeValue: false },
    });
  } else {
    await i18n.changeLanguage(normalizeLang(initialCtx.locale || sdk.layout.getLocale()));
  }

  sdk.context.subscribe((ctx) => {
    const next = normalizeLang(ctx.locale || sdk.layout.getLocale());
    if (i18n.language !== next) {
      void i18n.changeLanguage(next);
    }
  });

  if (platform === 'linux' && sdk.media?.streamInfo) {
    const proxy = await sdk.media.streamInfo().catch(() => null);
    setMediaStreamProxy(proxy);
  }

  const rootEl = document.getElementById('root');
  if (!rootEl) return;

  createRoot(rootEl).render(
    <StrictMode>
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <div className="relative flex h-full w-full flex-col overflow-hidden text-foreground">
              <div aria-hidden="true" className="ride-ambient-canvas" />
              {render(sdk, initialCtx)}
            </div>
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>
    </StrictMode>,
  );
}
