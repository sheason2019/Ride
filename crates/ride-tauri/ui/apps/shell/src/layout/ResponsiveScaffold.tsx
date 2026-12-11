import { useEffect, useMemo, useState, type CSSProperties, type ReactNode } from 'react';
import {
  Bot,
  FileText,
  Folder,
  Globe,
  LayoutGrid,
  Menu,
  MessageSquare,
  Monitor,
  Moon,
  PanelLeftClose,
  PanelLeftOpen,
  Puzzle,
  Search,
  Server,
  Settings,
  Sun,
  Terminal,
  User,
} from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  IconButton,
  Sheet,
  SheetContent,
  SheetHeader,
  SheetTitle,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
  cn,
} from '@ride/ui';
import type { SyncedUiModule } from '@ride/sdk';
import type { ThemePreference } from '@ride/tokens';
import { LocaleMenu, ThemeMenu } from '../components/PreferenceMenus';
import { useBackHandler } from '../state/backStack';
import type { LocalePreference } from '../i18n';
import {
  collectSortedModuleRoutes,
  resolveLocalizedTitle,
  type NavDestination,
} from '../state/moduleRoutes';
import { isExpandedClass, type Breakpoint } from '../state/useBreakpoint';
import {
  DesktopTitlebar,
  MacTrafficLightSpacer,
  useDesktopWindowChrome,
} from './DesktopWindowChrome';

export function renderModuleIcon(iconName?: string | null, size = 18): ReactNode {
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
      return <Globe size={size} strokeWidth={1.75} />;
    case 'settings':
      return <Settings size={size} strokeWidth={1.75} />;
    default:
      return <Puzzle size={size} strokeWidth={1.75} />;
  }
}

export interface ResponsiveScaffoldProps {
  breakpoint: Breakpoint;
  activeNav: NavDestination;
  onSelectNav: (nav: NavDestination) => void;
  sidebarExpanded: boolean;
  onToggleSidebar: () => void;
  theme: ThemePreference;
  onChangeTheme: (theme: ThemePreference) => void;
  locale: LocalePreference;
  onChangeLocale: (locale: LocalePreference) => void;
  daemonLabel: string;
  daemonReady?: boolean;
  connectionReady?: boolean;
  onOpenDaemonPage: () => void;
  uiModules?: SyncedUiModule[];
  onOpenCommandPalette?: () => void;
  children: ReactNode;
}

export function ResponsiveScaffold({
  breakpoint,
  activeNav,
  onSelectNav,
  sidebarExpanded,
  onToggleSidebar,
  theme,
  onChangeTheme,
  locale,
  onChangeLocale,
  daemonLabel,
  daemonReady = true,
  connectionReady,
  onOpenDaemonPage,
  uiModules = [],
  onOpenCommandPalette,
  children,
}: ResponsiveScaffoldProps) {
  const { t, i18n } = useTranslation();
  const isCompact = breakpoint === 'compact';
  const canExpandRail = isExpandedClass(breakpoint);
  const railExpanded = canExpandRail && sidebarExpanded;
  const { isMacOverlay, isCustomChrome, windowState } = useDesktopWindowChrome();
  const isConnected = connectionReady ?? daemonReady;

  const [mobileDrawerOpen, setMobileDrawerOpen] = useState(false);

  useBackHandler(
    () => {
      setMobileDrawerOpen(false);
      return true;
    },
    mobileDrawerOpen,
  );

  useEffect(() => {
    if (!canExpandRail) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'b') {
        e.preventDefault();
        onToggleSidebar();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [canExpandRail, onToggleSidebar]);

  const sidebarModuleRoutes = useMemo(
    () =>
      collectSortedModuleRoutes(uiModules, 'sidebar').map((r) => ({
        id: r.key as NavDestination,
        label: resolveLocalizedTitle(r.title, r.titleI18n, i18n.language),
        icon: renderModuleIcon(r.icon, 18),
      })),
    [uiModules, i18n.language],
  );

  const navItems: Array<{ id: NavDestination; label: string; icon: ReactNode }> = [
    ...sidebarModuleRoutes,
    { id: 'settings', label: t('navSettings'), icon: <Settings size={18} strokeWidth={1.75} /> },
  ];

  const ThemeIcon = theme === 'dark' ? Moon : theme === 'light' ? Sun : Monitor;

  return (
    <div
      data-breakpoint={breakpoint}
      data-fullscreen={windowState.fullscreen ? 'true' : 'false'}
      className="relative flex h-full w-full flex-col overflow-hidden text-foreground"
    >
      {isCustomChrome && <DesktopTitlebar windowState={windowState} />}

      <div className={cn('flex min-h-0 flex-1 w-full', isCompact ? 'flex-col' : 'flex-row')}>
        {!isCompact && (
          <aside
            aria-label="Primary navigation"
            data-testid="navigation-rail"
            data-expanded={railExpanded ? 'true' : 'false'}
            className="glass-pane-cobalt relative z-20 flex shrink-0 flex-col border-y-0 border-l-0 transition-[width] duration-200 ease-out overflow-hidden"
            style={{
              width: railExpanded
                ? 'calc(268px + var(--inset-left, 0px))'
                : 'calc(68px + var(--inset-left, 0px))',
              paddingTop:
                isMacOverlay && !windowState.fullscreen
                  ? '0px'
                  : 'calc(12px + var(--inset-top, 0px))',
              paddingBottom: 'calc(12px + var(--inset-bottom, 0px))',
              paddingLeft: 'var(--inset-left, 0px)',
            }}
          >
            {/* The rail padding itself consumes top/bottom/left (top stays
                unconsumed under the Mac overlay); zero them for the subtree
                so no nested layer pads the same inset twice. The additive
                constants keep this on the variable contract, not <SafeArea>,
                whose max(minimum, inset) cannot express constant + inset. */}
            <div
              data-slot="rail-inset-consumer"
              className="contents"
              style={
                {
                  ...(isMacOverlay && !windowState.fullscreen
                    ? {}
                    : { '--inset-top': '0px' }),
                  '--inset-bottom': '0px',
                  '--inset-left': '0px',
                } as CSSProperties
              }
            >
            {isMacOverlay && !windowState.fullscreen && <MacTrafficLightSpacer />}

            <div
              data-testid="rail-header"
              className={cn(
                'flex h-10 shrink-0 items-center px-3',
                railExpanded ? 'justify-between' : 'justify-center',
              )}
            >
              {railExpanded && (
                <span className="flex items-center gap-2 px-1 text-base font-semibold tracking-tight text-foreground">
                  <img
                    src="/ride-mark.png"
                    alt=""
                    aria-hidden="true"
                    className="size-5 shrink-0 rounded-md bg-white object-cover ring-1 ring-border/70"
                  />
                  <span>Ride</span>
                </span>
              )}
              {canExpandRail && (
                <Tooltip>
                  <TooltipTrigger
                    render={
                      <IconButton
                        label={railExpanded ? t('collapseSidebar') : t('expandSidebar')}
                        onClick={onToggleSidebar}
                        data-testid="rail-toggle-btn"
                        className="size-8 rounded-lg"
                      >
                        {railExpanded ? <PanelLeftClose size={17} /> : <PanelLeftOpen size={17} />}
                      </IconButton>
                    }
                  />
                  <TooltipContent side="right">
                    {railExpanded ? t('collapseSidebar') : t('expandSidebar')}
                  </TooltipContent>
                </Tooltip>
              )}
            </div>

            {onOpenCommandPalette && (
              <div className={cn('mt-2 flex flex-col gap-1.5 px-2.5 shrink-0', !railExpanded && 'items-center')}>
                {railExpanded ? (
                  <Tooltip>
                    <TooltipTrigger
                      render={
                        <IconButton
                          label={t('commandPaletteTitle')}
                          variant="glass"
                          onClick={onOpenCommandPalette}
                          className="h-8 w-full justify-between rounded-xl px-3"
                        >
                          <span className="inline-flex items-center gap-2 text-xs text-muted-foreground">
                            <Search size={14} />
                            <span>{t('commandPaletteTitle')}</span>
                          </span>
                          <span className="font-mono text-[11px] text-muted-foreground">⌘K</span>
                        </IconButton>
                      }
                    />
                    <TooltipContent side="right">⌘K</TooltipContent>
                  </Tooltip>
                ) : (
                  <Tooltip>
                    <TooltipTrigger
                      render={
                        <IconButton
                          label={t('commandPaletteTitle')}
                          variant="glass"
                          onClick={onOpenCommandPalette}
                          className="size-9 rounded-xl"
                        >
                          <Search size={16} />
                        </IconButton>
                      }
                    />
                    <TooltipContent side="right">⌘K</TooltipContent>
                  </Tooltip>
                )}
              </div>
            )}

            <nav className="mt-3 flex shrink-0 flex-col gap-1 px-2.5">
              {navItems.map((item) => {
                const active = item.id === activeNav;
                return (
                  <button
                    key={item.id}
                    type="button"
                    aria-current={active ? 'page' : undefined}
                    onClick={() => onSelectNav(item.id)}
                    title={railExpanded ? undefined : item.label}
                    className={cn(
                      'flex items-center rounded-xl text-sm transition-all duration-150 outline-none select-none cursor-pointer focus-visible:ring-[3px] focus-visible:ring-ring/40',
                      railExpanded
                        ? 'h-9 justify-start gap-2.5 px-3'
                        : 'mx-auto size-10 justify-center',
                      active
                        ? 'bg-primary/14 font-medium text-primary dark:bg-primary/22'
                        : 'text-muted-foreground hover:bg-accent/65 hover:text-foreground',
                    )}
                  >
                    <span className="inline-flex shrink-0">{item.icon}</span>
                    {railExpanded && <span className="truncate">{item.label}</span>}
                  </button>
                );
              })}
            </nav>

            <div className="flex-1" />

            <div className={cn('mt-2 flex shrink-0 flex-col gap-1.5 px-2.5', !railExpanded && 'items-center')}>
              <button
                type="button"
                onClick={onOpenDaemonPage}
                aria-label={t('daemonPageTitle')}
                data-testid="daemon-switch-btn"
                title={railExpanded ? undefined : daemonLabel}
                className={cn(
                  'glass-pane-vellum relative flex items-center rounded-xl text-xs font-medium text-foreground transition-colors hover:bg-accent/65 outline-none cursor-pointer focus-visible:ring-[3px] focus-visible:ring-ring/40',
                  railExpanded ? 'h-9 w-full justify-start gap-2 px-3' : 'size-10 justify-center',
                )}
              >
                <Server size={15} className="shrink-0 text-primary" />
                {railExpanded && <span className="flex-1 truncate text-left">{daemonLabel}</span>}
                <span
                  aria-hidden="true"
                  className={cn(
                    'size-2 shrink-0 rounded-full',
                    !daemonReady
                      ? 'bg-muted-foreground/50'
                      : isConnected
                        ? 'bg-emerald-500'
                        : 'bg-amber-500',
                    !railExpanded && 'absolute right-2 bottom-2 size-1.5',
                  )}
                />
              </button>

              {railExpanded && (
                <div className="flex items-center justify-between gap-1 pt-0.5">
                  <ThemeMenu theme={theme} onChangeTheme={onChangeTheme} />
                  <LocaleMenu locale={locale} onChangeLocale={onChangeLocale} />
                </div>
              )}
            </div>
            </div>
          </aside>
        )}

        {/* Edge-to-edge: <main> itself carries no inset padding, so the
            glass pane and ambient canvas reach every screen edge. The
            compact header absorbs the top inset; the content wrapper below
            carries only the edges the shell chrome has not already taken
            (non-compact top, right/bottom system insets, and in compact the
            floating bar's static footprint instead of per-frame keyboard
            shrinkage — L2 iframes avoid the keyboard via ride:insets). */}
        {/* Tier-2 main surface (D1 compromise): the vellum pane stays, but
            the Daemon page's caustic hues bleed in at the corners only —
            same light source as the ambient canvas, weak enough that
            long-form reading in the center is unaffected. */}
        <main
          data-slot="scaffold-main"
          className={cn(
            'glass-pane-vellum ride-tier2-caustic flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden border-0',
          )}
        >
          {!isCompact && isMacOverlay && !windowState.fullscreen && (
            <MacTrafficLightSpacer testId="main-drag-region" />
          )}

          {isCompact && (
            <header
              data-testid="compact-header"
              data-tauri-drag-region={isMacOverlay && !windowState.fullscreen ? '' : undefined}
              style={{ paddingTop: 'var(--inset-top, 0px)' }}
              className={cn(
                'glass-pane-cobalt flex min-h-12 min-w-0 shrink-0 items-center justify-between gap-2 border-x-0 border-t-0 px-3',
                isMacOverlay && !windowState.fullscreen && 'pl-20 select-none',
              )}
            >
              <div
                data-tauri-drag-region={isMacOverlay && !windowState.fullscreen ? '' : undefined}
                className="flex min-w-0 items-center gap-2"
              >
                <IconButton
                  label={t('expandSidebar')}
                  onClick={() => setMobileDrawerOpen(true)}
                  className="size-8 shrink-0 rounded-lg"
                >
                  <Menu size={18} />
                </IconButton>
                <span
                  className={cn(
                    'flex min-w-0 items-center gap-1.5 truncate text-base font-semibold tracking-tight',
                    isMacOverlay && !windowState.fullscreen && 'pointer-events-none select-none',
                  )}
                >
                  <img
                    src="/ride-mark.png"
                    alt=""
                    aria-hidden="true"
                    className="size-5 shrink-0 rounded-md bg-white object-cover ring-1 ring-border/70"
                  />
                  <span className="truncate">Ride</span>
                </span>
              </div>
              <div className="flex shrink-0 items-center gap-1">
                <IconButton
                  label={t('daemonPageTitle')}
                  data-testid="daemon-switch-btn"
                  onClick={onOpenDaemonPage}
                  className="size-8 rounded-lg"
                >
                  <Server size={17} />
                </IconButton>
                <IconButton
                  label={t('colorTheme')}
                  onClick={() =>
                    onChangeTheme(
                      theme === 'system' ? 'light' : theme === 'light' ? 'dark' : 'system',
                    )
                  }
                  className="size-8 rounded-lg"
                >
                  <ThemeIcon size={17} />
                </IconButton>
              </div>
            </header>
          )}

          {/* Content wrapper: carries the residual edges listed on <main>
              above and zeroes every consumed variable (plus the keyboard,
              which compact no longer folds into layout) for the subtree so
              nested layers never pad the same inset twice. L2 iframes are
              unaffected by these shell-side variables — they receive the
              geometric remainder over ride:insets instead. */}
          <div
            data-slot="scaffold-main-content"
            className="flex min-h-0 flex-1 flex-col overflow-hidden"
            style={
              {
                paddingTop: isCompact ? undefined : 'var(--inset-top, 0px)',
                paddingLeft: isCompact ? 'var(--inset-left, 0px)' : undefined,
                paddingRight: 'var(--inset-right, 0px)',
                paddingBottom: isCompact
                  ? 'calc(var(--nav-bar-footprint) + var(--inset-bottom, 0px))'
                  : 'var(--inset-bottom, 0px)',
              } as CSSProperties
            }
          >
            {/* Zeroing lives on the inner contents node: on the padding node
                itself the 0px would shadow the very variables its padding
                reads. */}
            <div
              data-slot="scaffold-main-content-insets"
              className="contents"
              style={
                {
                  '--inset-top': '0px',
                  '--inset-right': '0px',
                  '--inset-bottom': '0px',
                  '--keyboard-height': '0px',
                  ...(isCompact ? { '--inset-left': '0px' } : {}),
                } as CSSProperties
              }
            >
              {children}
            </div>
          </div>
        </main>

        {isCompact && (
          <>
            <nav
              aria-label="Primary navigation"
              data-testid="navigation-bar"
              style={{
                marginLeft: 'calc(0.75rem + var(--inset-left, 0px))',
                marginRight: 'calc(0.75rem + var(--inset-right, 0px))',
                marginBottom: 'calc(var(--nav-bar-gap) + var(--inset-bottom, 0px))',
                transform: 'translateY(var(--keyboard-height, 0px))',
              }}
              className="glass-pane-elevated absolute inset-x-0 bottom-0 z-30 flex max-w-full min-w-0 shrink-0 items-center gap-1 overflow-x-auto rounded-[24px] px-2 py-1.5 [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
            >
              {navItems.map((item) => {
                const active = item.id === activeNav;
                return (
                  <button
                    key={item.id}
                    type="button"
                    aria-current={active ? 'page' : undefined}
                    onClick={() => onSelectNav(item.id)}
                    className={cn(
                      'flex min-w-14 flex-1 shrink-0 flex-col items-center justify-center gap-0.5 rounded-2xl px-3 py-1.5 text-[11px] transition-colors outline-none cursor-pointer',
                      active
                        ? 'bg-primary/14 font-medium text-primary dark:bg-primary/22'
                        : 'text-muted-foreground hover:text-foreground',
                    )}
                  >
                    {item.icon}
                    <span className="truncate max-w-16">{item.label}</span>
                  </button>
                );
              })}
            </nav>

            <Sheet open={mobileDrawerOpen} onOpenChange={setMobileDrawerOpen}>
              <SheetContent side="left" className="gap-3">
                <SheetHeader>
                  <SheetTitle>Ride</SheetTitle>
                </SheetHeader>
                <div className="flex flex-1 flex-col gap-1 overflow-y-auto">
                  {navItems.map((item) => {
                    const active = item.id === activeNav;
                    return (
                      <button
                        key={item.id}
                        type="button"
                        onClick={() => {
                          setMobileDrawerOpen(false);
                          onSelectNav(item.id);
                        }}
                        className={cn(
                          'flex h-9 items-center gap-2.5 rounded-xl px-3 text-left text-sm',
                          active
                            ? 'bg-primary/14 font-medium text-primary'
                            : 'text-muted-foreground hover:bg-accent/60 hover:text-foreground',
                        )}
                      >
                        {item.icon}
                        <span className="truncate">{item.label}</span>
                      </button>
                    );
                  })}
                </div>
                <div className="flex items-center justify-between border-t border-border pt-3">
                  <ThemeMenu theme={theme} onChangeTheme={onChangeTheme} />
                  <LocaleMenu locale={locale} onChangeLocale={onChangeLocale} />
                </div>
              </SheetContent>
            </Sheet>
          </>
        )}
      </div>
    </div>
  );
}
