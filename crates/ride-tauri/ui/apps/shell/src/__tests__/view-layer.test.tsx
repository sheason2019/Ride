import { describe, expect, it, vi } from 'vitest';
import { act, render, screen, waitFor } from '@testing-library/react';
import { RideMotionProvider, ViewLayer } from '@ride/ui';
import { ModuleFrame } from '../components/ModuleFrame';
import type { SyncedUiModule } from '../state/hostApi';

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

function layer(active: boolean) {
  return (
    <ViewLayer active={active} testId="layer">
      <div>Body</div>
    </ViewLayer>
  );
}

describe('ViewLayer gone state', () => {
  it('clears the hidden state whenever the layer becomes shown again', async () => {
    const { rerender } = render(layer(false));
    expect(screen.getByTestId('layer').style.visibility).toBe('hidden');

    rerender(layer(true));
    await waitFor(() => expect(screen.getByTestId('layer').style.visibility).toBe('visible'));
    expect(screen.getByTestId('layer')).toHaveAttribute('data-view-active', 'true');

    rerender(layer(false));
    await sleep(400);
    await waitFor(() => expect(screen.getByTestId('layer').style.visibility).toBe('hidden'));

    rerender(layer(true));
    await waitFor(() => expect(screen.getByTestId('layer').style.visibility).toBe('visible'));
  });

  it('stays visible after rapid hide/show toggles inside the exit window', async () => {
    const { rerender } = render(layer(true));
    expect(screen.getByTestId('layer').style.visibility).toBe('visible');

    for (let i = 0; i < 3; i++) {
      rerender(layer(false));
      await sleep(30);
      rerender(layer(true));
      await sleep(30);
    }

    await waitFor(() => expect(screen.getByTestId('layer').style.visibility).toBe('visible'));
    await sleep(400);
    expect(screen.getByTestId('layer').style.visibility).toBe('visible');
    expect(screen.getByTestId('layer')).toHaveAttribute('data-view-active', 'true');
    expect(screen.getByTestId('layer')).not.toHaveAttribute('inert');
  });

  it('recovers a stalled opacity: 0 layer once the enter window settles', async () => {
    // Rendering without a MotionProvider leaves m.div without a VisualElement,
    // mimicking a stalled WAAPI/RAF enter commit at opacity: 0.
    const { rerender } = render(layer(false));
    const el = screen.getByTestId('layer');
    expect(el.style.opacity).toBe('0');

    rerender(layer(true));
    await waitFor(
      () => {
        expect(el.style.visibility).toBe('visible');
        expect(el.style.opacity).toBe('1');
      },
      { timeout: 1000 },
    );
  });

  it('reveals ModuleFrame when the guest sends ride:ready even if iframe onLoad has not fired yet', async () => {
    const mod: SyncedUiModule = {
      id: 'ghcr.io/sheason2019/ride-std-chat',
      storage_key: 'ride-std-chat',
      version: '0.1.2-rc.2',
      ui_sha256: 'sha-chat',
      origin_url: 'http://ride-std-chat.localhost:41000',
      host_role: 'peer',
    };
    render(
      <RideMotionProvider>
        <ModuleFrame
          mod={mod}
          active
          themeSnapshot={{ mode: 'light', nativeVibrancy: true, glassTier: 'native-vibrancy' }}
          locale="zh"
        />
      </RideMotionProvider>,
    );

    const slot = screen.getByTestId('module-frame-slot-ride-std-chat');
    const iframe = screen.getByTestId('module-frame-iframe-ride-std-chat') as HTMLIFrameElement;
    const mockGuestWindow = { postMessage: vi.fn() } as unknown as Window;
    Object.defineProperty(iframe, 'contentWindow', {
      configurable: true,
      get: () => mockGuestWindow,
    });

    expect(slot.style.visibility).toBe('hidden');
    expect(slot.style.opacity).toBe('0');

    act(() => {
      window.dispatchEvent(
        new MessageEvent('message', {
          origin: 'http://ride-std-chat.localhost:41000',
          source: mockGuestWindow,
          data: { type: 'ride:ready' },
        }),
      );
    });

    await waitFor(() => {
      expect(slot).toHaveAttribute('data-view-shown', 'true');
      expect(slot.style.visibility).toBe('visible');
      expect(slot.style.opacity).toBe('1');
    });
  });
});
