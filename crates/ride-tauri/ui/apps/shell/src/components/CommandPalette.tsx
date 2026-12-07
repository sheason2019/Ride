import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import {
  LayoutGrid,
  MessageSquare,
  Monitor,
  Moon,
  Plus,
  Puzzle,
  Search,
  Server,
  Settings,
  Sun,
} from 'lucide-react';
import { useTranslation } from 'react-i18next';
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
  const inputRef = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState('');
  const [cursor, setCursor] = useState(0);

  useEffect(() => {
    if (open) {
      setQuery('');
      setCursor(0);
      requestAnimationFrame(() => inputRef.current?.focus());
    }
  }, [open]);

  const items = useMemo<CommandPaletteItem[]>(() => {
    const out: CommandPaletteItem[] = [
      {
        id: 'action:new-chat',
        label: t('newAgent'),
        hint: t('navChat'),
        icon: <Plus size={16} />,
        run: async () => {
          await onSelectAgent(null);
          onSelectNav('chat');
        },
      },
      {
        id: 'nav:chat',
        label: t('navChat'),
        icon: <MessageSquare size={16} />,
        run: () => onSelectNav('chat'),
      },
      {
        id: 'nav:workspace',
        label: t('navWorkspace'),
        icon: <LayoutGrid size={16} />,
        run: () => onSelectNav('workspace'),
      },
      {
        id: 'nav:settings',
        label: t('navSettings'),
        icon: <Settings size={16} />,
        run: () => onSelectNav('settings'),
      },
      ...uiModules.flatMap((mod) =>
        mod.ui.routes
          .filter((r) => r.placement === 'sidebar')
          .map((r) => ({
            id: `mod:${mod.bundle}/${mod.module}`,
            label: r.title,
            hint: mod.bundle,
            icon: <Puzzle size={16} />,
            run: () => onSelectNav(`mod:${mod.bundle}/${mod.module}`),
          })),
      ),
      ...agents.map((agent) => ({
        id: `agent:${agent.id}`,
        label: agent.name,
        hint: agent.model || agent.status_label,
        icon: <MessageSquare size={16} />,
        run: async () => {
          await onSelectAgent(agent.id);
          onSelectNav('chat');
        },
      })),
      {
        id: 'action:daemon',
        label: t('switchDaemon'),
        icon: <Server size={16} />,
        run: onOpenDaemonManager,
      },
      {
        id: 'theme:system',
        label: `${t('colorTheme')}: ${t('followSystem')}`,
        icon: <Monitor size={16} />,
        run: () => onChangeTheme('system'),
      },
      {
        id: 'theme:light',
        label: `${t('colorTheme')}: ${t('themeLight')}`,
        icon: <Sun size={16} />,
        run: () => onChangeTheme('light'),
      },
      {
        id: 'theme:dark',
        label: `${t('colorTheme')}: ${t('themeDark')}`,
        icon: <Moon size={16} />,
        run: () => onChangeTheme('dark'),
      },
    ];
    const q = query.trim().toLowerCase();
    if (!q) return out;
    return out.filter(
      (item) =>
        item.label.toLowerCase().includes(q) ||
        (item.hint && item.hint.toLowerCase().includes(q)),
    );
  }, [agents, uiModules, onSelectAgent, onSelectNav, onChangeTheme, onOpenDaemonManager, query, t]);

  useEffect(() => {
    setCursor(0);
  }, [query]);

  if (!open) return null;

  const activeIndex = items.length === 0 ? -1 : Math.min(cursor, items.length - 1);

  const runItem = (item: CommandPaletteItem) => {
    onOpenChange(false);
    void item.run();
  };

  return (
    <div
      data-testid="command-palette"
      role="dialog"
      aria-modal="true"
      aria-label={t('commandPaletteTitle')}
      onClick={() => onOpenChange(false)}
      style={{
        position: 'fixed',
        inset: 0,
        zIndex: 100,
        background: 'var(--md-sys-color-scrim)',
        display: 'flex',
        alignItems: 'flex-start',
        justifyContent: 'center',
        paddingTop: 'min(14vh, 110px)',
        paddingInline: '16px',
      }}
    >
      <div
        onClick={(e) => e.stopPropagation()}
        style={{
          width: '100%',
          maxWidth: '540px',
          background: 'var(--md-sys-color-surface-container-high)',
          borderRadius: '20px',
          boxShadow: 'var(--md-sys-elevation-level4)',
          overflow: 'hidden',
          display: 'flex',
          flexDirection: 'column',
        }}
      >
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            gap: '10px',
            padding: '12px 16px',
            borderBottom: '1px solid var(--md-sys-color-outline-variant)',
          }}
        >
          <Search size={18} style={{ color: 'var(--md-sys-color-on-surface-variant)' }} />
          <input
            ref={inputRef}
            data-testid="command-palette-input"
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t('commandPalettePlaceholder')}
            aria-label={t('commandPalettePlaceholder')}
            onKeyDown={(e) => {
              if (e.key === 'Escape') {
                e.preventDefault();
                e.stopPropagation();
                onOpenChange(false);
                return;
              }
              if (e.key === 'ArrowDown' && items.length > 0) {
                e.preventDefault();
                setCursor((c) => (c + 1) % items.length);
                return;
              }
              if (e.key === 'ArrowUp' && items.length > 0) {
                e.preventDefault();
                setCursor((c) => (c - 1 + items.length) % items.length);
                return;
              }
              if (e.key === 'Enter' && activeIndex >= 0 && items[activeIndex]) {
                e.preventDefault();
                runItem(items[activeIndex]);
              }
            }}
            style={{
              flex: 1,
              border: 0,
              outline: 'none',
              background: 'transparent',
              color: 'var(--md-sys-color-on-surface)',
              fontSize: 'var(--md-sys-typescale-body-large-size)',
              fontFamily: 'inherit',
            }}
          />
          <span style={{ fontSize: '11px', color: 'var(--md-sys-color-on-surface-variant)' }}>
            ESC
          </span>
        </div>

        <div
          role="listbox"
          style={{
            maxHeight: '360px',
            overflowY: 'auto',
            padding: '8px',
            display: 'flex',
            flexDirection: 'column',
            gap: '2px',
          }}
        >
          {items.length === 0 ? (
            <div
              style={{
                padding: '20px 12px',
                textAlign: 'center',
                color: 'var(--md-sys-color-on-surface-variant)',
                fontSize: '13px',
              }}
            >
              {t('noCommandMatches')}
            </div>
          ) : (
            items.map((item, idx) => {
              const selected = idx === activeIndex;
              return (
                <button
                  key={item.id}
                  type="button"
                  role="option"
                  aria-selected={selected}
                  data-testid={`command-item-${item.id}`}
                  onClick={() => runItem(item)}
                  style={{
                    display: 'flex',
                    alignItems: 'center',
                    gap: '10px',
                    padding: '10px 12px',
                    border: 0,
                    borderRadius: '12px',
                    cursor: 'pointer',
                    textAlign: 'left',
                    background: selected
                      ? 'var(--md-sys-color-secondary-container)'
                      : 'transparent',
                    color: selected
                      ? 'var(--md-sys-color-on-secondary-container)'
                      : 'var(--md-sys-color-on-surface)',
                  }}
                >
                  <span style={{ display: 'inline-flex', flexShrink: 0 }}>{item.icon}</span>
                  <span style={{ flex: 1, fontWeight: 500 }}>{item.label}</span>
                  {item.hint && (
                    <span
                      style={{
                        fontSize: '12px',
                        color: 'var(--md-sys-color-on-surface-variant)',
                      }}
                    >
                      {item.hint}
                    </span>
                  )}
                </button>
              );
            })
          )}
        </div>
      </div>
    </div>
  );
}
