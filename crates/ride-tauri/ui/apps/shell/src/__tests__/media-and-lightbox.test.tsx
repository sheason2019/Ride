import { afterEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import { ImageLightbox } from '@ride/ui';
import {
  clearMediaUrlCache,
  fallbackMediaAssetUrl,
  resolveMediaAssetUrl,
  setMediaUrlResolver,
} from '@ride/sdk';
import { modAssetUrl } from '../state/hostApi';

afterEach(() => {
  setMediaUrlResolver(null);
  clearMediaUrlCache();
});

describe('Media asset URL schemes & ImageLightbox', () => {
  it('formats fallback asset URLs for native protocol-asset across platforms', () => {
    expect(fallbackMediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'linux')).toBe(
      'asset://agent-1/images/demo.mp4',
    );
    expect(fallbackMediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'macos')).toBe(
      'asset://agent-1/images/demo.mp4',
    );
    expect(fallbackMediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'ios')).toBe(
      'asset://agent-1/images/demo.mp4',
    );
    expect(fallbackMediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'windows')).toBe(
      'https://asset.localhost/agent-1/images/demo.mp4',
    );
    expect(fallbackMediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'android')).toBe(
      'https://asset.localhost/agent-1/images/demo.mp4',
    );
  });

  it('caches and deduplicates in-flight resolveMediaAssetUrl calls', async () => {
    const resolver = vi.fn(async (scope: string, rel: string) => `asset://resolved/${scope}/${rel}`);
    setMediaUrlResolver(resolver);

    const [a, b] = await Promise.all([
      resolveMediaAssetUrl('agent-1', 'asset:images/demo.png'),
      resolveMediaAssetUrl('agent-1', 'images/demo.png'),
    ]);
    expect(a).toBe('asset://resolved/agent-1/images/demo.png');
    expect(b).toBe('asset://resolved/agent-1/images/demo.png');
    expect(resolver).toHaveBeenCalledTimes(1);

    const c = await resolveMediaAssetUrl('agent-1', 'asset:images/demo.png');
    expect(c).toBe('asset://resolved/agent-1/images/demo.png');
    expect(resolver).toHaveBeenCalledTimes(1);
  });

  it('follows the tauri.localhost page protocol for custom-scheme URLs (http dev vs https release)', () => {
    expect(
      fallbackMediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'android', 'http://tauri.localhost'),
    ).toBe('http://asset.localhost/agent-1/images/demo.mp4');
    expect(
      modAssetUrl('ride-std-chat_key', 'index.html', 'android', 'v1', 'http://tauri.localhost'),
    ).toBe('http://ride-mod.localhost/ride-std-chat_key/index.html?v=v1');
    expect(
      fallbackMediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'android', 'https://tauri.localhost'),
    ).toBe('https://asset.localhost/agent-1/images/demo.mp4');
    expect(
      modAssetUrl(
        'ride-std-workspace_key',
        'index.html',
        'windows',
        null,
        'https://tauri.localhost',
      ),
    ).toBe('https://ride-mod.localhost/ride-std-workspace_key/index.html');
    expect(
      modAssetUrl('ride-std-chat_key', 'index.html', 'macos', null, 'http://tauri.localhost'),
    ).toBe('ride-mod://ride-std-chat_key/index.html');
    expect(
      modAssetUrl(
        'ride-std-chat_key',
        'index.html',
        'android',
        null,
        'http://tauri.localhost.evil.example',
      ),
    ).toBe('https://ride-mod.localhost/ride-std-chat_key/index.html');
  });

  it('supports ImageLightbox zoom controls, keyboard +/-/0 shortcuts, and Esc dismissal', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const onClose = vi.fn();

    render(
      <ImageLightbox
        image={{ src: 'asset://agent-1/shot.png', alt: 'Screenshot' }}
        onClose={onClose}
      />,
    );

    expect(screen.getByTestId('image-lightbox')).toBeInTheDocument();
    expect(screen.getByText('100%')).toBeInTheDocument();

    await user.click(screen.getByTestId('lightbox-zoom-in'));
    expect(screen.getByText('125%')).toBeInTheDocument();

    fireEvent.keyDown(window, { key: '+' });
    expect(screen.getByText('150%')).toBeInTheDocument();

    fireEvent.keyDown(window, { key: '0' });
    expect(screen.getByText('100%')).toBeInTheDocument();

    await user.click(screen.getByTestId('lightbox-zoom-out'));
    expect(screen.getByText('75%')).toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
