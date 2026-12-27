import { useState } from 'react';
import { RotateCw, X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { detectPlatform } from '@ride/sdk';
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuTrigger,
  cn,
  formatCjkSpacing,
} from '@ride/ui';
import { resolveWorkspaceTabTitle, type WorkspaceFrame } from '../state/useWorkspaceTabs';

function ConsoleTabIcon({ className }: { className?: string }) {
  return (
    <svg
      width="16"
      height="16"
      viewBox="0 0 16 16"
      fill="none"
      aria-hidden="true"
      className={className}
    >
      <rect x="1.1" y="2.6" width="13.8" height="4.3" rx="1.2" stroke="currentColor" strokeWidth="1.2" />
      <rect x="1.1" y="9.1" width="13.8" height="4.3" rx="1.2" stroke="currentColor" strokeWidth="1.2" />
      <circle cx="3.6" cy="4.75" r="0.75" fill="currentColor" />
      <circle cx="3.6" cy="11.25" r="0.75" fill="currentColor" />
    </svg>
  );
}

function AppTabIcon({ className }: { className?: string }) {
  return (
    <svg
      width="16"
      height="16"
      viewBox="0 0 16 16"
      fill="none"
      aria-hidden="true"
      className={className}
    >
      <rect x="1.1" y="2.6" width="13.8" height="10.8" rx="1.8" stroke="currentColor" strokeWidth="1.2" />
      <line x1="1.5" y1="5.6" x2="14.5" y2="5.6" stroke="currentColor" strokeWidth="1.15" />
    </svg>
  );
}

function TabCloseIcon() {
  return (
    <svg
      width="9"
      height="9"
      viewBox="0 0 9 9"
      fill="none"
      aria-hidden="true"
      className="pointer-events-none block"
    >
      <path
        d="M0.5 0.5L8.5 8.5M8.5 0.5L0.5 8.5"
        stroke="currentColor"
        strokeWidth="1.05"
        strokeLinecap="butt"
      />
    </svg>
  );
}

export interface DesktopTabStripProps {
  tabs: WorkspaceFrame[];
  activeTabId: string | null;
  centralActive: boolean;
  pendingModuleCount: number;
  locale: string;
  onActivateCentral: () => void;
  onActivateTab: (moduleId: string) => void;
  onCloseTab: (moduleId: string) => void;
  onReloadTab?: (moduleId: string) => void;
  onCloseOtherTabs?: (moduleId: string) => void;
  onCloseTabsToRight?: (moduleId: string) => void;
  onCloseAllTabs?: () => void;
}

const TAB_SHELL_CLASS =
  'pointer-events-auto group relative flex h-8 max-w-[240px] min-w-[104px] flex-1 items-center';

function InactiveHoverPlate() {
  return (
    <span
      aria-hidden="true"
      className="pointer-events-none absolute inset-x-[2px] top-[2px] bottom-[3px] rounded-[5px] bg-transparent transition-colors duration-100 group-hover:bg-foreground/[0.065] group-active:bg-foreground/[0.10]"
    />
  );
}

function TabSeparator({ hidden }: { hidden: boolean }) {
  return (
    <span
      aria-hidden="true"
      className={cn(
        'pointer-events-none absolute top-1/2 right-0 h-4 w-px -translate-y-1/2 bg-glass-lead-line transition-opacity duration-100',
        hidden ? 'opacity-0' : 'opacity-100',
      )}
    />
  );
}

export function DesktopTabStrip({
  tabs,
  activeTabId,
  centralActive,
  pendingModuleCount,
  locale,
  onActivateCentral,
  onActivateTab,
  onCloseTab,
  onReloadTab,
  onCloseOtherTabs,
  onCloseTabsToRight,
  onCloseAllTabs,
}: DesktopTabStripProps) {
  const { t } = useTranslation();
  const [hoveredKey, setHoveredKey] = useState<string | null>(null);
  const closeShortcut = detectPlatform() === 'macos' ? '⌘W' : 'Ctrl+W';

  const centralRightNeighborId = tabs[0]?.id ?? null;
  const hideCentralDivider =
    centralActive ||
    hoveredKey === '__central__' ||
    (centralRightNeighborId !== null &&
      (activeTabId === centralRightNeighborId || hoveredKey === centralRightNeighborId));

  const centralTabDiv = (
    <div
      data-winui-tab-item="true"
      data-winui-tab-active={centralActive ? 'true' : undefined}
      onMouseEnter={() => setHoveredKey('__central__')}
      onMouseLeave={() => setHoveredKey((k) => (k === '__central__' ? null : k))}
      className={TAB_SHELL_CLASS}
    >
      {!centralActive && <InactiveHoverPlate />}
      <button
        type="button"
        role="tab"
        aria-selected={centralActive}
        data-testid="desktop-tab-central"
        onClick={onActivateCentral}
        className={cn(
          'relative z-10 flex h-full w-full min-w-0 cursor-default items-center gap-2.5 rounded-t-[8px] pr-2 pl-[9px] text-left text-[12px] leading-4 outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring',
          centralActive
            ? 'font-semibold text-foreground'
            : 'font-normal text-foreground/75 group-hover:text-foreground',
        )}
      >
        <ConsoleTabIcon
          className={cn(
            'shrink-0',
            centralActive
              ? 'text-foreground/90'
              : 'text-foreground/65 group-hover:text-foreground/90',
          )}
        />
        <span className="min-w-0 flex-1 truncate">{t('consoleTab')}</span>
        {pendingModuleCount > 0 && (
          <span
            data-testid="desktop-tab-central-badge"
            aria-hidden="true"
            className="size-1.5 shrink-0 rounded-full bg-amber-500"
          />
        )}
      </button>
      {tabs.length > 0 && <TabSeparator hidden={hideCentralDivider} />}
    </div>
  );

  return (
    <div
      role="tablist"
      aria-label={t('workspaceTabsLabel')}
      data-testid="desktop-tab-strip"
      className="pointer-events-none relative z-10 flex h-full min-w-0 flex-1 items-end gap-0 overflow-x-auto pt-2 pr-14 pl-2 [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
    >
      <ContextMenu>
        <ContextMenuTrigger render={centralTabDiv} />
        <ContextMenuContent data-testid="desktop-tab-ctx-menu-central">
          <ContextMenuItem
            disabled={tabs.length === 0}
            data-testid="desktop-tab-ctx-central-close-others"
            onClick={() => onCloseAllTabs?.()}
          >
            <X className="size-3.5" />
            <span>{t('closeOtherTabs')}</span>
          </ContextMenuItem>
        </ContextMenuContent>
      </ContextMenu>

      {tabs.map((tab, index) => {
        const isActive = activeTabId === tab.id;
        const rightNeighbor = tabs[index + 1];
        const hideRightDivider =
          isActive ||
          hoveredKey === tab.id ||
          (rightNeighbor !== undefined &&
            (activeTabId === rightNeighbor.id || hoveredKey === rightNeighbor.id));
        const title = resolveWorkspaceTabTitle(tab, locale);
        const closeLabel = formatCjkSpacing(t('closeTabNamed', { title }));

        const moduleTabDiv = (
          <div
            data-winui-tab-item="true"
            data-winui-tab-active={isActive ? 'true' : undefined}
            onMouseEnter={() => setHoveredKey(tab.id)}
            onMouseLeave={() => setHoveredKey((k) => (k === tab.id ? null : k))}
            onMouseDown={(e) => {
              if (e.button === 1) e.preventDefault();
            }}
            onAuxClick={(e) => {
              if (e.button === 1) {
                e.preventDefault();
                onCloseTab(tab.id);
              }
            }}
            className={TAB_SHELL_CLASS}
          >
            {!isActive && <InactiveHoverPlate />}
            <button
              type="button"
              role="tab"
              aria-selected={isActive}
              data-testid={`desktop-tab-${tab.mod.storage_key}`}
              title={title}
              onClick={() => onActivateTab(tab.id)}
              className={cn(
                'relative z-10 flex h-full min-w-0 flex-1 cursor-default items-center gap-2.5 rounded-tl-[8px] pr-1 pl-[9px] text-left text-[12px] leading-4 outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring',
                isActive
                  ? 'font-semibold text-foreground'
                  : 'font-normal text-foreground/75 group-hover:text-foreground',
              )}
            >
              <AppTabIcon
                className={cn(
                  'shrink-0',
                  isActive
                    ? 'text-foreground/90'
                    : 'text-foreground/65 group-hover:text-foreground/90',
                )}
              />
              <span
                className={cn(
                  'min-w-0 flex-1 truncate',
                  title === tab.mod.id && 'font-mono',
                )}
              >
                {title}
              </span>
            </button>
            <button
              type="button"
              data-testid={`desktop-tab-close-${tab.mod.storage_key}`}
              aria-label={closeLabel}
              title={closeLabel}
              onClick={(e) => {
                e.stopPropagation();
                onCloseTab(tab.id);
              }}
              className={cn(
                'relative z-10 mr-1 inline-flex h-6 w-8 shrink-0 cursor-default items-center justify-center rounded-[4px] text-foreground/80 transition-[opacity,background-color,color] duration-100 hover:bg-foreground/[0.08] hover:text-foreground active:bg-foreground/[0.13] focus-visible:opacity-100 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring',
                isActive ? 'opacity-90 hover:opacity-100' : 'opacity-65 group-hover:opacity-90 hover:opacity-100',
              )}
            >
              <TabCloseIcon />
            </button>
            {index < tabs.length - 1 && <TabSeparator hidden={hideRightDivider} />}
          </div>
        );

        return (
          <ContextMenu key={tab.id}>
            <ContextMenuTrigger render={moduleTabDiv} />
            <ContextMenuContent data-testid={`desktop-tab-ctx-menu-${tab.mod.storage_key}`}>
              <ContextMenuItem
                data-testid={`desktop-tab-ctx-reload-${tab.mod.storage_key}`}
                onClick={() => onReloadTab?.(tab.id)}
              >
                <RotateCw className="size-3.5" />
                <span>{t('reloadTab')}</span>
              </ContextMenuItem>
              <ContextMenuSeparator />
              <ContextMenuItem
                data-testid={`desktop-tab-ctx-close-${tab.mod.storage_key}`}
                onClick={() => onCloseTab(tab.id)}
              >
                <X className="size-3.5" />
                <span>{t('closeTab')}</span>
                <span className="ml-auto pl-4 text-xs text-muted-foreground">{closeShortcut}</span>
              </ContextMenuItem>
              <ContextMenuItem
                disabled={tabs.length <= 1}
                data-testid={`desktop-tab-ctx-close-others-${tab.mod.storage_key}`}
                onClick={() => onCloseOtherTabs?.(tab.id)}
              >
                <span aria-hidden="true" className="size-3.5 shrink-0" />
                <span>{t('closeOtherTabs')}</span>
              </ContextMenuItem>
              <ContextMenuItem
                disabled={index >= tabs.length - 1}
                data-testid={`desktop-tab-ctx-close-right-${tab.mod.storage_key}`}
                onClick={() => onCloseTabsToRight?.(tab.id)}
              >
                <span aria-hidden="true" className="size-3.5 shrink-0" />
                <span>{t('closeTabsToRight')}</span>
              </ContextMenuItem>
            </ContextMenuContent>
          </ContextMenu>
        );
      })}
    </div>
  );
}
