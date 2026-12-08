import { useMemo, type ReactNode } from 'react';
import {
  LayoutGrid,
  MessageSquare,
  Monitor,
  Moon,
  Plus,
  Puzzle,
  Server,
  Settings,
  Sun,
} from 'lucide-react';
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
import type { AgentView } from '../state/legacyTypes';
import type { ThemePreference } from '@ride/tokens';
import type { SettingsTabId } from '../modules/settings/SettingsScreen';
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
  agents: AgentView[];
  uiModules: SyncedUiModule[];
  legacyBridgeActive?: boolean;
  onSelectAgent: (agentId: string | null) => Promise<void>;
  onSelectNav: (nav: NavDestination) => void;
  onSelectSettingsTab?: (tab: SettingsTabId) => void;
  onChangeTheme: (theme: ThemePreference) => void;
  onOpenDaemonPage: () => void;
}

export function CommandPalette({
  open,
  onOpenChange,
  agents,
  uiModules,
  legacyBridgeActive = true,
  onSelectAgent,
  onSelectNav,
  onSelectSettingsTab,
  onChangeTheme,
  onOpenDaemonPage,
}: CommandPaletteProps) {
  const { t, i18n } = useTranslation();

  const { navAndActions, agentItems, themeItems } = useMemo(() => {
    const legacyNav: CommandPaletteItem[] = legacyBridgeActive
      ? [
          {
            id: 'action:new-chat',
            label: t('newAgent'),
            hint: t('navChat'),
            icon: <Plus className="size-4" />,
            run: async () => {
              await onSelectAgent(null);
              onSelectNav('chat');
            },
          },
          {
            id: 'nav:chat',
            label: t('navChat'),
            icon: <MessageSquare className="size-4" />,
            run: () => onSelectNav('chat'),
          },
          {
            id: 'nav:workspace',
            label: t('navWorkspace'),
            icon: <LayoutGrid className="size-4" />,
            run: () => onSelectNav('workspace'),
          },
        ]
      : [];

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
      ...legacyNav,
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

    const agentList: CommandPaletteItem[] = legacyBridgeActive
      ? agents.map((agent) => ({
          id: `agent:${agent.id}`,
          label: agent.name,
          hint: agent.model || agent.status_label,
          icon: <MessageSquare className="size-4" />,
          run: async () => {
            await onSelectAgent(agent.id);
            onSelectNav('chat');
          },
        }))
      : [];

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

    return { navAndActions: nav, agentItems: agentList, themeItems: themes };
  }, [
    agents,
    uiModules,
    legacyBridgeActive,
    onSelectAgent,
    onSelectNav,
    onSelectSettingsTab,
    onChangeTheme,
    onOpenDaemonPage,
    t,
    i18n.language,
  ]);

  const runItem = (item: CommandPaletteItem) => {
    onOpenChange(false);
    void item.run();
  };

  if (!open) return null;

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
          {renderGroup(t('agents'), agentItems)}
          {renderGroup(t('colorTheme'), themeItems)}
        </CommandList>
      </div>
    </CommandDialog>
  );
}
