import { Check, Languages, Monitor, Moon, Sun } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuTrigger,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
  cn,
} from '@ride/ui';
import type { ThemePreference } from '@ride/tokens';
import type { LocalePreference } from '../i18n';

export function ThemeMenu({
  theme,
  onChangeTheme,
  side = 'top',
  align = 'start',
  iconOnly = false,
}: {
  theme: ThemePreference;
  onChangeTheme: (theme: ThemePreference) => void;
  side?: 'top' | 'bottom';
  align?: 'start' | 'end';
  iconOnly?: boolean;
}) {
  const { t } = useTranslation();
  const ThemeIcon = theme === 'dark' ? Moon : theme === 'light' ? Sun : Monitor;
  const currentLabel =
    theme === 'system'
      ? t('followSystem')
      : theme === 'light'
        ? t('themeLight')
        : t('themeDark');

  const triggerButton = (
    <button
      type="button"
      aria-label={`${t('colorTheme')}: ${currentLabel}`}
      data-testid="theme-menu-btn"
      className={cn(
        'ride-pressable inline-flex items-center justify-center rounded-lg text-xs font-medium text-muted-foreground hover:bg-foreground/[0.06] hover:text-foreground cursor-pointer outline-none focus-visible:ring-[3px] focus-visible:ring-ring/40',
        iconOnly ? 'size-7' : 'h-8 gap-1.5 px-2.5',
      )}
    >
      <ThemeIcon className="size-3.5 shrink-0" />
      {!iconOnly && <span className="truncate">{currentLabel}</span>}
    </button>
  );

  return (
    <DropdownMenu>
      {iconOnly ? (
        <Tooltip>
          <TooltipTrigger render={<DropdownMenuTrigger render={triggerButton} />} />
          <TooltipContent side={side}>{`${t('colorTheme')} · ${currentLabel}`}</TooltipContent>
        </Tooltip>
      ) : (
        <DropdownMenuTrigger render={triggerButton} />
      )}
      <DropdownMenuContent side={side} align={align}>
        <DropdownMenuGroup>
          <DropdownMenuLabel>{t('colorTheme')}</DropdownMenuLabel>
          {(
            [
              { value: 'system', label: t('followSystem'), Icon: Monitor },
              { value: 'light', label: t('themeLight'), Icon: Sun },
              { value: 'dark', label: t('themeDark'), Icon: Moon },
            ] as const
          ).map(({ value, label, Icon }) => (
            <DropdownMenuItem key={value} onClick={() => onChangeTheme(value)}>
              <Icon className="size-4" />
              <span className="flex-1">{label}</span>
              {theme === value && <Check className="size-3.5 text-primary" />}
            </DropdownMenuItem>
          ))}
        </DropdownMenuGroup>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

export function LocaleMenu({
  locale,
  onChangeLocale,
  side = 'top',
  align = 'end',
  iconOnly = false,
}: {
  locale: LocalePreference;
  onChangeLocale: (locale: LocalePreference) => void;
  side?: 'top' | 'bottom';
  align?: 'start' | 'end';
  iconOnly?: boolean;
}) {
  const { t } = useTranslation();
  const currentLabel =
    locale === 'system' ? t('followSystem') : locale === 'zh' ? '中文' : 'English';

  const triggerButton = (
    <button
      type="button"
      aria-label={`${t('language')}: ${currentLabel}`}
      data-testid="locale-menu-btn"
      className={cn(
        'ride-pressable inline-flex items-center justify-center rounded-lg text-xs font-medium text-muted-foreground hover:bg-foreground/[0.06] hover:text-foreground cursor-pointer outline-none focus-visible:ring-[3px] focus-visible:ring-ring/40',
        iconOnly ? 'size-7' : 'h-8 gap-1.5 px-2.5',
      )}
    >
      <Languages className="size-3.5 shrink-0" />
      {!iconOnly && <span>{locale === 'system' ? t('followSystem') : locale === 'zh' ? '中文' : 'EN'}</span>}
    </button>
  );

  return (
    <DropdownMenu>
      {iconOnly ? (
        <Tooltip>
          <TooltipTrigger render={<DropdownMenuTrigger render={triggerButton} />} />
          <TooltipContent side={side}>{`${t('language')} · ${currentLabel}`}</TooltipContent>
        </Tooltip>
      ) : (
        <DropdownMenuTrigger render={triggerButton} />
      )}
      <DropdownMenuContent side={side} align={align}>
        <DropdownMenuGroup>
          <DropdownMenuLabel>{t('language')}</DropdownMenuLabel>
          {(
            [
              { value: 'system', label: t('followSystem') },
              { value: 'en', label: 'English' },
              { value: 'zh', label: '中文' },
            ] as const
          ).map(({ value, label }) => (
            <DropdownMenuItem key={value} onClick={() => onChangeLocale(value)}>
              <span className="flex-1">{label}</span>
              {locale === value && <Check className="size-3.5 text-primary" />}
            </DropdownMenuItem>
          ))}
        </DropdownMenuGroup>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
