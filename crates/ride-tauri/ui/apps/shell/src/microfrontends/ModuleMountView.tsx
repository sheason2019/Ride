import type {
  RideModuleContext,
  RideModuleSdk,
  RideThemeSnapshot,
  SyncedUiModule,
} from '@ride/sdk';
import { L2SandboxHost } from './L2SandboxHost';

export interface ModuleMountViewProps {
  mod: SyncedUiModule;
  sdk?: RideModuleSdk;
  context: RideModuleContext;
  themeSnapshot: RideThemeSnapshot;
  isCompact: boolean;
  subPath?: string;
  routeParams?: Record<string, unknown>;
  scope?: string;
}

export function ModuleMountView({
  mod,
  sdk,
  context,
  themeSnapshot,
  isCompact,
  subPath,
  routeParams,
  scope = 'module',
}: ModuleMountViewProps) {
  return (
    <L2SandboxHost
      mod={mod}
      sdk={sdk}
      context={context}
      themeSnapshot={themeSnapshot}
      isCompact={isCompact}
      subPath={subPath}
      routeParams={routeParams}
      scope={scope}
    />
  );
}
