import { useEffect, useState, type ReactNode } from 'react';
import { listen } from '@tauri-apps/api/event';
import {
  Copy,
  LayoutGrid,
  MessageSquare,
  Minus,
  Monitor,
  Moon,
  PanelLeftClose,
  PanelLeftOpen,
  Puzzle,
  Server,
  Settings,
  Square,
  Sun,
  X,
} from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { IconButton, Segmented } from '@ride/ui';
import {
  detectPlatform,
  hostApi,
  isTauriEnvironment,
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
  onOpenDaemonManager: () => void;
  uiModules?: SyncedUiModule[];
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
  onOpenDaemonManager,
  uiModules = [],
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

  const sidebarModuleRoutes = uiModules.flatMap((m) =>
    m.ui.routes
      .filter((r) => r.placement === 'sidebar')
      .map((r) => ({
        id: `mod:${m.bundle}/${m.module}` as NavDestination,
        label: r.title,
        icon: <Puzzle size={20} strokeWidth={1.75} />,
      })),
  );

  const navItems: Array<{ id: NavDestination; label: string; icon: ReactNode }> = [
    { id: 'chat', label: t('navChat'), icon: <MessageSquare size={20} strokeWidth={1.75} /> },
    { id: 'workspace', label: t('navWorkspace'), icon: <LayoutGrid size={20} strokeWidth={1.75} /> },
    ...sidebarModuleRoutes,
    { id: 'settings', label: t('navSettings'), icon: <Settings size={20} strokeWidth={1.75} /> },
  ];

  return (
    <div
      data-breakpoint={breakpoint}
      data-fullscreen={windowState.fullscreen ? 'true' : 'false'}
      style={{
        display: 'flex',
        flexDirection: 'column',
        height: '100%',
        width: '100%',
        background: 'var(--md-sys-color-surface)',
        color: 'var(--md-sys-color-on-surface)',
      }}
    >
      {isCustomChrome && (
        <header
          data-testid="desktop-titlebar"
          data-tauri-drag-region
          style={{
            height: '32px',
            flexShrink: 0,
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            paddingInline: '12px 6px',
            background: 'var(--md-sys-color-surface-container-low)',
            borderBottom: '1px solid var(--md-sys-color-outline-variant)',
            userSelect: 'none',
          }}
        >
          <span
            data-tauri-drag-region
            style={{ fontSize: '12px', fontWeight: 500, color: 'var(--md-sys-color-on-surface-variant)' }}
          >
            Ride
          </span>
          <div style={{ display: 'flex', alignItems: 'center', gap: '2px' }}>
            <IconButton
              label={t('minimizeWindow')}
              data-testid="window-minimize-btn"
              onClick={() => void hostApi.windowAction('minimize')}
              style={{ width: '28px', height: '28px', minWidth: '28px', minHeight: '28px' }}
            >
              <Minus size={14} />
            </IconButton>
            <IconButton
              label={t('maximizeWindow')}
              data-testid="window-maximize-btn"
              onClick={() => void hostApi.windowAction('toggle_maximize')}
              style={{ width: '28px', height: '28px', minWidth: '28px', minHeight: '28px' }}
            >
              {windowState.maximized ? <Copy size={12} /> : <Square size={12} />}
            </IconButton>
            <IconButton
              label={t('closeWindow')}
              data-testid="window-close-btn"
              onClick={() => void hostApi.windowAction('close')}
              style={{ width: '28px', height: '28px', minWidth: '28px', minHeight: '28px' }}
            >
              <X size={14} />
            </IconButton>
          </div>
        </header>
      )}

      <div
        style={{
          display: 'flex',
          flexDirection: isCompact ? 'column' : 'row',
          flex: 1,
          minHeight: 0,
          width: '100%',
        }}
      >
        {!isCompact && (
          <aside
            aria-label="Primary navigation"
            data-testid="navigation-rail"
            data-expanded={railExpanded ? 'true' : 'false'}
            style={{
              width: railExpanded ? '240px' : '88px',
              flexShrink: 0,
              display: 'flex',
              flexDirection: 'column',
              justifyContent: 'space-between',
              paddingBlock:
                isMacOverlay && !windowState.fullscreen
                  ? '38px 16px'
                  : 'calc(16px + var(--inset-top, 0px)) 16px',
              paddingInline: '12px',
              background: 'var(--md-sys-color-surface-container-low)',
              transition:
                'width var(--md-sys-motion-spring-default-spatial-duration) var(--md-sys-motion-spring-default-spatial)',
            }}
          >
            {isMacOverlay && !windowState.fullscreen && (
              <div
                data-tauri-drag-region
                data-testid="macos-traffic-light-spacer"
                style={{
                  position: 'fixed',
                  top: 0,
                  left: 0,
                  right: 0,
                  height: '28px',
                  zIndex: 10,
                }}
              />
            )}
          <div style={{ display: 'flex', flexDirection: 'column', gap: '16px' }}>
            <div
              style={{
                display: 'flex',
                alignItems: 'center',
                justifyContent: railExpanded ? 'space-between' : 'center',
                paddingInline: railExpanded ? '8px' : 0,
                minHeight: '48px',
              }}
            >
              {railExpanded && (
                <span
                  style={{
                    fontFamily: 'var(--md-sys-typescale-title-large-font)',
                    fontSize: 'var(--md-sys-typescale-title-large-size)',
                    fontWeight: 500,
                    letterSpacing: 0,
                  }}
                >
                  Ride
                </span>
              )}
              {canExpandRail && (
                <IconButton
                  label={railExpanded ? t('collapseSidebar') : t('expandSidebar')}
                  onClick={onToggleSidebar}
                  data-testid="rail-toggle-btn"
                >
                  {railExpanded ? <PanelLeftClose size={20} /> : <PanelLeftOpen size={20} />}
                </IconButton>
              )}
            </div>

            <nav style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
              {navItems.map((item) => {
                const active = item.id === activeNav;
                return (
                  <button
                    key={item.id}
                    type="button"
                    aria-current={active ? 'page' : undefined}
                    onClick={() => onSelectNav(item.id)}
                    className="m3-interactive"
                    style={{
                      display: 'flex',
                      flexDirection: railExpanded ? 'row' : 'column',
                      alignItems: 'center',
                      justifyContent: railExpanded ? 'flex-start' : 'center',
                      gap: railExpanded ? '12px' : '4px',
                      minHeight: railExpanded ? '48px' : '64px',
                      paddingInline: railExpanded ? '16px' : '6px',
                      paddingBlock: '6px',
                      border: 0,
                      borderRadius: 'var(--md-sys-shape-corner-full)',
                      background: active
                        ? 'var(--md-sys-color-secondary-container)'
                        : 'transparent',
                      color: active
                        ? 'var(--md-sys-color-on-secondary-container)'
                        : 'var(--md-sys-color-on-surface-variant)',
                      cursor: 'pointer',
                      fontSize: railExpanded
                        ? 'var(--md-sys-typescale-label-large-size)'
                        : 'var(--md-sys-typescale-label-medium-size)',
                      fontWeight: active ? 500 : 400,
                    }}
                  >
                    <span style={{ position: 'relative', zIndex: 1, display: 'inline-flex' }}>
                      {item.icon}
                    </span>
                    <span style={{ position: 'relative', zIndex: 1 }}>{item.label}</span>
                  </button>
                );
              })}
            </nav>
          </div>

          <div style={{ display: 'flex', flexDirection: 'column', gap: '8px', alignItems: railExpanded ? 'stretch' : 'center' }}>
            <button
              type="button"
              onClick={onOpenDaemonManager}
              className="m3-interactive"
              aria-label={t('switchDaemon')}
              data-testid="daemon-switch-btn"
              style={{
                display: 'flex',
                alignItems: 'center',
                justifyContent: railExpanded ? 'flex-start' : 'center',
                gap: '10px',
                minHeight: '48px',
                paddingInline: railExpanded ? '14px' : '8px',
                border: 0,
                borderRadius: 'var(--md-sys-shape-corner-full)',
                background: 'var(--md-sys-color-surface-container)',
                color: 'var(--md-sys-color-on-surface)',
                cursor: 'pointer',
                fontSize: 'var(--md-sys-typescale-label-medium-size)',
              }}
            >
              <Server size={18} style={{ flexShrink: 0, position: 'relative', zIndex: 1 }} />
              {railExpanded && (
                <span
                  style={{
                    position: 'relative',
                    zIndex: 1,
                    overflow: 'hidden',
                    textOverflow: 'ellipsis',
                    whiteSpace: 'nowrap',
                  }}
                >
                  {daemonLabel}
                </span>
              )}
            </button>

            {railExpanded && (
              <div style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
                <Segmented
                  ariaLabel={t('colorTheme')}
                  value={theme}
                  onValueChange={onChangeTheme}
                  options={[
                    { value: 'system', label: t('followSystem'), icon: <Monitor size={14} /> },
                    { value: 'light', label: t('themeLight'), icon: <Sun size={14} /> },
                    { value: 'dark', label: t('themeDark'), icon: <Moon size={14} /> },
                  ]}
                />
                <Segmented
                  ariaLabel={t('language')}
                  value={locale}
                  onValueChange={onChangeLocale}
                  options={[
                    { value: 'system', label: t('followSystem') },
                    { value: 'en', label: 'EN' },
                    { value: 'zh', label: '中文' },
                  ]}
                />
              </div>
            )}
          </div>
        </aside>
      )}

      <main
        style={{
          flex: 1,
          minWidth: 0,
          minHeight: 0,
          display: 'flex',
          flexDirection: 'column',
          overflow: 'auto',
          padding: isCompact ? '16px' : '24px',
          paddingTop: isCompact
            ? 'calc(16px + var(--inset-top, 0px))'
            : isMacOverlay && !windowState.fullscreen
              ? '32px'
              : 'calc(24px + var(--inset-top, 0px))',
          paddingBottom: isCompact
            ? 'calc(16px + var(--keyboard-height, 0px))'
            : 'calc(24px + var(--inset-bottom, 0px) + var(--keyboard-height, 0px))',
        }}
      >
        {isCompact && (
          <header
            style={{
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              marginBottom: '12px',
              minHeight: '48px',
            }}
          >
            <span
              style={{
                fontFamily: 'var(--md-sys-typescale-title-large-font)',
                fontSize: 'var(--md-sys-typescale-title-large-size)',
                fontWeight: 500,
              }}
            >
              Ride
            </span>
            <div style={{ display: 'flex', alignItems: 'center', gap: '4px' }}>
              <IconButton label={t('switchDaemon')} onClick={onOpenDaemonManager}>
                <Server size={20} />
              </IconButton>
              <IconButton
                label={t('colorTheme')}
                onClick={() =>
                  onChangeTheme(theme === 'system' ? 'light' : theme === 'light' ? 'dark' : 'system')
                }
              >
                {theme === 'dark' ? <Moon size={20} /> : theme === 'light' ? <Sun size={20} /> : <Monitor size={20} />}
              </IconButton>
            </div>
          </header>
        )}
        <div style={{ flex: 1, minHeight: 0, display: 'flex', flexDirection: 'column' }}>
          {children}
        </div>
      </main>

      {isCompact && (
        <nav
          aria-label="Primary navigation"
          data-testid="navigation-bar"
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-around',
            minHeight: 'calc(64px + var(--inset-bottom, 0px))',
            paddingBottom: 'var(--inset-bottom, 0px)',
            paddingInline: '8px',
            background: 'var(--md-sys-color-surface-container-low)',
            flexShrink: 0,
          }}
        >
          {navItems.map((item) => {
            const active = item.id === activeNav;
            return (
              <button
                key={item.id}
                type="button"
                aria-current={active ? 'page' : undefined}
                onClick={() => onSelectNav(item.id)}
                className="m3-interactive"
                style={{
                  display: 'flex',
                  flexDirection: 'column',
                  alignItems: 'center',
                  justifyContent: 'center',
                  gap: '4px',
                  minWidth: '64px',
                  minHeight: '48px',
                  border: 0,
                  background: 'transparent',
                  color: active
                    ? 'var(--md-sys-color-on-surface)'
                    : 'var(--md-sys-color-on-surface-variant)',
                  cursor: 'pointer',
                  fontSize: 'var(--md-sys-typescale-label-medium-size)',
                  fontWeight: active ? 500 : 400,
                }}
              >
                <span
                  style={{
                    display: 'inline-flex',
                    alignItems: 'center',
                    justifyContent: 'center',
                    width: '56px',
                    height: '32px',
                    borderRadius: 'var(--md-sys-shape-corner-full)',
                    background: active ? 'var(--md-sys-color-secondary-container)' : 'transparent',
                    color: active ? 'var(--md-sys-color-on-secondary-container)' : 'inherit',
                  }}
                >
                  {item.icon}
                </span>
                <span>{item.label}</span>
              </button>
            );
          })}
        </nav>
      )}
      </div>
    </div>
  );
}
