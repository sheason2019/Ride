import { useMemo, type ReactNode } from 'react';
import { Monitor, Moon, Puzzle, Server, Settings, Sun } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  CommandDialog,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
  CommandShortcut,
} from '@ride/ui';
import type { SyncedUiModule } from '@ride/sdk';
import type { ThemePreference } from '@ride/tokens';
import type { SettingsTabId } from '../modules/settings/SettingsScreen';
import { useBackHandler } from '../state/backStack';
import {
  collectSortedModuleRoutes,
  resolveLocalizedTitle,
  type NavDestination,
} from '../state/moduleRoutes';

export interface CommandPaletteItem {
  id: string;
  label: string;
  hint?: string;
  icon: ReactNode;
  run: () => void | Promise<void>;
}

export interface CommandPaletteProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  uiModules: SyncedUiModule[];
  onSelectNav: (nav: NavDestination) => void;
  onSelectSettingsTab?: (tab: SettingsTabId) => void;
  onChangeTheme: (theme: ThemePreference) => void;
  onOpenDaemonPage: () => void;
}

export function CommandPalette({
  open,
  onOpenChange,
  uiModules,
  onSelectNav,
  onSelectSettingsTab,
  onChangeTheme,
  onOpenDaemonPage,
}: CommandPaletteProps) {
  const { t, i18n } = useTranslation();

  const { navAndActions, themeItems } = useMemo(() => {
    const sidebarDynamicItems: CommandPaletteItem[] = collectSortedModuleRoutes(
      uiModules,
      'sidebar',
    ).map((r) => ({
      id: r.key,
      label: resolveLocalizedTitle(r.title, r.titleI18n, i18n.language),
      hint: r.bundle,
      icon: <Puzzle className="size-4" />,
      run: () => onSelectNav(r.key),
    }));

    const settingsDynamicItems: CommandPaletteItem[] = collectSortedModuleRoutes(
      uiModules,
      'settings_tab',
    ).map((r) => ({
      id: r.settingsTabKey,
      label: resolveLocalizedTitle(r.title, r.titleI18n, i18n.language),
      hint: `${t('navSettings')} · ${r.bundle}`,
      icon: <Settings className="size-4" />,
      run: () => {
        if (onSelectSettingsTab) {
          onSelectSettingsTab(r.settingsTabKey);
        } else {
          onSelectNav('settings');
        }
      },
    }));

    const nav: CommandPaletteItem[] = [
      ...sidebarDynamicItems,
      {
        id: 'nav:settings',
        label: t('navSettings'),
        icon: <Settings className="size-4" />,
        run: () => onSelectNav('settings'),
      },
      ...settingsDynamicItems,
      {
        id: 'action:daemon',
        label: t('daemonPageTitle'),
        icon: <Server className="size-4" />,
        run: onOpenDaemonPage,
      },
    ];

    const themes: CommandPaletteItem[] = [
      {
        id: 'theme:system',
        label: `${t('colorTheme')}: ${t('followSystem')}`,
        icon: <Monitor className="size-4" />,
        run: () => onChangeTheme('system'),
      },
      {
        id: 'theme:light',
        label: `${t('colorTheme')}: ${t('themeLight')}`,
        icon: <Sun className="size-4" />,
        run: () => onChangeTheme('light'),
      },
      {
        id: 'theme:dark',
        label: `${t('colorTheme')}: ${t('themeDark')}`,
        icon: <Moon className="size-4" />,
        run: () => onChangeTheme('dark'),
      },
    ];

    return { navAndActions: nav, themeItems: themes };
  }, [
    uiModules,
    onSelectNav,
    onSelectSettingsTab,
    onChangeTheme,
    onOpenDaemonPage,
    t,
    i18n.language,
  ]);

  useBackHandler(
    () => {
      onOpenChange(false);
      return true;
    },
    open,
  );

  const runItem = (item: CommandPaletteItem) => {
    onOpenChange(false);
    void item.run();
  };

  const renderGroup = (heading: string, list: CommandPaletteItem[]) =>
    list.length > 0 ? (
      <CommandGroup heading={heading}>
        {list.map((item) => (
          <CommandItem
            key={item.id}
            value={`${item.label} ${item.hint ?? ''} ${item.id}`}
            data-testid={`command-item-${item.id}`}
            onSelect={() => runItem(item)}
          >
            {item.icon}
            <span className="flex-1 truncate font-medium">{item.label}</span>
            {item.hint && <CommandShortcut>{item.hint}</CommandShortcut>}
          </CommandItem>
        ))}
      </CommandGroup>
    ) : null;

  return (
    <CommandDialog
      open={open}
      onOpenChange={onOpenChange}
      title={t('commandPaletteTitle')}
      description={t('commandPalettePlaceholder')}
    >
      <div data-testid="command-palette">
        <CommandInput
          data-testid="command-palette-input"
          placeholder={t('commandPalettePlaceholder')}
          aria-label={t('commandPalettePlaceholder')}
        />
        <CommandList>
          <CommandEmpty>{t('noCommandMatches')}</CommandEmpty>
          {renderGroup(t('navWorkspace'), navAndActions)}
          {renderGroup(t('colorTheme'), themeItems)}
        </CommandList>
      </div>
    </CommandDialog>
  );
}
