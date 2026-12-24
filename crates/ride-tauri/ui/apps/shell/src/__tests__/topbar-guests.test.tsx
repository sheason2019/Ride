import { describe, expect, it } from 'vitest';
import type { RideModuleContext } from '@ride/sdk';
import type { SyncedUiModule } from '../state/hostTypes';
import { SandboxPoolManager } from '../microfrontends/SandboxPoolManager';

function guestContext(): RideModuleContext {
  return {
    centralConnected: true,
    moduleIdentity: { id: 'ghcr.io/sheason2019/ride-std-chat' },
    routePath: '/',
    routeParams: {},
    theme: 'light',
    locale: 'en',
    nativeVibrancy: false,
  };
}

describe('shell SandboxPoolManager guest context stamping', () => {
  it('stamps routePath and moduleIdentity onto the guest context', () => {
    const manager = new SandboxPoolManager(2, {
      themeSnapshot: { mode: 'light' },
      locale: 'en',
      baseContext: guestContext(),
      platform: 'android',
    });
    const ctx = manager.buildSlotContext({
      mod: {
        id: 'ghcr.io/sheason2019/ride-std-chat',
        storage_key: 'ride-std-chat',
      } as unknown as SyncedUiModule,
      subPath: '/chat',
      routeParams: {},
    });
    expect(ctx.routePath).toBe('/chat');
    expect(ctx.moduleIdentity).toEqual({
      id: 'ghcr.io/sheason2019/ride-std-chat',
      storageKey: 'ride-std-chat',
    });
    manager.dispose();
  });
});
