import { useEffect, useMemo, useState, type CSSProperties, type ReactNode } from 'react';
import {
  Bot,
  Check,
  ChevronDown,
  FileText,
  Folder,
  Globe,
  LayoutGrid,
  MessageSquare,
  Plus,
  Puzzle,
  Save,
  Search,
  Settings,
  Terminal,
  User,
  X,
} from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type { SyncedUiModule, TopBarDeclaration } from '@ride/sdk';
import type { ThemePreference } from '@ride/tokens';
import type { LocalePreference } from '../i18n';
import {
  collectSortedModuleRoutes,
  findActiveModuleRoute,
  resolveLocalizedTitle,
  type NavDestination,
} from '../state/moduleRoutes';
import type { Breakpoint } from '../state/useBreakpoint';
import {
  DESKTOP_TITLEBAR_HEIGHT_PX,
  DesktopTitlebar,
  MacTrafficLightSpacer,
  useDesktopWindowChrome,
} from './DesktopWindowChrome';
import { MorphNavDrawer, type MorphNavItem } from './MorphNavDrawer';
import { TopFabBar, type TopFabPrimaryAction } from './TopFabBar';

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
    case 'plus':
      return <Plus size={size} strokeWidth={1.75} />;
    case 'check':
      return <Check size={size} strokeWidth={1.75} />;
    case 'save':
      return <Save size={size} strokeWidth={1.75} />;
    case 'x':
    case 'close':
      return <X size={size} strokeWidth={1.75} />;
    case 'search':
      return <Search size={size} strokeWidth={1.75} />;
    case 'chevron-down':
      return <ChevronDown size={size} strokeWidth={1.75} />;
    default:
      return <Puzzle size={size} strokeWidth={1.75} />;
  }
}

export interface ResponsiveScaffoldProps {
  breakpoint: Breakpoint;
  activeNav: NavDestination | null;
  onSelectNav: (nav: NavDestination) => void;
  daemonLabel: string;
  daemonReady?: boolean;
  connectionReady?: boolean;
  onOpenDaemonPage: () => void;
  uiModules?: SyncedUiModule[];
  /** Installed bundles waiting for the user's approval, shown as a badge
   *  on the daemon row and a dot on the closed FAB. */
  pendingBundleCount?: number;
  onOpenCommandPalette?: () => void;
  theme?: ThemePreference;
  locale?: LocalePreference;
  onChangeTheme?: (theme: ThemePreference) => void;
  onChangeLocale?: (locale: LocalePreference) => void;
  /** Active module's declarative top-bar contribution (center title +
   *  right primary action). Null/absent renders the default title capsule. */
  topBar?: TopBarDeclaration | null;
  onTopAction?: (actionId: string) => void;
  /** Reports the floating top-chrome height (desktop overlay offset + FAB row)
   *  so the host can push it to guests as chromeTop. Desktop titlebar and
   *  traffic-light drag strips overlay inside <main> rather than occupying
   *  flow above it, so guest iframes and masks cover 100% of the window. */
  onChromeTopChange?: (chromeTopPx: number) => void;
  /** Whether to render desktop window chrome overlays locally (default true).
   *  App.tsx mounts DesktopWindowChromeOverlay at the root stacking context
   *  and passes false to keep a single always-on-top drag strip. */
  renderWindowChrome?: boolean;
  children: ReactNode;
}

const TOP_BAR_PAD_PX = 12;
const TOP_FAB_SIZE_PX = 48;

export function ResponsiveScaffold({
  breakpoint,
  activeNav,
  onSelectNav,
  daemonLabel,
  daemonReady = true,
  connectionReady,
  onOpenDaemonPage,
  uiModules = [],
  pendingBundleCount = 0,
  onOpenCommandPalette,
  theme,
  locale,
  onChangeTheme,
  onChangeLocale,
  topBar,
  onTopAction,
  onChromeTopChange,
  renderWindowChrome = true,
  children,
}: ResponsiveScaffoldProps) {
  const { i18n } = useTranslation();
  const { isMacOverlay, isCustomChrome, windowState } = useDesktopWindowChrome();
  const [drawerOpen, setDrawerOpen] = useState(false);

  const macSpacerVisible = isMacOverlay && !windowState.fullscreen;
  // Desktop drag/titlebar overlays sit inside <main> from y = 0 so guest
  // iframes and scrim masks fill the whole window; push the floating FAB row
  // (and guests' safe clearance) below the overlay strip.
  const topBarOffsetPx = macSpacerVisible
    ? DESKTOP_TITLEBAR_HEIGHT_PX
    : isCustomChrome
      ? DESKTOP_TITLEBAR_HEIGHT_PX + TOP_BAR_PAD_PX
      : TOP_BAR_PAD_PX;
  const chromeTopPx = topBarOffsetPx + TOP_FAB_SIZE_PX + TOP_BAR_PAD_PX;

  useEffect(() => {
    document.documentElement.style.setProperty('--ride-chrome-top', `${chromeTopPx}px`);
    onChromeTopChange?.(chromeTopPx);
  }, [chromeTopPx, onChromeTopChange]);

  const sidebarRoutes = useMemo(
    () => collectSortedModuleRoutes(uiModules, 'sidebar'),
    [uiModules],
  );
  const settingsRoutes = useMemo(
    () => collectSortedModuleRoutes(uiModules, 'settings_tab'),
    [uiModules],
  );

  const navItems: MorphNavItem[] = useMemo(
    () =>
      sidebarRoutes.map((r) => ({
        id: r.key as NavDestination,
        label: resolveLocalizedTitle(r.title, r.titleI18n, i18n.language),
        icon: renderModuleIcon(r.icon, 18),
      })),
    [sidebarRoutes, i18n.language],
  );

  const secondaryNavItems: MorphNavItem[] = useMemo(
    () =>
      settingsRoutes.map((r) => ({
        id: r.key as NavDestination,
        label: resolveLocalizedTitle(r.title, r.titleI18n, i18n.language),
        icon: renderModuleIcon(r.icon, 18),
      })),
    [settingsRoutes, i18n.language],
  );

  const activeRoute = useMemo(
    () =>
      activeNav ? findActiveModuleRoute(activeNav, [...sidebarRoutes, ...settingsRoutes]) : null,
    [activeNav, sidebarRoutes, settingsRoutes],
  );

  const defaultTitle = activeRoute
    ? resolveLocalizedTitle(activeRoute.title, activeRoute.titleI18n, i18n.language)
    : 'Ride';
  const centerTitle = topBar?.title?.trim() ? topBar.title : defaultTitle;
  const titleActionId = topBar?.titleActionId?.trim() ? topBar.titleActionId : undefined;

  const primaryDecl = topBar?.primaryAction;
  const primaryAction: TopFabPrimaryAction | null =
    primaryDecl?.id && primaryDecl?.label
      ? {
          actionId: primaryDecl.id,
          label: primaryDecl.label,
          icon: renderModuleIcon(primaryDecl.icon, 20),
          onClick: () => onTopAction?.(primaryDecl.id),
        }
      : null;

  return (
    <div
      data-breakpoint={breakpoint}
      data-fullscreen={windowState.fullscreen ? 'true' : 'false'}
      className="glass-pane-vellum ride-tier2-caustic relative flex h-full w-full flex-col overflow-hidden border-0! shadow-none! text-foreground"
    >
      <main
        data-slot="scaffold-main"
        className="relative flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden border-0"
        // Explicit containing block for fixed descendants (MorphNavDrawer
        // panel/scrim): glass-pane-vellum only forms one implicitly via
        // backdrop-filter, which disappears under reduced-transparency
        // or engines without backdrop-filter support — the drawer then
        // stayed unanchored or scrolled unexpectedly.
        style={
          {
            contain: 'layout',
            '--ride-top-bar-offset': `${topBarOffsetPx}px`,
          } as CSSProperties
        }
      >
        <div
          data-slot="scaffold-main-content"
          className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden"
          inert={drawerOpen || undefined}
          aria-hidden={drawerOpen || undefined}
        >
          {children}
        </div>

        <TopFabBar
          title={centerTitle}
          titleActionLabel={titleActionId ? centerTitle : undefined}
          onTitleClick={titleActionId ? () => onTopAction?.(titleActionId) : undefined}
          primaryAction={primaryAction}
          drawer={
            <MorphNavDrawer
              open={drawerOpen}
              onOpenChange={setDrawerOpen}
              navItems={navItems}
              secondaryNavItems={secondaryNavItems}
              activeNav={activeNav}
              onSelectNav={onSelectNav}
              daemonLabel={daemonLabel}
              daemonReady={daemonReady}
              connectionReady={connectionReady}
              pendingBundleCount={pendingBundleCount}
              onOpenDaemonPage={onOpenDaemonPage}
              onOpenCommandPalette={onOpenCommandPalette}
              theme={theme}
              locale={locale}
              onChangeTheme={onChangeTheme}
              onChangeLocale={onChangeLocale}
            />
          }
        />
      </main>
      {renderWindowChrome && isCustomChrome && <DesktopTitlebar windowState={windowState} />}
      {renderWindowChrome && macSpacerVisible && <MacTrafficLightSpacer />}
    </div>
  );
}
