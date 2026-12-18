import { useCallback, useEffect, useMemo, useState, type ReactNode } from 'react';
import {
  Bot,
  FileText,
  Folder,
  Globe,
  Languages,
  LayoutGrid,
  Menu,
  MessageSquare,
  Monitor,
  Puzzle,
  Search,
  Server,
  Settings,
  Terminal,
  User,
  X,
} from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type {
  LocalePreference,
  NavigationRouteItem,
  NavigationStateSnapshot,
  PreferencesSnapshot,
  RideModuleSdk,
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

function renderRouteIcon(iconName?: string | null, size = 18): ReactNode {
  switch (iconName?.trim().toLowerCase()) {
    case 'chat':
    case 'message':
    case 'message-square':
      return <MessageSquare size={size} strokeWidth={1.75} />;
    case 'workspace':
    case 'grid':
    case 'layout-grid':
      return <LayoutGrid size={size} strokeWidth={1.75} />;
    case 'file':
    case 'file-text':
    case 'notes':
      return <FileText size={size} strokeWidth={1.75} />;
    case 'folder':
    case 'files':
      return <Folder size={size} strokeWidth={1.75} />;
    case 'terminal':
    case 'code':
      return <Terminal size={size} strokeWidth={1.75} />;
    case 'user':
    case 'person':
      return <User size={size} strokeWidth={1.75} />;
    case 'bot':
    case 'agent':
      return <Bot size={size} strokeWidth={1.75} />;
    case 'globe':
    case 'web':
    case 'server':
      return <Globe size={size} strokeWidth={1.75} />;
    case 'settings':
      return <Settings size={size} strokeWidth={1.75} />;
    default:
      return <Puzzle size={size} strokeWidth={1.75} />;
  }
}

function localizedRouteTitle(route: NavigationRouteItem, language: string): string {
  const base = language.split('-')[0];
  return route.titleI18n?.[language] ?? route.titleI18n?.[base] ?? route.title;
}

export interface ChatNavDrawerProps {
  sdk: RideModuleSdk;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}

const PANEL_ID = 'ride-chat-nav-drawer-panel';

export function ChatNavDrawer({ sdk, open, onOpenChange }: ChatNavDrawerProps) {
  const { t, i18n } = useTranslation();
  const [navState, setNavState] = useState<NavigationStateSnapshot | null>(null);
  const [prefs, setPrefs] = useState<PreferencesSnapshot | null>(null);
  const close = useCallback(() => onOpenChange(false), [onOpenChange]);

  useEffect(() => {
    let alive = true;
    let unsubNav: (() => void) | undefined;
    try {
      unsubNav = sdk.navigation.subscribeState?.((next) => {
        if (alive) setNavState(next);
      });
    } catch {
      void sdk.navigation
        .getState?.()
        .then((next) => {
          if (alive) setNavState(next);
        })
        .catch(() => {});
    }

    let unsubPrefs: (() => void) | undefined;
    try {
      unsubPrefs = sdk.preferences?.subscribe((next) => {
        if (alive) setPrefs(next);
      });
    } catch {
      // Preferences capability may not be granted on minimal hosts.
    }

    return () => {
      alive = false;
      unsubNav?.();
      unsubPrefs?.();
    };
  }, [sdk]);

  const { sidebarRoutes, settingsRoutes } = useMemo(() => {
    const routes = navState?.routes ?? [];
    return {
      sidebarRoutes: routes.filter((r) => r.placement === 'sidebar'),
      settingsRoutes: routes.filter((r) => r.placement === 'settings_tab'),
    };
  }, [navState]);

  const pendingBundleCount = navState?.pendingBundleCount ?? 0;
  const daemonReady = navState?.daemonReady ?? true;
  const connectionReady = navState?.connectionReady ?? daemonReady;
  const daemonLabel = navState?.daemonLabel || t('daemonLocal');

  const isRouteActive = (route: NavigationRouteItem): boolean =>
    navState?.activeNavKey === route.key || navState?.activeAppPath === route.appPath;

  const navigateRoute = (route: NavigationRouteItem) => {
    close();
    void sdk.navigation.navigateApp(route.appPath);
  };

  const renderRouteButton = (route: NavigationRouteItem) => {
    const active = isRouteActive(route);
    return (
      <button
        key={route.key}
        type="button"
        aria-current={active ? 'page' : undefined}
        data-testid={`nav-drawer-item-${route.key}`}
        onClick={() => navigateRoute(route)}
        className={cn(
          'ride-pressable-row flex h-10 cursor-pointer items-center gap-2.5 rounded-2xl px-3 text-left text-sm outline-none select-none focus-visible:ring-[3px] focus-visible:ring-ring/40',
          active
            ? 'bg-primary/14 font-medium text-primary hover:bg-primary/20 dark:bg-primary/22 dark:hover:bg-primary/28'
            : 'text-muted-foreground',
        )}
      >
        <span className="inline-flex shrink-0">{renderRouteIcon(route.icon, 18)}</span>
        <span className="truncate">{localizedRouteTitle(route, i18n.language)}</span>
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
        pendingBundleCount > 0 ? (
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
      <div className="flex items-center justify-between px-1 pt-1">
        <span className="flex items-center gap-2 text-base font-semibold tracking-tight">
          <span
            aria-hidden="true"
            className="glass-pane-cobalt inline-flex size-6 shrink-0 items-center justify-center rounded-md text-xs font-bold text-primary"
          >
            R
          </span>
          <span>Ride</span>
        </span>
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

      {sdk.navigation.openCommandPalette && (
        <button
          type="button"
          data-testid="nav-drawer-search"
          data-drawer-initial-focus=""
          onClick={() => {
            close();
            void sdk.navigation.openCommandPalette?.();
          }}
          className="ride-pressable-row flex h-10 shrink-0 cursor-pointer items-center gap-2 rounded-2xl bg-glass-control px-3 text-sm text-muted-foreground outline-none hover:bg-glass-control-hover hover:text-foreground focus-visible:ring-[3px] focus-visible:ring-ring/40"
        >
          <Search size={15} className="shrink-0" />
          <span className="flex-1 truncate text-left">{t('commandPaletteTitle')}</span>
          <span className="font-mono text-[11px]">⌘K</span>
        </button>
      )}

      <nav aria-label="Primary navigation" className="flex shrink-0 flex-col gap-1">
        {sidebarRoutes.map(renderRouteButton)}
        {settingsRoutes.length > 0 && (
          <>
            {sidebarRoutes.length > 0 && (
              <div aria-hidden="true" className="mx-1 my-0.5 shrink-0 border-t border-border/70" />
            )}
            {settingsRoutes.map(renderRouteButton)}
          </>
        )}
      </nav>

      <div aria-hidden="true" className="mx-1 shrink-0 border-t border-border/70" />

      <div className="flex shrink-0 items-center gap-1">
        <button
          type="button"
          onClick={() => {
            close();
            void sdk.navigation.navigateApp('/daemon');
          }}
          aria-label={t('daemonPageTitle')}
          data-testid="daemon-switch-btn"
          className="ride-pressable-row flex h-10 min-w-0 flex-1 cursor-pointer items-center gap-2 rounded-2xl px-3 text-sm font-medium outline-none focus-visible:ring-[3px] focus-visible:ring-ring/40"
        >
          <Server size={15} className="shrink-0 text-primary" />
          <span className="flex-1 truncate text-left">{daemonLabel}</span>
          {pendingBundleCount > 0 && (
            <span
              data-testid="nav-badge-daemon"
              className="inline-flex h-5 min-w-5 shrink-0 items-center justify-center rounded-full bg-amber-500 px-1.5 text-[11px] font-semibold text-white tabular-nums"
            >
              {pendingBundleCount}
            </span>
          )}
          <span
            aria-hidden="true"
            className={cn(
              'size-2 shrink-0 rounded-full',
              !daemonReady
                ? 'bg-muted-foreground/50'
                : connectionReady
                  ? 'bg-emerald-500'
                  : 'bg-amber-500',
            )}
          />
        </button>

        {prefs && sdk.preferences && (
          <Popover>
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
              surface="card"
              side="top"
              align="end"
              sideOffset={8}
              data-testid="drawer-preferences-popover"
              className="flex w-64 flex-col gap-3.5 border-0 p-3.5"
            >
              <PreferenceRadioGroup
                label={t('colorTheme')}
                headerIcon={<Monitor size={12} aria-hidden="true" />}
                value={prefs.theme}
                options={getThemeOptions(t)}
                testIdPrefix="drawer-pref-theme"
                onChange={(next) => void sdk.preferences?.setTheme(next)}
              />
              <PreferenceRadioGroup
                label={t('language')}
                headerIcon={<Languages size={12} aria-hidden="true" />}
                value={prefs.locale}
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
