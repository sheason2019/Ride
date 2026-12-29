import { useState } from 'react';
import { Activity, Info, Languages, Monitor, Settings } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type { ThemePreference } from '@ride/tokens';
import {
  Badge,
  Button,
  Popover,
  PopoverContent,
  PopoverTrigger,
  PreferenceRadioGroup,
  SafeArea,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
  TopFab,
  getLocaleOptions,
  getThemeOptions,
} from '@ride/ui';
import type { LocalePreference } from '../i18n';
import { useBackHandler } from '../state/backStack';

export function CentralAppSettingsButton({
  theme,
  locale,
  availableUpdateVersion,
  onChangeTheme,
  onChangeLocale,
  onOpenResources,
  onOpenAbout,
}: {
  theme: ThemePreference;
  locale: LocalePreference;
  availableUpdateVersion?: string | null;
  onChangeTheme: (theme: ThemePreference) => void;
  onChangeLocale: (locale: LocalePreference) => void;
  onOpenResources?: () => void;
  onOpenAbout?: () => void;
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
    <TopFab
      label={t('appSettings')}
      data-testid="central-settings-btn"
      className="relative"
    >
      <Settings size={18} strokeWidth={1.75} />
      {availableUpdateVersion ? (
        <span
          aria-hidden="true"
          data-testid="central-settings-update-dot"
          className="pointer-events-none absolute top-1 right-1 size-2 rounded-full bg-primary ring-2 ring-background"
        />
      ) : null}
    </TopFab>
  );

  return (
    <SafeArea
      top={false}
      left={false}
      minimum={{ right: 20, bottom: 20 }}
      bottomInset="keyboard"
      className="pointer-events-none fixed right-0 bottom-0 z-30"
    >
    <Popover open={open} onOpenChange={setOpen}>
      <Tooltip>
        <TooltipTrigger render={<PopoverTrigger render={triggerBtn} />} />
        <TooltipContent side="left">{t('appSettings')}</TooltipContent>
      </Tooltip>

      <PopoverContent
        side="top"
        align="end"
        sideOffset={10}
        data-testid="central-settings-popover"
        className="w-72 p-4 flex flex-col gap-4"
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
        {(onOpenResources || onOpenAbout) && (
          <div className="flex flex-col gap-1 border-t border-glass-lead-line-subtle pt-3">
            {onOpenResources && (
              <Button
                variant="ghost"
                size="sm"
                data-testid="settings-open-resources-btn"
                leadingIcon={<Activity size={14} aria-hidden="true" />}
                className="w-full justify-start"
                onClick={() => {
                  setOpen(false);
                  onOpenResources();
                }}
              >
                {t('resourceMonitorTitle')}
              </Button>
            )}
            {onOpenAbout && (
              <Button
                variant="ghost"
                size="sm"
                data-testid="settings-open-about-btn"
                leadingIcon={<Info size={14} aria-hidden="true" />}
                className="w-full justify-start"
                onClick={() => {
                  setOpen(false);
                  onOpenAbout();
                }}
              >
                <span className="truncate">{t('aboutRide')}</span>
                {availableUpdateVersion ? (
                  <Badge
                    variant="default"
                    data-testid="settings-about-update-badge"
                    className="ml-auto shrink-0 font-mono tabular-nums"
                  >
                    v{availableUpdateVersion}
                  </Badge>
                ) : null}
              </Button>
            )}
          </div>
        )}
      </PopoverContent>
    </Popover>
    </SafeArea>
  );
}
