import '../styles/module.css';
import { StrictMode, type ReactNode } from 'react';
import { createRoot } from 'react-dom/client';
import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import {
  createSandboxClientSdk,
  installNativeContextMenuGuard,
  setMediaStreamProxy,
  type RideModuleContext,
  type RideModuleSdk,
} from '@ride/sdk';
import { RideMotionProvider, ToastProvider, TooltipProvider } from '@ride/ui';
import en from '../i18n/en.json';
import zh from '../i18n/zh.json';

function normalizeLang(raw: string | undefined): 'en' | 'zh' {
  const lower = (raw ?? '').toLowerCase();
  return lower.startsWith('zh') ? 'zh' : 'en';
}

export async function mountRideModule(
  render: (sdk: RideModuleSdk, context: RideModuleContext) => ReactNode,
): Promise<void> {
  installNativeContextMenuGuard();
  const sdk = await createSandboxClientSdk();
  const initialCtx = await sdk.context.get();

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

  if (sdk.layout.getPlatform() === 'linux' && sdk.media?.streamInfo) {
    const proxy = await sdk.media.streamInfo().catch(() => null);
    setMediaStreamProxy(proxy);
  }

  const rootEl = document.getElementById('root');
  if (!rootEl) return;

  createRoot(rootEl).render(
    <StrictMode>
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>{render(sdk, initialCtx)}</ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>
    </StrictMode>,
  );
}
