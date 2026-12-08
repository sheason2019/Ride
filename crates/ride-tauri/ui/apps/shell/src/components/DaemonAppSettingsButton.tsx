import { Languages, Monitor, Moon, Settings, Sun } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type { ThemePreference } from '@ride/tokens';
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
  cn,
} from '@ride/ui';
import type { LocalePreference } from '../i18n';

export function DaemonAppSettingsButton({
  theme,
  locale,
  onChangeTheme,
  onChangeLocale,
}: {
  theme: ThemePreference;
  locale: LocalePreference;
  onChangeTheme: (theme: ThemePreference) => void;
  onChangeLocale: (locale: LocalePreference) => void;
}) {
  const { t } = useTranslation();

  const themeOptions: ReadonlyArray<{
    value: ThemePreference;
    label: string;
    Icon: typeof Monitor;
  }> = [
    { value: 'system', label: t('followSystem'), Icon: Monitor },
    { value: 'light', label: t('themeLight'), Icon: Sun },
    { value: 'dark', label: t('themeDark'), Icon: Moon },
  ];

  const localeOptions: ReadonlyArray<{ value: LocalePreference; label: string }> = [
    { value: 'system', label: t('followSystem') },
    { value: 'zh', label: '中文' },
    { value: 'en', label: 'English' },
  ];

  const triggerBtn = (
    <button
      type="button"
      aria-label={t('appSettings')}
      data-testid="daemon-settings-btn"
      style={{
        right: 'calc(20px + var(--inset-right, 0px))',
        bottom: 'calc(20px + var(--inset-bottom, 0px))',
      }}
      className="glass-pane-card ride-pressable fixed z-30 flex size-9 items-center justify-center rounded-lg text-muted-foreground hover:text-foreground cursor-pointer outline-none focus-visible:ring-[3px] focus-visible:ring-ring/40"
    >
      <Settings size={16} strokeWidth={1.75} />
    </button>
  );

  return (
    <Popover>
      <Tooltip>
        <TooltipTrigger render={<PopoverTrigger render={triggerBtn} />} />
        <TooltipContent side="left">{t('appSettings')}</TooltipContent>
      </Tooltip>

      <PopoverContent
        surface="card"
        side="top"
        align="end"
        sideOffset={10}
        data-testid="daemon-settings-popover"
        className="w-72 p-4 flex flex-col gap-4 border-0"
      >
        <div className="flex flex-col gap-1.5">
          <div className="flex items-center gap-1.5 text-[11px] font-medium text-muted-foreground">
            <Monitor size={12} aria-hidden="true" />
            <span>{t('colorTheme')}</span>
          </div>
          <div
            role="radiogroup"
            aria-label={t('colorTheme')}
            className="grid grid-cols-3 gap-0.5 rounded-lg border border-foreground/[0.07] bg-foreground/[0.04] p-0.5"
          >
            {themeOptions.map(({ value, label, Icon }) => {
              const selected = theme === value;
              return (
                <button
                  key={value}
                  type="button"
                  role="radio"
                  aria-checked={selected}
                  data-testid={`settings-theme-${value}`}
                  onClick={() => onChangeTheme(value)}
                  className={cn(
                    'inline-flex h-7 items-center justify-center gap-1 rounded-md px-2 text-xs font-medium transition-colors outline-none cursor-pointer focus-visible:ring-2 focus-visible:ring-ring/50',
                    selected
                      ? 'bg-white/70 dark:bg-white/[0.12] text-foreground shadow-xs'
                      : 'text-muted-foreground hover:text-foreground',
                  )}
                >
                  <Icon size={12} aria-hidden="true" />
                  <span className="truncate">{label}</span>
                </button>
              );
            })}
          </div>
        </div>

        <div className="flex flex-col gap-1.5">
          <div className="flex items-center gap-1.5 text-[11px] font-medium text-muted-foreground">
            <Languages size={12} aria-hidden="true" />
            <span>{t('language')}</span>
          </div>
          <div
            role="radiogroup"
            aria-label={t('language')}
            className="grid grid-cols-3 gap-0.5 rounded-lg border border-foreground/[0.07] bg-foreground/[0.04] p-0.5"
          >
            {localeOptions.map(({ value, label }) => {
              const selected = locale === value;
              return (
                <button
                  key={value}
                  type="button"
                  role="radio"
                  aria-checked={selected}
                  data-testid={`settings-locale-${value}`}
                  onClick={() => onChangeLocale(value)}
                  className={cn(
                    'inline-flex h-7 items-center justify-center rounded-md px-2 text-xs font-medium transition-colors outline-none cursor-pointer focus-visible:ring-2 focus-visible:ring-ring/50',
                    selected
                      ? 'bg-white/70 dark:bg-white/[0.12] text-foreground shadow-xs'
                      : 'text-muted-foreground hover:text-foreground',
                  )}
                >
                  <span className="truncate">{label}</span>
                </button>
              );
            })}
          </div>
        </div>
      </PopoverContent>
    </Popover>
  );
}
