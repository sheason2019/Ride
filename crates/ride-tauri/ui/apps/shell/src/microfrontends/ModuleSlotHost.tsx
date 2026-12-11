import { useMemo } from 'react';
import type {
  ModuleUiSlot,
  RideModuleContext,
  RideThemeSnapshot,
  SyncedUiModule,
} from '@ride/sdk';
import { normalizeRoutePath } from '../state/moduleRoutes';
import { L2SandboxHost } from './L2SandboxHost';
import { useSandboxPool } from './SandboxPoolManager';

export interface ResolvedSlotEntry {
  mod: SyncedUiModule;
  slot: ModuleUiSlot;
  order: number;
}

export function collectSortedSlotEntries(
  uiModules: SyncedUiModule[],
  slotId: string,
): ResolvedSlotEntry[] {
  const entries: ResolvedSlotEntry[] = [];
  for (const mod of uiModules) {
    for (const slot of mod.ui.slots ?? []) {
      if (slot.slot_id !== slotId) continue;
      entries.push({
        mod,
        slot,
        order: slot.order ?? 100,
      });
    }
  }
  return entries.sort((a, b) => {
    if (a.order !== b.order) return a.order - b.order;
    if (a.mod.bundle !== b.mod.bundle) return a.mod.bundle < b.mod.bundle ? -1 : 1;
    if (a.mod.module !== b.mod.module) return a.mod.module < b.mod.module ? -1 : 1;
    if (a.slot.route !== b.slot.route) return a.slot.route < b.slot.route ? -1 : 1;
    return 0;
  });
}

export interface ModuleSlotHostProps {
  slotId: string;
  uiModules?: SyncedUiModule[];
  slotParams?: Record<string, unknown>;
  context?: RideModuleContext;
  themeSnapshot?: RideThemeSnapshot;
  isCompact?: boolean;
  className?: string;
}

export function ModuleSlotHost({
  slotId,
  uiModules: propModules,
  slotParams = {},
  context: propContext,
  themeSnapshot: propTheme,
  isCompact = false,
  className,
}: ModuleSlotHostProps) {
  const poolRuntime = useSandboxPool();
  const uiModules = propModules ?? poolRuntime?.uiModules ?? [];
  const env = poolRuntime?.manager.getEnvironment();
  const themeSnapshot = propTheme ?? env?.themeSnapshot ?? { mode: 'light', tokens: {} };
  const context =
    propContext ??
    env?.baseContext ?? {
      daemonUrl: '',
      daemonConnected: false,
      moduleIdentity: { bundle: '', module: '' },
      routePath: '/',
      routeParams: {},
      theme: themeSnapshot.mode,
      locale: env?.locale ?? 'en',
      nativeVibrancy: Boolean(themeSnapshot.nativeVibrancy),
      glassTier: themeSnapshot.glassTier,
    };

  const entries = useMemo(
    () => collectSortedSlotEntries(uiModules, slotId),
    [uiModules, slotId],
  );

  if (entries.length === 0) {
    return null;
  }

  return (
    <div
      data-testid={`module-slot-host-${slotId}`}
      className={className ?? 'flex flex-col gap-3'}
    >
      {entries.map((entry) => {
        const subPath = normalizeRoutePath(entry.slot.route);
        const scope = `slot:${slotId}:${entry.mod.bundle}/${entry.mod.module}:${subPath}`;
        return (
          <div
            key={scope}
            data-testid={`module-slot-item-${entry.mod.bundle}-${entry.mod.module}`}
            className="flex flex-col"
          >
            <L2SandboxHost
              scope={scope}
              className="min-h-[min(20rem,55dvh)]"
              mod={entry.mod}
              context={context}
              themeSnapshot={themeSnapshot}
              isCompact={isCompact}
              subPath={subPath}
              routeParams={slotParams}
            />
          </div>
        );
      })}
    </div>
  );
}
