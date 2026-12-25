import { useCallback, useEffect, useState } from 'react';
import {
  Globe,
  Languages,
  LayoutGrid,
  Menu,
  Monitor,
  Server,
  Settings,
  X,
} from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type {
  LocalePreference,
  NavigationEntryItem,
  NavigationStateSnapshot,
  RideModuleSdk,
  RideShellPreferences,
  ThemePreference,
} from '@ride/sdk';
import {
  IconButton,
  MorphDrawer,
  Popover,
  PopoverContent,
  PopoverTrigger,
  PreferenceRadioGroup,
  cn,
  getLocaleOptions,
  getThemeOptions,
} from '@ride/ui';

export interface ChatNavDrawerProps {
  sdk: RideModuleSdk;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  configActive?: boolean;
  onOpenModuleConfig?: (section?: string) => void;
  miniAppsActive?: boolean;
  onOpenMiniApps?: () => void;
}

const PANEL_ID = 'ride-chat-nav-drawer-panel';

export function ChatNavDrawer({
  sdk,
  open,
  onOpenChange,
  configActive = false,
  onOpenModuleConfig,
  miniAppsActive = false,
  onOpenMiniApps,
}: ChatNavDrawerProps) {
  const { t } = useTranslation();
  const [navState, setNavState] = useState<NavigationStateSnapshot | null>(null);
  const [preferences, setPreferences] = useState<RideShellPreferences | null>(null);
  const close = useCallback(() => onOpenChange(false), [onOpenChange]);

  useEffect(() => {
    let alive = true;
    const initialNav = sdk.navigation.getState?.() ?? null;
    if (initialNav) {
      setNavState(initialNav);
    }
    const unsubNav = sdk.navigation.subscribeState?.((next) => {
      if (alive) setNavState(next);
    });

    const unsubPreferences = sdk.preferences?.subscribe((next) => {
      if (alive) setPreferences(next);
    });

    return () => {
      alive = false;
      unsubNav?.();
      unsubPreferences?.();
    };
  }, [sdk]);

  const entries = navState?.entries ?? [];
  const pendingModuleCount = navState?.pendingModuleCount ?? 0;
  const centralReady = navState?.centralReady ?? true;
  const connectionReady = navState?.connectionReady ?? centralReady;
  const centralLabel = navState?.centralLabel || t('centralLocal');

  const isEntryActive = (entry: NavigationEntryItem): boolean =>
    navState?.activeModuleId === entry.moduleId || navState?.activeAppPath === entry.appPath;

  const navigateEntry = (entry: NavigationEntryItem) => {
    close();
    void sdk.navigation.navigateApp(entry.appPath);
  };

  const renderEntryButton = (entry: NavigationEntryItem) => {
    const active = isEntryActive(entry);
    return (
      <button
        key={entry.moduleId}
        type="button"
        aria-current={active ? 'page' : undefined}
        data-testid={`nav-drawer-item-${entry.moduleId}`}
        onClick={() => navigateEntry(entry)}
        className={cn(
          'ride-pressable-row flex h-10 cursor-pointer items-center gap-2.5 rounded-2xl px-3 text-left text-sm outline-none select-none focus-visible:ring-[3px] focus-visible:ring-ring/40',
          active
            ? 'bg-primary/14 font-medium text-primary hover:bg-primary/20 dark:bg-primary/22 dark:hover:bg-primary/28'
            : 'text-muted-foreground',
        )}
      >
        <span className="inline-flex shrink-0">
          <Globe size={18} strokeWidth={1.75} />
        </span>
        <span className="truncate">{entry.label}</span>
      </button>
    );
  };

  return (
    <MorphDrawer
      open={open}
      onOpenChange={onOpenChange}
      side="left"
      panelId={PANEL_ID}
      ariaLabel="Ride"
      triggerLabel={t('expandSidebar')}
      triggerIcon={<Menu size={20} strokeWidth={1.75} />}
      triggerIndicator={
        pendingModuleCount > 0 ? (
          <span
            aria-hidden="true"
            data-testid="top-fab-pending-dot"
            className="absolute top-1.5 right-1.5 size-2.5 rounded-full bg-amber-500 ring-2 ring-background"
          />
        ) : undefined
      }
      testIds={{
        scrim: 'nav-drawer-scrim',
        panel: 'nav-drawer-panel',
        trigger: 'top-fab-drawer-trigger',
        content: 'nav-drawer-content',
      }}
    >
      <div className="flex items-center justify-between pl-3">
        <span className="text-base font-semibold tracking-tight">Ride</span>
        <IconButton
          variant="tonal"
          size="sm"
          label={t('close')}
          data-testid="nav-drawer-close"
          onClick={close}
          className="rounded-full"
        >
          <X size={16} />
        </IconButton>
      </div>

      <nav aria-label="Primary navigation" className="flex shrink-0 flex-col gap-1">
        {entries.map(renderEntryButton)}
        {onOpenMiniApps && (
          <button
            type="button"
            aria-current={miniAppsActive ? 'page' : undefined}
            data-testid="nav-drawer-miniapps"
            onClick={() => {
              close();
              onOpenMiniApps();
            }}
            className={cn(
              'ride-pressable-row flex h-10 cursor-pointer items-center gap-2.5 rounded-2xl px-3 text-left text-sm outline-none select-none focus-visible:ring-[3px] focus-visible:ring-ring/40',
              miniAppsActive
                ? 'bg-primary/14 font-medium text-primary hover:bg-primary/20 dark:bg-primary/22 dark:hover:bg-primary/28'
                : 'text-muted-foreground',
            )}
          >
            <span className="inline-flex shrink-0">
              <LayoutGrid size={18} strokeWidth={1.75} />
            </span>
            <span className="truncate">{t('miniApps')}</span>
          </button>
        )}
        {onOpenModuleConfig && (
          <button
            type="button"
            aria-current={configActive ? 'page' : undefined}
            data-testid="nav-drawer-module-config"
            onClick={() => {
              close();
              onOpenModuleConfig();
            }}
            className={cn(
              'ride-pressable-row flex h-10 cursor-pointer items-center gap-2.5 rounded-2xl px-3 text-left text-sm outline-none select-none focus-visible:ring-[3px] focus-visible:ring-ring/40',
              configActive
                ? 'bg-primary/14 font-medium text-primary hover:bg-primary/20 dark:bg-primary/22 dark:hover:bg-primary/28'
                : 'text-muted-foreground',
            )}
          >
            <span className="inline-flex shrink-0">
              <Settings size={18} strokeWidth={1.75} />
            </span>
            <span className="truncate">{t('moduleSettings')}</span>
          </button>
        )}
      </nav>

      <div aria-hidden="true" className="mx-1 shrink-0 border-t border-glass-lead-line-subtle" />

      <div className="flex shrink-0 items-center gap-1">
        <button
          type="button"
          onClick={() => {
            close();
            void sdk.navigation.navigateApp('/central');
          }}
          aria-label={t('centralPageTitle')}
          data-testid="central-switch-btn"
          className="ride-pressable-row flex h-10 min-w-0 flex-1 cursor-pointer items-center gap-2.5 rounded-2xl px-3 text-sm font-medium outline-none focus-visible:ring-[3px] focus-visible:ring-ring/40"
        >
          <span className="inline-flex size-[18px] shrink-0 items-center justify-center text-primary">
            <Server size={18} strokeWidth={1.75} />
          </span>
          <span className="flex-1 truncate text-left">{centralLabel}</span>
          {pendingModuleCount > 0 && (
            <span
              data-testid="nav-badge-central"
              className="inline-flex h-5 min-w-5 shrink-0 items-center justify-center rounded-full bg-amber-500 px-1.5 text-[11px] font-semibold text-white tabular-nums"
            >
              {pendingModuleCount}
            </span>
          )}
          <span
            aria-hidden="true"
            className={cn(
              'size-2 shrink-0 rounded-full',
              !centralReady
                ? 'bg-muted-foreground/50'
                : connectionReady
                  ? 'bg-emerald-500'
                  : 'bg-amber-500',
            )}
          />
        </button>

        {preferences && sdk.preferences && (
          <Popover modal>
            <PopoverTrigger
              render={
                <IconButton
                  variant="tonal"
                  size="sm"
                  label={t('appSettings')}
                  data-testid="drawer-preferences-btn"
                  className="shrink-0 rounded-full"
                >
                  <Settings size={15} />
                </IconButton>
              }
            />
            <PopoverContent
              surface="drawer"
              side="top"
              align="end"
              sideOffset={8}
              data-testid="drawer-preferences-popover"
              className="flex w-64 flex-col gap-3.5 border-0 p-3.5"
            >
              <PreferenceRadioGroup
                label={t('colorTheme')}
                headerIcon={<Monitor size={12} aria-hidden="true" />}
                value={preferences.theme}
                options={getThemeOptions(t)}
                testIdPrefix="drawer-pref-theme"
                onChange={(next) => void sdk.preferences?.setTheme(next as ThemePreference)}
              />
              <PreferenceRadioGroup
                label={t('language')}
                headerIcon={<Languages size={12} aria-hidden="true" />}
                value={preferences.locale}
                options={getLocaleOptions(t, true)}
                testIdPrefix="drawer-pref-locale"
                onChange={(next) => void sdk.preferences?.setLocale(next as LocalePreference)}
              />
            </PopoverContent>
          </Popover>
        )}
      </div>
    </MorphDrawer>
  );
}
