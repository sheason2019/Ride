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
  RideModuleSdk,
  SharedStateMap,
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
  configActive?: boolean;
  onOpenModuleConfig?: (section?: string) => void;
}

const PANEL_ID = 'ride-chat-nav-drawer-panel';

export function ChatNavDrawer({
  sdk,
  open,
  onOpenChange,
  configActive = false,
  onOpenModuleConfig,
}: ChatNavDrawerProps) {
  const { t, i18n } = useTranslation();
  const [navState, setNavState] = useState<NavigationStateSnapshot | null>(null);
  const [sharedState, setSharedState] = useState<SharedStateMap | null>(null);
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

    const unsubState = sdk.state?.subscribe((next) => {
      if (alive) setSharedState(next);
    });

    return () => {
      alive = false;
      unsubNav?.();
      unsubState?.();
    };
  }, [sdk]);

  const { sidebarRoutes, settingsRoutes } = useMemo(() => {
    const routes = navState?.routes ?? [];
    return {
      sidebarRoutes: routes.filter((r) => r.placement === 'sidebar'),
      settingsRoutes: routes.filter((r) => r.placement === 'settings_tab'),
    };
  }, [navState]);

  const pendingModuleCount = navState?.pendingModuleCount ?? 0;
  const centralReady = navState?.centralReady ?? true;
  const connectionReady = navState?.connectionReady ?? centralReady;
  const centralLabel = navState?.centralLabel || t('centralLocal');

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
      <div className="flex items-center justify-between px-1 pt-1">
        <span className="px-2 text-base font-semibold tracking-tight">Ride</span>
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
        {sidebarRoutes.map(renderRouteButton)}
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
        {settingsRoutes.length > 0 && (
          <>
            {sidebarRoutes.length > 0 && (
              <div aria-hidden="true" className="mx-1 my-0.5 shrink-0 border-t border-glass-lead-line-subtle" />
            )}
            {settingsRoutes.map(renderRouteButton)}
          </>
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
          className="ride-pressable-row flex h-10 min-w-0 flex-1 cursor-pointer items-center gap-2 rounded-2xl px-3 text-sm font-medium outline-none focus-visible:ring-[3px] focus-visible:ring-ring/40"
        >
          <Server size={15} className="shrink-0 text-primary" />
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

        {sharedState && sdk.state && (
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
                value={
                  sharedState.theme === 'light' || sharedState.theme === 'dark'
                    ? (sharedState.theme as ThemePreference)
                    : 'system'
                }
                options={getThemeOptions(t)}
                testIdPrefix="drawer-pref-theme"
                onChange={(next) => void sdk.state?.set('theme', next)}
              />
              <PreferenceRadioGroup
                label={t('language')}
                headerIcon={<Languages size={12} aria-hidden="true" />}
                value={
                  sharedState.locale === 'en' || sharedState.locale === 'zh'
                    ? (sharedState.locale as LocalePreference)
                    : 'system'
                }
                options={getLocaleOptions(t, true)}
                testIdPrefix="drawer-pref-locale"
                onChange={(next) => void sdk.state?.set('locale', next as LocalePreference)}
              />
            </PopoverContent>
          </Popover>
        )}
      </div>
    </MorphDrawer>
  );
}
