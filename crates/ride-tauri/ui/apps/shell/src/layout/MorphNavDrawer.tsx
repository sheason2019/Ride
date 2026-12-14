import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { useReducedMotion, type Transition } from 'motion/react';
import * as m from 'motion/react-m';
import { Languages, Menu, Monitor, Search, Server, Settings, X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { cn, IconButton, Popover, PopoverContent, PopoverTrigger } from '@ride/ui';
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
const FAB_SIZE_PX = 48;
const PANEL_MAX_WIDTH_PX = 308;

/**
 * Single-surface morph: one resident fixed container IS the 48px FAB when
 * closed and the drawer panel when open. A short spring animates the
 * container's own width/height between the FAB footprint and the panel
 * size (constant 24px radius, card material/shadow throughout), so the
 * expansion is one physical surface deforming in place — no second
 * component, no AnimatePresence mode="wait", no layoutId FLIP projection.
 *
 * Both child layers are absolutely positioned at fixed sizes and never
 * resize with the container, so animating the shell cannot reflow text
 * or repaint squashed content: the trigger icon cross-fades out and the
 * fixed-width content layer cross-fades in. The container is `fixed`
 * (out of document flow) with `contain: layout style`, keeping the
 * width/height animation off the page layout entirely. The container
 * explicitly opts back into pointer events: the FAB bar hosting it is
 * `pointer-events-none`, and inheritance would otherwise let every real
 * touch fall through to the guest iframe underneath the FAB. The spring
 * is critically damped (no overshoot past the final size) and the content
 * fade is delayed until the morph geometry has essentially settled, so
 * the clip opening can never read as the content sliding downward; the
 * content itself never translates, it only fades.
 */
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
  const reducedMotion = Boolean(useReducedMotion());
  const contentRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const wasOpenRef = useRef(false);
  const isConnected = connectionReady ?? daemonReady;

  const close = useCallback(() => onOpenChange(false), [onOpenChange]);

  useBackHandler(() => {
    close();
    return true;
  }, open);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !e.defaultPrevented) {
        e.preventDefault();
        close();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [open, close]);

  // Panel size: width from the viewport (same 24px page margins and safe
  // area insets as the CSS formula), height measured from the fixed-width
  // content layer, which is laid out at all times inside the clipped
  // container.
  const [panelSize, setPanelSize] = useState({
    width: PANEL_MAX_WIDTH_PX,
    height: 363,
  });
  useLayoutEffect(() => {
    const computeWidth = () => {
      const cs = getComputedStyle(document.documentElement);
      const inset = (name: string) => {
        const v = parseFloat(cs.getPropertyValue(name));
        return Number.isFinite(v) ? v : 0;
      };
      return Math.max(
        FAB_SIZE_PX,
        Math.min(
          PANEL_MAX_WIDTH_PX,
          window.innerWidth - 24 - inset('--inset-left') - inset('--inset-right'),
        ),
      );
    };
    const measure = () => {
      const width = computeWidth();
      const height = contentRef.current?.offsetHeight ?? 0;
      setPanelSize((prev) => {
        const next = {
          width,
          height: height > 0 ? height : prev.height,
        };
        return prev.width === next.width && prev.height === next.height ? prev : next;
      });
    };
    measure();
    window.addEventListener('resize', measure);
    let observer: ResizeObserver | undefined;
    if (typeof ResizeObserver !== 'undefined' && contentRef.current) {
      observer = new ResizeObserver(measure);
      observer.observe(contentRef.current);
    }
    return () => {
      window.removeEventListener('resize', measure);
      observer?.disconnect();
    };
  }, []);

  // Content/scrim stay painted through the closing morph, then leave the
  // tab order, hit-testing, and accessibility tree. The container itself
  // never hides — closed, it is the FAB.
  const [contentGone, setContentGone] = useState(!open);
  const [prevOpen, setPrevOpen] = useState(open);
  if (prevOpen !== open) {
    setPrevOpen(open);
    if (open) setContentGone(false);
  }
  useEffect(() => {
    if (open) return;
    const id = setTimeout(() => setContentGone(true), reducedMotion ? 90 : 180);
    return () => clearTimeout(id);
  }, [open, reducedMotion]);

  useEffect(() => {
    // preventScroll is load-bearing: the panel is overflow-hidden, so a
    // plain focus() scrolls the panel itself (~56px) to reveal the button,
    // making the whole content visibly slide during the morph. Focus for
    // this morph must never scroll anything.
    if (open) {
      wasOpenRef.current = true;
      (
        contentRef.current?.querySelector<HTMLElement>('[data-drawer-initial-focus]') ??
        contentRef.current?.querySelector<HTMLElement>('button, [href], input')
      )?.focus({ preventScroll: true });
    } else if (wasOpenRef.current) {
      wasOpenRef.current = false;
      triggerRef.current?.focus({ preventScroll: true });
    }
  }, [open]);

  const onPanelKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.key !== 'Tab') return;
    const panel = contentRef.current;
    if (!panel) return;
    const focusables = [
      ...panel.querySelectorAll<HTMLElement>(
        'button:not([disabled]), [href], input:not([disabled]), [tabindex]:not([tabindex="-1"])',
      ),
    ].filter((el) => !el.closest('[inert]'));
    if (focusables.length === 0) return;
    const first = focusables[0];
    const last = focusables[focusables.length - 1];
    if (e.shiftKey && document.activeElement === first) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && document.activeElement === last) {
      e.preventDefault();
      first.focus();
    }
  };

  const selectNav = (id: NavDestination) => {
    close();
    onSelectNav(id);
  };

  const morphTransition: Transition = reducedMotion
    ? { duration: 0.08 }
    : { type: 'spring', stiffness: 480, damping: 42, mass: 0.8 };
  const containerAnimate = {
    width: open ? panelSize.width : FAB_SIZE_PX,
    height: open ? panelSize.height : FAB_SIZE_PX,
  };
  const contentAnimate = {
    opacity: open ? 1 : 0,
    transition: {
      duration: reducedMotion ? 0.08 : 0.14,
      delay: !open || reducedMotion ? 0 : 0.16,
    } satisfies Transition,
  };
  const triggerAnimate = {
    opacity: open ? 0 : 1,
    transition: {
      duration: 0.08,
      delay: !open && !reducedMotion ? 0.1 : 0,
    } satisfies Transition,
  };
  const scrimTransition: Transition = { duration: reducedMotion ? 0.08 : 0.16 };
  const contentVisibility = contentGone && !open ? 'hidden' : 'visible';

  return (
    <>
      <m.div
        data-testid="nav-drawer-scrim"
        aria-hidden="true"
        initial={false}
        animate={{ opacity: open ? 1 : 0 }}
        transition={scrimTransition}
        onClick={close}
        className={cn(
          'glass-scrim fixed -inset-2 z-40',
          open ? 'pointer-events-auto' : 'pointer-events-none',
        )}
        style={{ visibility: contentVisibility, willChange: 'opacity' }}
      />

      <m.div
        data-testid="nav-drawer-panel"
        data-reduced-motion={reducedMotion ? 'true' : 'false'}
        initial={false}
        animate={containerAnimate}
        transition={morphTransition}
        onKeyDown={onPanelKeyDown}
        className="glass-pane-drawer pointer-events-auto fixed z-50 overflow-hidden text-foreground"
        style={{
          top: 'calc(var(--ride-top-bar-offset, var(--ride-top-bar-pad, 12px)) + var(--inset-top, 0px))',
          left: 'calc(var(--ride-top-bar-pad, 12px) + var(--inset-left, 0px))',
          borderRadius: '24px',
          contain: 'layout style',
          willChange: 'width, height',
        }}
      >
        <m.button
          ref={triggerRef}
          type="button"
          initial={false}
          animate={triggerAnimate}
          inert={open || undefined}
          aria-hidden={open || undefined}
          data-testid="top-fab-drawer-trigger"
          aria-expanded={open}
          aria-haspopup="dialog"
          aria-controls={PANEL_ID}
          aria-label={t('expandSidebar')}
          title={t('expandSidebar')}
          onClick={() => onOpenChange(true)}
          className="absolute top-0 left-0 inline-flex h-[var(--ride-top-fab-size,48px)] w-[var(--ride-top-fab-size,48px)] cursor-pointer items-center justify-center rounded-full text-foreground outline-none select-none focus-visible:ring-[3px] focus-visible:ring-ring/40"
          style={{ willChange: 'opacity' }}
        >
          <span aria-hidden="true" className="inline-flex items-center justify-center">
            <Menu size={20} strokeWidth={1.75} />
          </span>
          {(pendingBundleCount > 0 ||
            navItems.some((item) => (item.badge ?? 0) > 0) ||
            secondaryNavItems.some((item) => (item.badge ?? 0) > 0)) && (
            <span
              aria-hidden="true"
              data-testid="top-fab-pending-dot"
              className="absolute top-1.5 right-1.5 size-2.5 rounded-full bg-amber-500 ring-2 ring-background"
            />
          )}
        </m.button>

        <m.div
          ref={contentRef}
          id={PANEL_ID}
          role="dialog"
          aria-modal="true"
          aria-label="Ride"
          aria-hidden={!open || undefined}
          inert={!open || undefined}
          data-testid="nav-drawer-content"
          initial={false}
          animate={contentAnimate}
          className="absolute top-0 left-0 flex flex-col gap-3 overflow-x-hidden overflow-y-auto overscroll-contain p-3"
          style={{
            width: panelSize.width,
            maxHeight:
              'calc(100dvh - var(--ride-top-bar-offset, var(--ride-top-bar-pad, 12px)) - var(--inset-top, 0px) - var(--ride-top-bar-pad, 12px))',
            visibility: contentVisibility,
            pointerEvents: open ? 'auto' : 'none',
            transform: 'none',
            willChange: 'opacity',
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
        </m.div>
      </m.div>
    </>
  );
}
