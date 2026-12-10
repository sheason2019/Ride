import { useState } from 'react';
import { Languages, Monitor, Settings } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type { ThemePreference } from '@ride/tokens';
import { Popover, PopoverContent, PopoverTrigger, SafeArea, Tooltip, TooltipContent, TooltipTrigger } from '@ride/ui';
import type { LocalePreference } from '../i18n';
import { useBackHandler } from '../state/backStack';
import { PreferenceRadioGroup, getLocaleOptions, getThemeOptions } from './PreferenceMenus';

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
  const [open, setOpen] = useState(false);

  useBackHandler(
    () => {
      setOpen(false);
      return true;
    },
    open,
  );

  const triggerBtn = (
    <button
      type="button"
      aria-label={t('appSettings')}
      data-testid="daemon-settings-btn"
      className="glass-pane-card ride-pressable pointer-events-auto flex size-9 items-center justify-center rounded-lg text-muted-foreground hover:text-foreground cursor-pointer outline-none focus-visible:ring-[3px] focus-visible:ring-ring/40"
    >
      <Settings size={16} strokeWidth={1.75} />
    </button>
  );

  return (
    <SafeArea
      top={false}
      left={false}
      minimum={{ right: 16, bottom: 16 }}
      className="pointer-events-none fixed right-0 bottom-0 z-30"
      style={{ transform: 'translateY(var(--keyboard-height, 0px))' }}
    >
    <Popover open={open} onOpenChange={setOpen}>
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
        <PreferenceRadioGroup
          label={t('colorTheme')}
          headerIcon={<Monitor size={12} aria-hidden="true" />}
          value={theme}
          options={getThemeOptions(t)}
          testIdPrefix="settings-theme"
          onChange={onChangeTheme}
        />
        <PreferenceRadioGroup
          label={t('language')}
          headerIcon={<Languages size={12} aria-hidden="true" />}
          value={locale}
          options={getLocaleOptions(t)}
          testIdPrefix="settings-locale"
          onChange={onChangeLocale}
        />
      </PopoverContent>
    </Popover>
    </SafeArea>
  );
}
