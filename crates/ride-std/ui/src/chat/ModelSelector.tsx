import { useMemo } from 'react';
import { Check, ChevronDown, Cpu, SlidersHorizontal } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Chip,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
  cn,
} from '@ride/ui';
import type { ModelView } from '../shared/types';

export interface ModelSelectorProps {
  models: ModelView[];
  selectedModel: string;
  selectedEffort: string | null;
  onSelect: (model: string, effort: string | null) => void;
  onConfigureModels?: () => void;
}

function formatEffortLabel(effort: string | null, defaultLabel: string): string {
  if (!effort) return defaultLabel;
  switch (effort.toLowerCase()) {
    case 'low':
      return 'Low';
    case 'medium':
      return 'Medium';
    case 'high':
      return 'High';
    case 'xhigh':
      return 'XHigh';
    case 'max':
      return 'Max';
    default:
      return effort.charAt(0).toUpperCase() + effort.slice(1);
  }
}

export function ModelSelector({
  models,
  selectedModel,
  selectedEffort,
  onSelect,
  onConfigureModels,
}: ModelSelectorProps) {
  const { t } = useTranslation();

  const matchedModel = useMemo(
    () => models.find((m) => m.name === selectedModel),
    [models, selectedModel],
  );
  const fallbackModel = useMemo(
    () => models.find((m) => m.default) ?? models[0],
    [models],
  );
  const activeModelName = selectedModel || fallbackModel?.name || '';
  const currentModelObj = matchedModel ?? (selectedModel ? undefined : fallbackModel);
  const showEffortInline = (currentModelObj?.effort?.length ?? 0) > 0 || Boolean(selectedEffort);

  if (models.length === 0) {
    return (
      <Chip
        variant="assist"
        data-testid="model-chip"
        title={selectedModel ? `${selectedModel} · ${t('configureModels')}` : t('configureModels')}
        onClick={onConfigureModels}
      >
        <Cpu size={13} className="text-muted-foreground" />
        <span className="max-w-44 truncate">{selectedModel || t('configureModels')}</span>
      </Chip>
    );
  }

  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <Chip variant="assist" data-testid="model-chip" title={t('selectModel')}>
            <Cpu size={13} className="shrink-0 text-primary" />
            <span className="max-w-36 truncate font-medium text-foreground">
              {activeModelName || t('selectModel')}
            </span>
            {showEffortInline && (
              <span className="truncate text-muted-foreground">
                {formatEffortLabel(selectedEffort, t('thinkingEffortDefault'))}
              </span>
            )}
            <ChevronDown size={12} className="shrink-0 opacity-65" />
          </Chip>
        }
      />
      <DropdownMenuContent side="top" align="start" className="min-w-60">
        <DropdownMenuGroup>
          <DropdownMenuLabel>{t('models')}</DropdownMenuLabel>
          {models.map((m) => {
            const isActive = m.name === activeModelName;
            const efforts = m.effort ?? [];
            if (efforts.length > 0) {
              return (
                <DropdownMenuSub key={m.name}>
                  <DropdownMenuSubTrigger data-testid={`model-option-${m.name}`}>
                    <span className={cn('truncate', isActive && 'font-semibold text-foreground')}>
                      {m.name}
                    </span>
                    <span className="truncate text-xs text-muted-foreground">
                      {isActive
                        ? formatEffortLabel(selectedEffort, t('thinkingEffortDefault'))
                        : m.provider}
                    </span>
                    {isActive && <Check size={14} className="shrink-0 text-primary" />}
                  </DropdownMenuSubTrigger>
                  <DropdownMenuSubContent data-testid={`model-effort-menu-${m.name}`}>
                    <DropdownMenuGroup>
                      <DropdownMenuLabel>{t('thinkingEffort')}</DropdownMenuLabel>
                      <DropdownMenuItem
                        data-testid={`model-effort-${m.name}-default`}
                        onClick={() => onSelect(m.name, null)}
                      >
                        <span className={cn(isActive && selectedEffort === null && 'font-medium')}>
                          {t('thinkingEffortDefault')}
                        </span>
                        {isActive && selectedEffort === null && (
                          <Check size={14} className="ml-auto text-primary" />
                        )}
                      </DropdownMenuItem>
                      {efforts.map((eff) => {
                        const effActive = isActive && selectedEffort === eff;
                        return (
                          <DropdownMenuItem
                            key={eff}
                            data-testid={`model-effort-${m.name}-${eff}`}
                            onClick={() => onSelect(m.name, eff)}
                          >
                            <span className={cn(effActive && 'font-medium')}>
                              {formatEffortLabel(eff, t('thinkingEffortDefault'))}
                            </span>
                            {effActive && <Check size={14} className="ml-auto text-primary" />}
                          </DropdownMenuItem>
                        );
                      })}
                    </DropdownMenuGroup>
                  </DropdownMenuSubContent>
                </DropdownMenuSub>
              );
            }
            return (
              <DropdownMenuItem
                key={m.name}
                data-testid={`model-option-${m.name}`}
                onClick={() => onSelect(m.name, null)}
              >
                <span className={cn('truncate', isActive && 'font-semibold text-foreground')}>
                  {m.name}
                </span>
                <span className="truncate text-xs text-muted-foreground">{m.provider}</span>
                {isActive && <Check size={14} className="ml-auto shrink-0 text-primary" />}
              </DropdownMenuItem>
            );
          })}
        </DropdownMenuGroup>

        {onConfigureModels && (
          <>
            <DropdownMenuSeparator />
            <DropdownMenuItem data-testid="model-menu-configure" onClick={onConfigureModels}>
              <SlidersHorizontal size={14} className="text-muted-foreground" />
              <span>{t('configureModels')}</span>
            </DropdownMenuItem>
          </>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
