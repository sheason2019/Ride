import { useCallback, type ReactNode } from 'react';
import { Languages, Menu, Monitor, Search, Server, Settings, X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { cn, IconButton, MorphDrawer, Popover, PopoverContent, PopoverTrigger } from '@ride/ui';
import type { ThemePreference } from '@ride/tokens';
import { PreferenceRadioGroup, getLocaleOptions, getThemeOptions } from '../components/PreferenceMenus';
import type { LocalePreference } from '../i18n';
import { useBackHandler } from '../state/backStack';
import type { NavDestination } from '../state/moduleRoutes';

export interface MorphNavItem {
  id: NavDestination;
  label: string;
  icon: ReactNode;
  /** Small count shown at the item's trailing edge; also lights the
   *  closed FAB's dot so a pending count is visible before opening. */
  badge?: number;
}

export interface MorphNavDrawerProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  navItems: MorphNavItem[];
  secondaryNavItems?: MorphNavItem[];
  activeNav: NavDestination | null;
  onSelectNav: (nav: NavDestination) => void;
  daemonLabel: string;
  daemonReady?: boolean;
  connectionReady?: boolean;
  pendingBundleCount?: number;
  onOpenDaemonPage: () => void;
  onOpenCommandPalette?: () => void;
  theme?: ThemePreference;
  locale?: LocalePreference;
  onChangeTheme?: (theme: ThemePreference) => void;
  onChangeLocale?: (locale: LocalePreference) => void;
}

const PANEL_ID = 'ride-nav-drawer-panel';

export function MorphNavDrawer({
  open,
  onOpenChange,
  navItems,
  secondaryNavItems = [],
  activeNav,
  onSelectNav,
  daemonLabel,
  daemonReady = true,
  connectionReady,
  pendingBundleCount = 0,
  onOpenDaemonPage,
  onOpenCommandPalette,
  theme,
  locale,
  onChangeTheme,
  onChangeLocale,
}: MorphNavDrawerProps) {
  const { t } = useTranslation();
  const isConnected = connectionReady ?? daemonReady;
  const close = useCallback(() => onOpenChange(false), [onOpenChange]);

  useBackHandler(() => {
    close();
    return true;
  }, open);

  const selectNav = (id: NavDestination) => {
    close();
    onSelectNav(id);
  };

  const hasPendingIndicator =
    pendingBundleCount > 0 ||
    navItems.some((item) => (item.badge ?? 0) > 0) ||
    secondaryNavItems.some((item) => (item.badge ?? 0) > 0);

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
        hasPendingIndicator ? (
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
          <img
            src="/ride-mark.png"
            alt=""
            aria-hidden="true"
            className="size-6 shrink-0 rounded-md bg-white object-cover ring-1 ring-border/70"
          />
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

      {onOpenCommandPalette && (
        <button
          type="button"
          data-testid="nav-drawer-search"
          data-drawer-initial-focus=""
          onClick={() => {
            close();
            onOpenCommandPalette();
          }}
          className="ride-pressable-row flex h-10 shrink-0 cursor-pointer items-center gap-2 rounded-2xl bg-glass-control px-3 text-sm text-muted-foreground outline-none hover:bg-glass-control-hover hover:text-foreground focus-visible:ring-[3px] focus-visible:ring-ring/40"
        >
          <Search size={15} className="shrink-0" />
          <span className="flex-1 truncate text-left">{t('commandPaletteTitle')}</span>
          <span className="font-mono text-[11px]">⌘K</span>
        </button>
      )}

      <nav aria-label="Primary navigation" className="flex shrink-0 flex-col gap-1">
        {navItems.map((item) => {
          const active = item.id === activeNav;
          return (
            <button
              key={item.id}
              type="button"
              aria-current={active ? 'page' : undefined}
              data-testid={`nav-drawer-item-${item.id}`}
              onClick={() => selectNav(item.id)}
              className={cn(
                'ride-pressable-row flex h-10 cursor-pointer items-center gap-2.5 rounded-2xl px-3 text-left text-sm outline-none select-none focus-visible:ring-[3px] focus-visible:ring-ring/40',
                active
                  ? 'bg-primary/14 font-medium text-primary hover:bg-primary/20 dark:bg-primary/22 dark:hover:bg-primary/28'
                  : 'text-muted-foreground',
              )}
            >
              <span className="inline-flex shrink-0">{item.icon}</span>
              <span className="truncate">{item.label}</span>
              {(item.badge ?? 0) > 0 && (
                <span
                  data-testid={`nav-badge-${item.id}`}
                  className="ml-auto inline-flex h-5 min-w-5 shrink-0 items-center justify-center rounded-full bg-amber-500 px-1.5 text-[11px] font-semibold text-white tabular-nums"
                >
                  {item.badge}
                </span>
              )}
            </button>
          );
        })}
        {secondaryNavItems.length > 0 && (
          <>
            {navItems.length > 0 && (
              <div aria-hidden="true" className="mx-1 my-0.5 shrink-0 border-t border-border/70" />
            )}
            {secondaryNavItems.map((item) => {
              const active = item.id === activeNav;
              return (
                <button
                  key={item.id}
                  type="button"
                  aria-current={active ? 'page' : undefined}
                  data-testid={`nav-drawer-item-${item.id}`}
                  onClick={() => selectNav(item.id)}
                  className={cn(
                    'ride-pressable-row flex h-10 cursor-pointer items-center gap-2.5 rounded-2xl px-3 text-left text-sm outline-none select-none focus-visible:ring-[3px] focus-visible:ring-ring/40',
                    active
                      ? 'bg-primary/14 font-medium text-primary dark:bg-primary/22'
                      : 'text-muted-foreground',
                  )}
                >
                  <span className="inline-flex shrink-0">{item.icon}</span>
                  <span className="truncate">{item.label}</span>
                </button>
              );
            })}
          </>
        )}
      </nav>

      <div aria-hidden="true" className="mx-1 shrink-0 border-t border-border/70" />

      <div className="flex shrink-0 items-center gap-1">
        <button
          type="button"
          onClick={() => {
            close();
            onOpenDaemonPage();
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
                : isConnected
                  ? 'bg-emerald-500'
                  : 'bg-amber-500',
            )}
          />
        </button>

        {theme && locale && onChangeTheme && onChangeLocale && (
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
              sideOffset={10}
              data-testid="drawer-preferences-popover"
              className="flex w-72 flex-col gap-4 border-0 p-4"
            >
              <PreferenceRadioGroup
                label={t('colorTheme')}
                headerIcon={<Monitor size={12} aria-hidden="true" />}
                value={theme}
                options={getThemeOptions(t)}
                testIdPrefix="drawer-theme"
                onChange={onChangeTheme}
              />
              <PreferenceRadioGroup
                label={t('language')}
                headerIcon={<Languages size={12} aria-hidden="true" />}
                value={locale}
                options={getLocaleOptions(t)}
                testIdPrefix="drawer-locale"
                onChange={onChangeLocale}
              />
            </PopoverContent>
          </Popover>
        )}
      </div>
    </MorphDrawer>
  );
}
