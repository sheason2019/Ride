import { useEffect, useMemo, useState, type ReactNode } from 'react';
import { listen } from '@tauri-apps/api/event';
import {
  Bot,
  Check,
  Copy,
  Languages,
  LayoutGrid,
  Menu,
  MessageSquare,
  Minus,
  Monitor,
  Moon,
  PanelLeftClose,
  PanelLeftOpen,
  Plus,
  Puzzle,
  Search,
  Server,
  Settings,
  Square,
  Sun,
  X,
} from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Button,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuTrigger,
  IconButton,
  ProgressRing,
  Sheet,
  SheetContent,
  SheetHeader,
  SheetTitle,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
  cn,
} from '@ride/ui';
import {
  detectPlatform,
  hostApi,
  isTauriEnvironment,
  type AgentView,
  type SyncedUiModule,
} from '@ride/sdk';
import type { ThemePreference } from '@ride/tokens';
import type { LocalePreference } from '../i18n';
import type { NavDestination } from '../state/useHostShell';
import { isExpandedClass, type Breakpoint } from '../state/useBreakpoint';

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
  engineReady?: boolean;
  onOpenDaemonManager: () => void;
  uiModules?: SyncedUiModule[];
  agents?: AgentView[];
  selectedAgentId?: string | null;
  onSelectAgent?: (agentId: string | null) => Promise<void>;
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
  engineReady = true,
  onOpenDaemonManager,
  uiModules = [],
  agents = [],
  selectedAgentId = null,
  onSelectAgent,
  onOpenCommandPalette,
  children,
}: ResponsiveScaffoldProps) {
  const { t } = useTranslation();
  const isCompact = breakpoint === 'compact';
  const canExpandRail = isExpandedClass(breakpoint);
  const railExpanded = canExpandRail && sidebarExpanded;
  const platform = detectPlatform();
  const inTauri = isTauriEnvironment();
  const isDesktopTauri = inTauri && platform !== 'ios' && platform !== 'android';
  const isMacOverlay = isDesktopTauri && platform === 'macos';
  const isCustomChrome = isDesktopTauri && (platform === 'windows' || platform === 'linux');

  const [mobileDrawerOpen, setMobileDrawerOpen] = useState(false);
  const [windowState, setWindowState] = useState<{ fullscreen: boolean; maximized: boolean }>({
    fullscreen: false,
    maximized: false,
  });

  useEffect(() => {
    if (!isDesktopTauri) return;
    let unlisten: (() => void) | undefined;
    void hostApi
      .windowAction('is_fullscreen')
      .then((fullscreen) => setWindowState((prev) => ({ ...prev, fullscreen })))
      .catch(() => {});
    void listen<{ fullscreen: boolean; maximized: boolean }>('ride://window-state', (ev) => {
      if (ev.payload) {
        setWindowState({
          fullscreen: Boolean(ev.payload.fullscreen),
          maximized: Boolean(ev.payload.maximized),
        });
      }
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      unlisten?.();
    };
  }, [isDesktopTauri]);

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
      uiModules.flatMap((m) =>
        m.ui.routes
          .filter((r) => r.placement === 'sidebar')
          .map((r) => ({
            id: `mod:${m.bundle}/${m.module}` as NavDestination,
            label: r.title,
            icon: <Puzzle size={18} strokeWidth={1.75} />,
          })),
      ),
    [uiModules],
  );

  const navItems: Array<{ id: NavDestination; label: string; icon: ReactNode }> = [
    { id: 'chat', label: t('navChat'), icon: <MessageSquare size={18} strokeWidth={1.75} /> },
    { id: 'workspace', label: t('navWorkspace'), icon: <LayoutGrid size={18} strokeWidth={1.75} /> },
    { id: 'daemon', label: t('navDaemon'), icon: <Server size={18} strokeWidth={1.75} /> },
    ...sidebarModuleRoutes,
    { id: 'settings', label: t('navSettings'), icon: <Settings size={18} strokeWidth={1.75} /> },
  ];

  const orderedAgents = useMemo(() => {
    const byId = new Map(agents.map((a) => [a.id, a]));
    const childrenMap = new Map<string, AgentView[]>();
    const roots: AgentView[] = [];
    for (const a of agents) {
      if (a.parent_id && byId.has(a.parent_id)) {
        const list = childrenMap.get(a.parent_id) ?? [];
        list.push(a);
        childrenMap.set(a.parent_id, list);
      } else {
        roots.push(a);
      }
    }
    const flat: Array<{ agent: AgentView; depth: number }> = [];
    const walk = (node: AgentView, depth: number) => {
      flat.push({ agent: node, depth });
      for (const child of childrenMap.get(node.id) ?? []) {
        walk(child, depth + 1);
      }
    };
    for (const root of roots) walk(root, 0);
    return flat;
  }, [agents]);

  const ThemeIcon = theme === 'dark' ? Moon : theme === 'light' ? Sun : Monitor;

  const renderThemeMenu = () => (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <button
            type="button"
            aria-label={t('colorTheme')}
            className="inline-flex h-8 items-center gap-1.5 rounded-xl px-2.5 text-xs font-medium text-muted-foreground transition-colors hover:bg-accent/70 hover:text-foreground cursor-pointer outline-none focus-visible:ring-[3px] focus-visible:ring-ring/40"
          >
            <ThemeIcon className="size-3.5 shrink-0" />
            <span className="truncate">
              {theme === 'system'
                ? t('followSystem')
                : theme === 'light'
                  ? t('themeLight')
                  : t('themeDark')}
            </span>
          </button>
        }
      />
      <DropdownMenuContent side="top" align="start">
        <DropdownMenuLabel>{t('colorTheme')}</DropdownMenuLabel>
        {(
          [
            { value: 'system', label: t('followSystem'), Icon: Monitor },
            { value: 'light', label: t('themeLight'), Icon: Sun },
            { value: 'dark', label: t('themeDark'), Icon: Moon },
          ] as const
        ).map(({ value, label, Icon }) => (
          <DropdownMenuItem key={value} onClick={() => onChangeTheme(value)}>
            <Icon className="size-4" />
            <span className="flex-1">{label}</span>
            {theme === value && <Check className="size-3.5 text-primary" />}
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  );

  const renderLocaleMenu = () => (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <button
            type="button"
            aria-label={t('language')}
            className="inline-flex h-8 items-center gap-1.5 rounded-xl px-2.5 text-xs font-medium text-muted-foreground transition-colors hover:bg-accent/70 hover:text-foreground cursor-pointer outline-none focus-visible:ring-[3px] focus-visible:ring-ring/40"
          >
            <Languages className="size-3.5 shrink-0" />
            <span>{locale === 'system' ? t('followSystem') : locale === 'zh' ? '中文' : 'EN'}</span>
          </button>
        }
      />
      <DropdownMenuContent side="top" align="end">
        <DropdownMenuLabel>{t('language')}</DropdownMenuLabel>
        {(
          [
            { value: 'system', label: t('followSystem') },
            { value: 'en', label: 'English' },
            { value: 'zh', label: '中文' },
          ] as const
        ).map(({ value, label }) => (
          <DropdownMenuItem key={value} onClick={() => onChangeLocale(value)}>
            <span className="flex-1">{label}</span>
            {locale === value && <Check className="size-3.5 text-primary" />}
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  );

  return (
    <div
      data-breakpoint={breakpoint}
      data-fullscreen={windowState.fullscreen ? 'true' : 'false'}
      className="flex h-full w-full flex-col overflow-hidden text-foreground"
    >
      {isCustomChrome && (
        <header
          data-testid="desktop-titlebar"
          data-tauri-drag-region
          className="glass-surface z-30 flex h-9 shrink-0 items-center justify-between border-x-0 border-t-0 px-3 select-none"
        >
          <span
            data-tauri-drag-region
            className="text-xs font-medium tracking-tight text-muted-foreground"
          >
            Ride
          </span>
          <div className="flex items-center gap-1">
            <IconButton
              label={t('minimizeWindow')}
              data-testid="window-minimize-btn"
              onClick={() => void hostApi.windowAction('minimize')}
              className="size-7 rounded-lg"
            >
              <Minus size={13} />
            </IconButton>
            <IconButton
              label={t('maximizeWindow')}
              data-testid="window-maximize-btn"
              onClick={() => void hostApi.windowAction('toggle_maximize')}
              className="size-7 rounded-lg"
            >
              {windowState.maximized ? <Copy size={11} /> : <Square size={11} />}
            </IconButton>
            <IconButton
              label={t('closeWindow')}
              data-testid="window-close-btn"
              onClick={() => void hostApi.windowAction('close')}
              className="size-7 rounded-lg hover:bg-destructive/15 hover:text-destructive"
            >
              <X size={13} />
            </IconButton>
          </div>
        </header>
      )}

      <div className={cn('flex min-h-0 flex-1 w-full', isCompact ? 'flex-col' : 'flex-row')}>
        {!isCompact && (
          <aside
            aria-label="Primary navigation"
            data-testid="navigation-rail"
            data-expanded={railExpanded ? 'true' : 'false'}
            className={cn(
              'glass-subtle relative z-20 flex shrink-0 flex-col border-y-0 border-l-0 transition-[width] duration-200 ease-out overflow-hidden',
              railExpanded ? 'w-[268px]' : 'w-[68px]',
            )}
            style={{
              paddingTop:
                isMacOverlay && !windowState.fullscreen
                  ? '38px'
                  : 'calc(12px + var(--inset-top, 0px))',
              paddingBottom: 'calc(12px + var(--inset-bottom, 0px))',
            }}
          >
            {isMacOverlay && !windowState.fullscreen && (
              <div
                data-tauri-drag-region
                data-testid="macos-traffic-light-spacer"
                className="fixed top-0 right-0 left-0 z-10 h-7"
              />
            )}

            {/* Header */}
            <div
              className={cn(
                'flex h-10 shrink-0 items-center px-3',
                railExpanded ? 'justify-between' : 'justify-center',
              )}
            >
              {railExpanded && (
                <span className="px-1 text-base font-semibold tracking-tight text-foreground">
                  Ride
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

            {/* Quick actions */}
            <div className={cn('mt-2 flex flex-col gap-1.5 px-2.5 shrink-0', !railExpanded && 'items-center')}>
              {railExpanded ? (
                <div className="flex items-center gap-1.5">
                  <Button
                    variant="glass"
                    size="sm"
                    className="flex-1 justify-start rounded-xl px-3"
                    onClick={() => {
                      void onSelectAgent?.(null);
                      onSelectNav('chat');
                    }}
                  >
                    <Plus className="size-4 text-primary" />
                    <span className="truncate">{t('newAgent')}</span>
                  </Button>
                  {onOpenCommandPalette && (
                    <Tooltip>
                      <TooltipTrigger
                        render={
                          <IconButton
                            label={t('commandPaletteTitle')}
                            variant="glass"
                            onClick={onOpenCommandPalette}
                            className="size-8 rounded-xl"
                          >
                            <Search size={15} />
                          </IconButton>
                        }
                      />
                      <TooltipContent side="right">⌘K</TooltipContent>
                    </Tooltip>
                  )}
                </div>
              ) : (
                onOpenCommandPalette && (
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
                )
              )}
            </div>

            {/* Primary navigation */}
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

            {/* Agent / Session Tree */}
            {railExpanded && orderedAgents.length > 0 && (
              <div className="mt-4 flex min-h-0 flex-1 flex-col px-2.5">
                <div className="px-2 pb-1.5 text-[11px] font-medium tracking-wide text-muted-foreground uppercase">
                  {t('agents')}
                </div>
                <div className="flex flex-1 flex-col gap-0.5 overflow-y-auto pr-0.5">
                  {orderedAgents.map(({ agent, depth }) => {
                    const isSelected = activeNav === 'chat' && agent.id === selectedAgentId;
                    return (
                      <button
                        key={agent.id}
                        type="button"
                        onClick={() => {
                          void onSelectAgent?.(agent.id).then(() => onSelectNav('chat'));
                        }}
                        style={{ paddingLeft: `${10 + depth * 14}px` }}
                        className={cn(
                          'flex h-8 w-full shrink-0 items-center gap-2 rounded-lg pr-2 text-left text-xs transition-colors outline-none cursor-pointer focus-visible:ring-[2px] focus-visible:ring-ring/40',
                          isSelected
                            ? 'bg-accent text-foreground font-medium'
                            : 'text-muted-foreground hover:bg-accent/55 hover:text-foreground',
                        )}
                      >
                        {agent.busy ? (
                          <ProgressRing size={13} className="shrink-0" />
                        ) : (
                          <Bot
                            size={13}
                            className={cn(
                              'shrink-0',
                              agent.failed ? 'text-destructive' : 'opacity-70',
                            )}
                          />
                        )}
                        <span className="flex-1 truncate">{agent.name}</span>
                      </button>
                    );
                  })}
                </div>
              </div>
            )}
            {(!railExpanded || orderedAgents.length === 0) && <div className="flex-1" />}

            {/* Bottom footer: Daemon + compact Theme/Locale menus (zero horizontal overflow) */}
            <div className={cn('mt-2 flex shrink-0 flex-col gap-1.5 px-2.5', !railExpanded && 'items-center')}>
              <button
                type="button"
                onClick={onOpenDaemonManager}
                aria-label={t('switchDaemon')}
                data-testid="daemon-switch-btn"
                title={railExpanded ? undefined : daemonLabel}
                className={cn(
                  'glass-surface relative flex items-center rounded-xl text-xs font-medium text-foreground transition-colors hover:bg-accent/65 outline-none cursor-pointer focus-visible:ring-[3px] focus-visible:ring-ring/40',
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
                      : engineReady
                        ? 'bg-emerald-500'
                        : 'bg-amber-500',
                    !railExpanded && 'absolute right-2 bottom-2 size-1.5',
                  )}
                />
              </button>

              {railExpanded && (
                <div className="flex items-center justify-between gap-1 pt-0.5">
                  {renderThemeMenu()}
                  {renderLocaleMenu()}
                </div>
              )}
            </div>
          </aside>
        )}

        <main
          className={cn('flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden')}
          style={{
            paddingTop: isCompact
              ? 'var(--inset-top, 0px)'
              : isMacOverlay && !windowState.fullscreen
                ? '28px'
                : 'var(--inset-top, 0px)',
            paddingBottom: isCompact
              ? 'var(--keyboard-height, 0px)'
              : 'calc(var(--inset-bottom, 0px) + var(--keyboard-height, 0px))',
          }}
        >
          {isCompact && (
            <header className="glass-subtle flex h-12 shrink-0 items-center justify-between border-x-0 border-t-0 px-3">
              <div className="flex items-center gap-2">
                <IconButton
                  label={t('expandSidebar')}
                  onClick={() => setMobileDrawerOpen(true)}
                  className="size-8 rounded-lg"
                >
                  <Menu size={18} />
                </IconButton>
                <span className="text-base font-semibold tracking-tight">Ride</span>
              </div>
              <div className="flex items-center gap-1">
                <IconButton
                  label={t('switchDaemon')}
                  data-testid="daemon-switch-btn"
                  onClick={onOpenDaemonManager}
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

          <div className="flex min-h-0 flex-1 flex-col overflow-hidden">{children}</div>
        </main>

        {isCompact && (
          <>
            <nav
              aria-label="Primary navigation"
              data-testid="navigation-bar"
              className="glass-surface mx-3 mb-[calc(10px+var(--inset-bottom,0px))] flex shrink-0 items-center justify-around rounded-[24px] px-2 py-1.5"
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
                      'flex min-w-14 flex-col items-center justify-center gap-0.5 rounded-2xl px-3 py-1.5 text-[11px] transition-colors outline-none cursor-pointer',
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
                <Button
                  variant="glass"
                  size="sm"
                  className="justify-start rounded-xl"
                  onClick={() => {
                    setMobileDrawerOpen(false);
                    void onSelectAgent?.(null);
                    onSelectNav('chat');
                  }}
                >
                  <Plus className="size-4 text-primary" />
                  <span>{t('newAgent')}</span>
                </Button>
                <div className="flex flex-1 flex-col gap-1 overflow-y-auto">
                  {orderedAgents.map(({ agent, depth }) => (
                    <button
                      key={agent.id}
                      type="button"
                      style={{ paddingLeft: `${10 + depth * 12}px` }}
                      onClick={() => {
                        setMobileDrawerOpen(false);
                        void onSelectAgent?.(agent.id).then(() => onSelectNav('chat'));
                      }}
                      className={cn(
                        'flex h-9 items-center gap-2 rounded-xl pr-2 text-left text-sm',
                        agent.id === selectedAgentId
                          ? 'bg-primary/14 font-medium text-primary'
                          : 'text-muted-foreground hover:bg-accent/60 hover:text-foreground',
                      )}
                    >
                      <Bot size={14} className="shrink-0" />
                      <span className="truncate">{agent.name}</span>
                    </button>
                  ))}
                </div>
                <div className="flex items-center justify-between border-t border-border pt-3">
                  {renderThemeMenu()}
                  {renderLocaleMenu()}
                </div>
              </SheetContent>
            </Sheet>
          </>
        )}
      </div>
    </div>
  );
}
