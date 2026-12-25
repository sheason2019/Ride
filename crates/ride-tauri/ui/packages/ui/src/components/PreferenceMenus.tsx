import type { ReactNode } from 'react';
import { Monitor, Moon, Sun } from 'lucide-react';
import type { ThemePreference } from '@ride/tokens';
import { cn } from '../lib/utils';
import { SlidingPill, useSlidingPill } from './Segmented';

export type PreferenceLocale = 'system' | 'en' | 'zh';

export type PreferenceOption<T extends string> = {
  value: T;
  label: string;
  Icon?: typeof Monitor;
};

export function getThemeOptions(
  t: (k: string) => string,
): ReadonlyArray<PreferenceOption<ThemePreference> & { Icon: typeof Monitor }> {
  return [
    { value: 'system', label: t('followSystem'), Icon: Monitor },
    { value: 'light', label: t('themeLight'), Icon: Sun },
    { value: 'dark', label: t('themeDark'), Icon: Moon },
  ];
}

export function getLocaleOptions(
  t: (k: string) => string,
  localizedNames = false,
): ReadonlyArray<PreferenceOption<PreferenceLocale>> {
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
  const { containerRef, pill, refFor, reduced } = useSlidingPill(
    value,
    options.map((o) => o.value).join(','),
  );

  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex items-center gap-1.5 text-[11px] font-medium text-muted-foreground">
        {headerIcon}
        <span>{label}</span>
      </div>
      <div
        ref={containerRef}
        role="radiogroup"
        aria-label={label}
        className="relative grid grid-cols-3 gap-0.5 rounded-lg bg-glass-control p-0"
      >
        {pill && (
          <SlidingPill
            pill={pill}
            reduced={reduced}
            className="rounded-lg bg-glass-control-selected shadow-2xs"
          />
        )}
        {options.map(({ value: optValue, label: optLabel, Icon }) => {
          const selected = value === optValue;
          return (
            <button
              key={optValue}
              ref={refFor(optValue)}
              type="button"
              role="radio"
              aria-checked={selected}
              data-testid={`${testIdPrefix}-${optValue}`}
              onClick={() => onChange(optValue)}
              className={cn(
                'ride-pressable relative z-10 inline-flex h-8 items-center justify-center gap-1 rounded-md px-2 text-xs font-medium outline-none cursor-pointer focus-visible:ring-2 focus-visible:ring-ring/50',
                selected ? 'text-foreground' : 'text-muted-foreground hover:text-foreground',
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
