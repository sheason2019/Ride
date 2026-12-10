import { useState, type ReactNode } from 'react';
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
import { useBackHandler } from '../state/backStack';

export type PreferenceOption<T extends string> = {
  value: T;
  label: string;
  Icon?: typeof Monitor;
};

export function getThemeOptions(t: (k: string) => string): ReadonlyArray<PreferenceOption<ThemePreference> & { Icon: typeof Monitor }> {
  return [
    { value: 'system', label: t('followSystem'), Icon: Monitor },
    { value: 'light', label: t('themeLight'), Icon: Sun },
    { value: 'dark', label: t('themeDark'), Icon: Moon },
  ];
}

export function getLocaleOptions(
  t: (k: string) => string,
  localizedNames = false,
): ReadonlyArray<PreferenceOption<LocalePreference>> {
  return [
    { value: 'system', label: t('followSystem') },
    ...(localizedNames
      ? ([
          { value: 'en', label: t('languageEnglish') },
          { value: 'zh', label: t('languageChinese') },
        ] as const)
      : ([
          { value: 'zh', label: '中文' },
          { value: 'en', label: 'English' },
        ] as const)),
  ];
}

export function PreferenceRadioGroup<T extends string>({
  label,
  headerIcon,
  value,
  options,
  testIdPrefix,
  onChange,
}: {
  label: string;
  headerIcon: ReactNode;
  value: T;
  options: ReadonlyArray<PreferenceOption<T>>;
  testIdPrefix: string;
  onChange: (next: T) => void;
}) {
  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex items-center gap-1.5 text-[11px] font-medium text-muted-foreground">
        {headerIcon}
        <span>{label}</span>
      </div>
      <div
        role="radiogroup"
        aria-label={label}
        className="grid grid-cols-3 gap-0.5 rounded-lg border border-foreground/[0.08] bg-foreground/[0.05] p-0.5 dark:border-white/[0.10] dark:bg-white/[0.05]"
      >
        {options.map(({ value: optValue, label: optLabel, Icon }) => {
          const selected = value === optValue;
          return (
            <button
              key={optValue}
              type="button"
              role="radio"
              aria-checked={selected}
              data-testid={`${testIdPrefix}-${optValue}`}
              onClick={() => onChange(optValue)}
              className={cn(
                'inline-flex h-7 items-center justify-center gap-1 rounded-md px-2 text-xs font-medium transition-colors outline-none cursor-pointer focus-visible:ring-2 focus-visible:ring-ring/50',
                selected
                  ? 'bg-white/80 dark:bg-white/[0.16] text-foreground shadow-xs'
                  : 'text-muted-foreground hover:text-foreground',
              )}
            >
              {Icon && <Icon size={12} aria-hidden="true" />}
              <span className="truncate">{optLabel}</span>
            </button>
          );
        })}
      </div>
    </div>
  );
}

function PreferenceDropdown<T extends string>({
  title,
  currentLabel,
  buttonLabel,
  buttonIcon,
  testId,
  value,
  options,
  onChange,
  side,
  align,
  iconOnly,
}: {
  title: string;
  currentLabel: string;
  buttonLabel?: string;
  buttonIcon: ReactNode;
  testId: string;
  value: T;
  options: ReadonlyArray<PreferenceOption<T>>;
  onChange: (next: T) => void;
  side: 'top' | 'bottom';
  align: 'start' | 'end';
  iconOnly: boolean;
}) {
  const [open, setOpen] = useState(false);

  useBackHandler(
    () => {
      setOpen(false);
      return true;
    },
    open,
  );

  const triggerButton = (
    <button
      type="button"
      aria-label={`${title}: ${currentLabel}`}
      data-testid={testId}
      className={cn(
        'ride-pressable inline-flex items-center justify-center rounded-lg text-xs font-medium text-muted-foreground hover:bg-foreground/[0.06] hover:text-foreground cursor-pointer outline-none focus-visible:ring-[3px] focus-visible:ring-ring/40',
        iconOnly ? 'size-7' : 'h-8 gap-1.5 px-2.5',
      )}
    >
      {buttonIcon}
      {!iconOnly && <span className="truncate">{buttonLabel ?? currentLabel}</span>}
    </button>
  );

  return (
    <DropdownMenu open={open} onOpenChange={setOpen}>
      {iconOnly ? (
        <Tooltip>
          <TooltipTrigger render={<DropdownMenuTrigger render={triggerButton} />} />
          <TooltipContent side={side}>{`${title} · ${currentLabel}`}</TooltipContent>
        </Tooltip>
      ) : (
        <DropdownMenuTrigger render={triggerButton} />
      )}
      <DropdownMenuContent side={side} align={align}>
        <DropdownMenuGroup>
          <DropdownMenuLabel>{title}</DropdownMenuLabel>
          {options.map(({ value: optValue, label: optLabel, Icon }) => (
            <DropdownMenuItem key={optValue} onClick={() => onChange(optValue)}>
              {Icon && <Icon className="size-4" />}
              <span className="flex-1">{optLabel}</span>
              {value === optValue && <Check className="size-3.5 text-primary" />}
            </DropdownMenuItem>
          ))}
        </DropdownMenuGroup>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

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
  const options = getThemeOptions(t);
  const current = options.find((o) => o.value === theme) ?? options[0];
  const ThemeIcon = current.Icon;

  return (
    <PreferenceDropdown
      title={t('colorTheme')}
      currentLabel={current.label}
      buttonIcon={<ThemeIcon className="size-3.5 shrink-0" />}
      testId="theme-menu-btn"
      value={theme}
      options={options}
      onChange={onChangeTheme}
      side={side}
      align={align}
      iconOnly={iconOnly}
    />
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
  const options = getLocaleOptions(t);
  const currentLabel =
    locale === 'system' ? t('followSystem') : locale === 'zh' ? '中文' : 'English';

  return (
    <PreferenceDropdown
      title={t('language')}
      currentLabel={currentLabel}
      buttonLabel={locale === 'system' ? t('followSystem') : locale === 'zh' ? '中文' : 'EN'}
      buttonIcon={<Languages className="size-3.5 shrink-0" />}
      testId="locale-menu-btn"
      value={locale}
      options={options}
      onChange={onChangeLocale}
      side={side}
      align={align}
      iconOnly={iconOnly}
    />
  );
}
