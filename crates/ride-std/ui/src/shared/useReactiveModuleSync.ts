import { useEffect, useRef } from 'react';
import type { RideModuleSdk } from '@ride/sdk';

export function useReactiveModuleSync(
  sdk: RideModuleSdk,
  externalRevision: string | undefined,
  onSync: () => void,
): void {
  const onSyncRef = useRef(onSync);
  onSyncRef.current = onSync;

  const initialNav = sdk.navigation.getState?.();
  const lastNavSigRef = useRef<string | null>(
    initialNav ? `${initialNav.connectionReady}:${initialNav.modulesSignature ?? ''}` : null,
  );
  useEffect(() => {
    if (!sdk.navigation.subscribeState) return;
    return sdk.navigation.subscribeState((state) => {
      const sig = `${state.connectionReady}:${state.modulesSignature ?? ''}`;
      if (lastNavSigRef.current === sig) return;
      lastNavSigRef.current = sig;
      if (state.connectionReady) {
        onSyncRef.current();
      }
    });
  }, [sdk]);

  const lastExtRevRef = useRef(externalRevision);
  useEffect(() => {
    if (lastExtRevRef.current === externalRevision) return;
    lastExtRevRef.current = externalRevision;
    onSyncRef.current();
  }, [externalRevision]);
}
