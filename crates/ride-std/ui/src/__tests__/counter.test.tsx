import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RideMotionProvider, ToastProvider, TooltipProvider } from '@ride/ui';
import type { RideModuleSdk } from '@ride/sdk';
import stdEn from '../i18n/en.json';
import stdZh from '../i18n/zh.json';
import { CounterApp } from '../counter/CounterApp';

if (!i18n.isInitialized) {
  void i18n.use(initReactI18next).init({
    resources: {
      en: { translation: stdEn },
      zh: { translation: stdZh },
    },
    lng: 'zh',
    fallbackLng: 'en',
    interpolation: { escapeValue: false },
  });
}

function makeSdk() {
  const goBack = vi.fn().mockResolvedValue(undefined);
  const sdk: RideModuleSdk = {
    theme: {
      getSnapshot: () => ({ mode: 'light' }),
      onChange: () => () => {},
    },
    navigation: {
      navigateApp: vi.fn().mockResolvedValue(undefined),
      goBack,
    },
    layout: {
      getSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 }),
      getKeyboardHeight: () => 0,
      getWindowChromeTop: () => 0,
      isKeyboardAnimating: () => false,
      subscribeInsets: () => () => {},
      getPlatform: () => 'linux',
      getLocale: () => 'zh',
    },
  };
  return { sdk, goBack };
}

const origFetch = globalThis.fetch;

afterEach(() => {
  globalThis.fetch = origFetch;
});

describe('CounterApp MiniApp UI', () => {
  it('loads count, increments/decrements/resets via /api/counter, and returns via sdk.navigation.goBack', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let count = 3;

    globalThis.fetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input.toString();
      expect(url).toBe('/api/counter');
      if (init?.method === 'POST') {
        const body = JSON.parse(String(init.body ?? '{}')) as { op?: string };
        if (body.op === 'increment') count += 1;
        if (body.op === 'decrement') count -= 1;
        if (body.op === 'reset') count = 0;
      }
      return new Response(JSON.stringify({ count }), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    }) as unknown as typeof fetch;

    const { sdk, goBack } = makeSdk();
    render(
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <CounterApp sdk={sdk} />
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId('counter-value')).toHaveTextContent('3');
    });

    await user.click(screen.getByTestId('counter-increment-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('counter-value')).toHaveTextContent('4');
    });

    await user.click(screen.getByTestId('counter-decrement-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('counter-value')).toHaveTextContent('3');
    });

    await user.click(screen.getByTestId('counter-reset-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('counter-value')).toHaveTextContent('0');
    });
    expect(screen.getByTestId('counter-reset-btn')).toBeDisabled();

    await user.click(screen.getByTestId('top-fab-back'));
    expect(goBack).toHaveBeenCalledTimes(1);
  });
});
