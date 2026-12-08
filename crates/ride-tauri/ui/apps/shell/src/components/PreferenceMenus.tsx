import { Check, Languages, Monitor, Moon, Sun } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuTrigger,
} from '@ride/ui';
import type { ThemePreference } from '@ride/tokens';
import type { LocalePreference } from '../i18n';

export function ThemeMenu({
  theme,
  onChangeTheme,
  side = 'top',
  align = 'start',
}: {
  theme: ThemePreference;
  onChangeTheme: (theme: ThemePreference) => void;
  side?: 'top' | 'bottom';
  align?: 'start' | 'end';
}) {
  const { t } = useTranslation();
  const ThemeIcon = theme === 'dark' ? Moon : theme === 'light' ? Sun : Monitor;

  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <button
            type="button"
            aria-label={t('colorTheme')}
            data-testid="theme-menu-btn"
            className="inline-flex h-8 items-center gap-1.5 rounded-xl px-2.5 text-xs font-medium text-muted-foreground transition-colors hover:bg-accent/70 hover:text-foreground cursor-pointer outline-none focus-visible:ring-[3px] focus-visible:ring-ring/40"
          >
            <ThemeIcon className="size-3.5 shrink-0" />
            <span className="truncate">
              {theme === 'system'
                ? t('followSystem')
                : theme === 'light'
                  ? t('themeLight')
                  : t('themeDark')}
            </span>
          </button>
        }
      />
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
}: {
  locale: LocalePreference;
  onChangeLocale: (locale: LocalePreference) => void;
  side?: 'top' | 'bottom';
  align?: 'start' | 'end';
}) {
  const { t } = useTranslation();

  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <button
            type="button"
            aria-label={t('language')}
            data-testid="locale-menu-btn"
            className="inline-flex h-8 items-center gap-1.5 rounded-xl px-2.5 text-xs font-medium text-muted-foreground transition-colors hover:bg-accent/70 hover:text-foreground cursor-pointer outline-none focus-visible:ring-[3px] focus-visible:ring-ring/40"
          >
            <Languages className="size-3.5 shrink-0" />
            <span>{locale === 'system' ? t('followSystem') : locale === 'zh' ? '中文' : 'EN'}</span>
          </button>
        }
      />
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
