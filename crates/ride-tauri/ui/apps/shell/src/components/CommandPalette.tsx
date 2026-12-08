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
import type { AgentView, SyncedUiModule } from '@ride/sdk';
import type { ThemePreference } from '@ride/tokens';
import type { NavDestination } from '../state/useHostShell';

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
  onSelectAgent: (agentId: string | null) => Promise<void>;
  onSelectNav: (nav: NavDestination) => void;
  onChangeTheme: (theme: ThemePreference) => void;
  onOpenDaemonManager: () => void;
}

export function CommandPalette({
  open,
  onOpenChange,
  agents,
  uiModules,
  onSelectAgent,
  onSelectNav,
  onChangeTheme,
  onOpenDaemonManager,
}: CommandPaletteProps) {
  const { t } = useTranslation();

  const { navAndActions, agentItems, themeItems } = useMemo(() => {
    const nav: CommandPaletteItem[] = [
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
      {
        id: 'nav:daemon',
        label: t('navDaemon'),
        icon: <Server className="size-4" />,
        run: () => onSelectNav('daemon'),
      },
      {
        id: 'nav:settings',
        label: t('navSettings'),
        icon: <Settings className="size-4" />,
        run: () => onSelectNav('settings'),
      },
      ...uiModules.flatMap((mod) =>
        mod.ui.routes
          .filter((r) => r.placement === 'sidebar')
          .map((r) => ({
            id: `mod:${mod.bundle}/${mod.module}`,
            label: r.title,
            hint: mod.bundle,
            icon: <Puzzle className="size-4" />,
            run: () => onSelectNav(`mod:${mod.bundle}/${mod.module}`),
          })),
      ),
      {
        id: 'action:daemon',
        label: t('switchDaemon'),
        icon: <Server className="size-4" />,
        run: onOpenDaemonManager,
      },
    ];

    const agentList: CommandPaletteItem[] = agents.map((agent) => ({
      id: `agent:${agent.id}`,
      label: agent.name,
      hint: agent.model || agent.status_label,
      icon: <MessageSquare className="size-4" />,
      run: async () => {
        await onSelectAgent(agent.id);
        onSelectNav('chat');
      },
    }));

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
  }, [agents, uiModules, onSelectAgent, onSelectNav, onChangeTheme, onOpenDaemonManager, t]);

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
