import type {
  RideModuleContext,
  RideModuleSdk,
  RideThemeSnapshot,
  SyncedUiModule,
} from '@ride/sdk';
import { L1ModuleHost, type LoadedEsmModule } from './L1ModuleHost';
import { L2SandboxHost } from './L2SandboxHost';

export type { LoadedEsmModule };

export interface ModuleMountViewProps {
  mod: SyncedUiModule;
  sdk: RideModuleSdk;
  context: RideModuleContext;
  themeSnapshot: RideThemeSnapshot;
  isCompact: boolean;
  subPath?: string;
  loadL1Module?: (url: string) => Promise<LoadedEsmModule>;
}

export function ModuleMountView({
  mod,
  sdk,
  context,
  themeSnapshot,
  isCompact,
  subPath,
  loadL1Module,
}: ModuleMountViewProps) {
  if (mod.ui.trust === 'trusted' && mod.ui.mode === 'esm') {
    return (
      <L1ModuleHost
        mod={mod}
        sdk={sdk}
        subPath={subPath}
        loadModule={loadL1Module}
      />
    );
  }
  return (
    <L2SandboxHost
      mod={mod}
      sdk={sdk}
      context={context}
      themeSnapshot={themeSnapshot}
      isCompact={isCompact}
      subPath={subPath}
    />
  );
}
