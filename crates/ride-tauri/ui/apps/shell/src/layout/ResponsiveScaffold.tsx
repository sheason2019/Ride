import { useEffect, useMemo, useState, type ReactNode } from 'react';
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
  Plus,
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
  Button,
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
import type { SyncedUiModule } from '@ride/sdk';
import type { AgentView } from '../state/legacyTypes';
import type { ThemePreference } from '@ride/tokens';
import { LocaleMenu, ThemeMenu } from '../components/PreferenceMenus';
import type { LocalePreference } from '../i18n';
import {
  collectSortedModuleRoutes,
  isLegacyRideStdActive,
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
  engineReady?: boolean;
  legacyBridgeActive?: boolean;
  onOpenDaemonPage: () => void;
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
  connectionReady,
  engineReady = true,
  legacyBridgeActive,
  onOpenDaemonPage,
  uiModules = [],
  agents = [],
  selectedAgentId = null,
  onSelectAgent,
  onOpenCommandPalette,
  children,
}: ResponsiveScaffoldProps) {
  const { t, i18n } = useTranslation();
  const isCompact = breakpoint === 'compact';
  const canExpandRail = isExpandedClass(breakpoint);
  const railExpanded = canExpandRail && sidebarExpanded;
  const { isMacOverlay, isCustomChrome, windowState } = useDesktopWindowChrome();
  const isConnected = connectionReady ?? daemonReady;
  const showLegacyBridge = legacyBridgeActive ?? isLegacyRideStdActive(engineReady, uiModules);

  const [mobileDrawerOpen, setMobileDrawerOpen] = useState(false);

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
    ...(showLegacyBridge
      ? [
          {
            id: 'chat' as NavDestination,
            label: t('navChat'),
            icon: <MessageSquare size={18} strokeWidth={1.75} />,
          },
          {
            id: 'workspace' as NavDestination,
            label: t('navWorkspace'),
            icon: <LayoutGrid size={18} strokeWidth={1.75} />,
          },
        ]
      : []),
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

  return (
    <div
      data-breakpoint={breakpoint}
      data-fullscreen={windowState.fullscreen ? 'true' : 'false'}
      className="flex h-full w-full flex-col overflow-hidden text-foreground"
    >
      {isCustomChrome && <DesktopTitlebar windowState={windowState} />}

      <div className={cn('flex min-h-0 flex-1 w-full', isCompact ? 'flex-col' : 'flex-row')}>
        {!isCompact && (
          <aside
            aria-label="Primary navigation"
            data-testid="navigation-rail"
            data-expanded={railExpanded ? 'true' : 'false'}
            className={cn(
              'glass-pane-cobalt relative z-20 flex shrink-0 flex-col border-y-0 border-l-0 transition-[width] duration-200 ease-out overflow-hidden',
              railExpanded ? 'w-[268px]' : 'w-[68px]',
            )}
            style={{
              paddingTop:
                isMacOverlay && !windowState.fullscreen
                  ? '0px'
                  : 'calc(12px + var(--inset-top, 0px))',
              paddingBottom: 'calc(12px + var(--inset-bottom, 0px))',
            }}
          >
            {isMacOverlay && !windowState.fullscreen && <MacTrafficLightSpacer />}

            {/* Header */}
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

            {/* Quick actions */}
            {(showLegacyBridge || onOpenCommandPalette) && (
              <div className={cn('mt-2 flex flex-col gap-1.5 px-2.5 shrink-0', !railExpanded && 'items-center')}>
                {railExpanded ? (
                  <div className="flex items-center gap-1.5">
                    {showLegacyBridge && (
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
                    )}
                    {onOpenCommandPalette && (
                      <Tooltip>
                        <TooltipTrigger
                          render={
                            <IconButton
                              label={t('commandPaletteTitle')}
                              variant="glass"
                              onClick={onOpenCommandPalette}
                              className={cn(
                                'h-8 rounded-xl',
                                showLegacyBridge ? 'size-8' : 'w-full px-3',
                              )}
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
            )}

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
            {showLegacyBridge && railExpanded && orderedAgents.length > 0 && (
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
            {(!showLegacyBridge || !railExpanded || orderedAgents.length === 0) && (
              <div className="flex-1" />
            )}

            {/* Bottom footer: Daemon (Tier-1 jump) + compact Theme/Locale menus */}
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
          </aside>
        )}

        <main
          className={cn('glass-pane-vellum flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden border-0')}
          style={{
            paddingTop: 'var(--inset-top, 0px)',
            paddingBottom: isCompact
              ? 'var(--keyboard-height, 0px)'
              : 'calc(var(--inset-bottom, 0px) + var(--keyboard-height, 0px))',
          }}
        >
          {!isCompact && isMacOverlay && !windowState.fullscreen && (
            <MacTrafficLightSpacer testId="main-drag-region" />
          )}

          {isCompact && (
            <header
              data-testid="compact-header"
              data-tauri-drag-region={isMacOverlay && !windowState.fullscreen ? '' : undefined}
              className={cn(
                'glass-pane-cobalt flex h-12 shrink-0 items-center justify-between border-x-0 border-t-0 px-3',
                isMacOverlay && !windowState.fullscreen && 'pl-20 select-none',
              )}
            >
              <div
                data-tauri-drag-region={isMacOverlay && !windowState.fullscreen ? '' : undefined}
                className="flex items-center gap-2"
              >
                <IconButton
                  label={t('expandSidebar')}
                  onClick={() => setMobileDrawerOpen(true)}
                  className="size-8 rounded-lg"
                >
                  <Menu size={18} />
                </IconButton>
                <span
                  className={cn(
                    'flex items-center gap-1.5 text-base font-semibold tracking-tight',
                    isMacOverlay && !windowState.fullscreen && 'pointer-events-none select-none',
                  )}
                >
                  <img
                    src="/ride-mark.png"
                    alt=""
                    aria-hidden="true"
                    className="size-5 shrink-0 rounded-md bg-white object-cover ring-1 ring-border/70"
                  />
                  <span>Ride</span>
                </span>
              </div>
              <div className="flex items-center gap-1">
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

          <div className="flex min-h-0 flex-1 flex-col overflow-hidden">{children}</div>
        </main>

        {isCompact && (
          <>
            <nav
              aria-label="Primary navigation"
              data-testid="navigation-bar"
              className="glass-pane-elevated mx-3 mb-[calc(10px+var(--inset-bottom,0px))] flex shrink-0 items-center justify-around rounded-[24px] px-2 py-1.5"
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
                {showLegacyBridge && (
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
                )}
                <div className="flex flex-1 flex-col gap-1 overflow-y-auto">
                  {showLegacyBridge &&
                    orderedAgents.map(({ agent, depth }) => (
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
