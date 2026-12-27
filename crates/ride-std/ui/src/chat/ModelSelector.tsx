import { useCallback, useEffect, useMemo, useState } from 'react';
import { AlertTriangle, Check, ChevronDown, Cpu, SlidersHorizontal } from 'lucide-react';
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
  formatCjkSpacing,
} from '@ride/ui';
import type { AgentView, ModelView } from '../shared/types';

export type ModelSelectionStatus = 'loading' | 'valid' | 'missing' | 'invalid' | 'no_models';

const LAST_USED_MODEL_STORAGE_KEY = 'ride.chat.lastModel';

interface ModelChoice {
  model: string;
  effort: string | null;
}

function readLastUsedModel(): ModelChoice | null {
  try {
    if (typeof localStorage === 'undefined') return null;
    const raw = localStorage.getItem(LAST_USED_MODEL_STORAGE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<ModelChoice>;
    const model = typeof parsed?.model === 'string' ? parsed.model.trim() : '';
    if (!model) return null;
    const effort =
      typeof parsed?.effort === 'string' && parsed.effort.trim().length > 0
        ? parsed.effort.trim()
        : null;
    return { model, effort };
  } catch {
    return null;
  }
}

function writeLastUsedModel(choice: ModelChoice): void {
  try {
    if (typeof localStorage === 'undefined') return;
    localStorage.setItem(LAST_USED_MODEL_STORAGE_KEY, JSON.stringify(choice));
  } catch {
    // ignore storage errors in restricted contexts
  }
}

function normalizeEffortForModel(
  entry: ModelView,
  effort: string | null | undefined,
): string | null {
  const clean = typeof effort === 'string' ? effort.trim() : '';
  if (!clean) return null;
  return (entry.effort ?? []).includes(clean) ? clean : null;
}

function resolveDraftModelSelection(
  models: ModelView[],
  modelsLoaded: boolean,
  draft: ModelChoice | null,
  lastUsed: ModelChoice | null,
  agents: AgentView[],
): ModelChoice {
  if (models.length === 0) {
    return !modelsLoaded && draft?.model ? draft : { model: '', effort: null };
  }
  const candidates: Array<ModelChoice | null> = [
    draft,
    lastUsed,
    ...agents.map((a) => ({ model: a.model ?? '', effort: a.effort ?? null })),
    { model: models[0].name, effort: null },
  ];
  for (const candidate of candidates) {
    if (!candidate) continue;
    const name = candidate.model.trim();
    if (!name) continue;
    const found = models.find((m) => m.name === name);
    if (found) {
      return { model: found.name, effort: normalizeEffortForModel(found, candidate.effort) };
    }
  }
  return { model: models[0].name, effort: null };
}

export function useChatModelSelection({
  models,
  modelsLoaded,
  agents,
  selectedAgentId,
  selectedAgent,
  rpc,
  showToast,
}: {
  models: ModelView[];
  modelsLoaded: boolean;
  agents: AgentView[];
  selectedAgentId: string | null;
  selectedAgent: AgentView | null;
  rpc: <T = unknown>(req: Record<string, unknown>) => Promise<T>;
  showToast: (message: string, tone?: 'info' | 'success' | 'warning' | 'error') => void;
}) {
  const [modelMenuOpen, setModelMenuOpen] = useState(false);
  const [draftSelection, setDraftSelection] = useState<ModelChoice | null>(null);
  const [lastUsedModel, setLastUsedModel] = useState<ModelChoice | null>(readLastUsedModel);
  const [pendingModelChange, setPendingModelChange] = useState<{
    agentId: string;
    model?: string;
    effort?: string | null;
  } | null>(null);

  const rememberLastUsedModel = useCallback((model: string, effort: string | null) => {
    const clean = model.trim();
    if (!clean) return;
    const next = { model: clean, effort };
    setLastUsedModel(next);
    writeLastUsedModel(next);
  }, []);

  const resetDraftSelection = useCallback(() => {
    setDraftSelection(null);
  }, []);

  const pendingForSelected =
    selectedAgentId && pendingModelChange?.agentId === selectedAgentId ? pendingModelChange : null;

  const resolvedDraft = useMemo(
    () =>
      resolveDraftModelSelection(models, modelsLoaded, draftSelection, lastUsedModel, agents),
    [models, modelsLoaded, draftSelection, lastUsedModel, agents],
  );

  const effectiveModel = selectedAgentId
    ? (pendingForSelected?.model ?? selectedAgent?.model ?? '')
    : resolvedDraft.model;
  const modelStatus = useMemo(
    () => getModelStatus(models, effectiveModel, modelsLoaded),
    [models, effectiveModel, modelsLoaded],
  );
  const effectiveEffort = selectedAgentId
    ? pendingForSelected && 'effort' in pendingForSelected
      ? (pendingForSelected.effort ?? null)
      : (selectedAgent?.effort ?? null)
    : resolvedDraft.effort;

  useEffect(() => {
    if (!pendingModelChange || !selectedAgent || pendingModelChange.agentId !== selectedAgent.id) {
      return;
    }
    const modelSettled =
      pendingModelChange.model === undefined || selectedAgent.model === pendingModelChange.model;
    const effortSettled =
      !('effort' in pendingModelChange) ||
      (selectedAgent.effort ?? null) === (pendingModelChange.effort ?? null);
    if (modelSettled && effortSettled) {
      setPendingModelChange(null);
    }
  }, [pendingModelChange, selectedAgent]);

  useEffect(() => {
    setPendingModelChange(null);
  }, [selectedAgentId]);

  const handleSelectModel = useCallback(
    (model: string, effort: string | null) => {
      if (!selectedAgentId) {
        setDraftSelection({ model, effort });
        rememberLastUsedModel(model, effort);
        return;
      }
      const targetId = selectedAgentId;
      const modelChanged = model !== (selectedAgent?.model ?? '');
      const effortChanged = effort !== (selectedAgent?.effort ?? null);
      if (!modelChanged && !effortChanged) return;
      rememberLastUsedModel(model, effort);
      setPendingModelChange({ agentId: targetId, model, effort });
      void (async () => {
        try {
          if (modelChanged) {
            await rpc({ op: 'set_model', agent_id: targetId, model });
          }
          if (effort !== null ? modelChanged || effortChanged : !modelChanged && effortChanged) {
            await rpc({ op: 'set_effort', agent_id: targetId, effort });
          }
        } catch (err) {
          setPendingModelChange((prev) => (prev?.agentId === targetId ? null : prev));
          showToast(err instanceof Error ? err.message : String(err), 'error');
        }
      })();
    },
    [selectedAgentId, selectedAgent, rememberLastUsedModel, rpc, showToast],
  );

  return {
    modelMenuOpen,
    setModelMenuOpen,
    setDraftSelection,
    resetDraftSelection,
    effectiveModel,
    effectiveEffort,
    modelStatus,
    rememberLastUsedModel,
    handleSelectModel,
  };
}

export function getModelStatus(
  models: ModelView[],
  selectedModel: string,
  modelsLoaded = true,
): ModelSelectionStatus {
  if (!modelsLoaded) {
    return 'loading';
  }
  const clean = selectedModel.trim();
  if (!clean) {
    return models.length === 0 ? 'no_models' : 'missing';
  }
  return models.some((m) => m.name === clean) ? 'valid' : 'invalid';
}

export interface ModelSelectorProps {
  models: ModelView[];
  modelsLoaded?: boolean;
  selectedModel: string;
  selectedEffort: string | null;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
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
  modelsLoaded = true,
  selectedModel,
  selectedEffort,
  open,
  onOpenChange,
  onSelect,
  onConfigureModels,
}: ModelSelectorProps) {
  const { t } = useTranslation();

  const status = useMemo(
    () => getModelStatus(models, selectedModel, modelsLoaded),
    [models, selectedModel, modelsLoaded],
  );
  const currentModelObj = useMemo(
    () => models.find((m) => m.name === selectedModel),
    [models, selectedModel],
  );
  const showEffortInline =
    status === 'valid' &&
    ((currentModelObj?.effort?.length ?? 0) > 0 || Boolean(selectedEffort));

  if (models.length === 0) {
    if (status === 'invalid') {
      return (
        <Chip
          variant="assist"
          data-testid="model-chip"
          data-model-status={status}
          title={formatCjkSpacing(t('modelUnavailableBanner', { model: selectedModel }))}
          onClick={onConfigureModels}
          className="bg-destructive/13 text-destructive hover:bg-destructive/18 hover:text-destructive dark:bg-destructive/20"
        >
          <AlertTriangle size={13} className="shrink-0" />
          <span className="max-w-36 truncate font-mono font-medium">{selectedModel}</span>
          <span className="shrink-0 text-[11px] font-medium">{t('modelUnavailable')}</span>
        </Chip>
      );
    }
    const isNoModels = status === 'no_models';
    return (
      <Chip
        variant="assist"
        data-testid="model-chip"
        data-model-status={status}
        title={
          isNoModels
            ? t('configureModels')
            : selectedModel
              ? `${selectedModel} · ${t('configureModels')}`
              : t('selectModel')
        }
        onClick={onConfigureModels}
        className={cn(
          isNoModels &&
            'bg-amber-500/15 text-amber-700 hover:bg-amber-500/22 hover:text-amber-700 dark:text-amber-300',
        )}
      >
        <Cpu
          size={13}
          className={cn(
            'shrink-0',
            isNoModels ? 'text-amber-700 dark:text-amber-300' : 'text-muted-foreground',
          )}
        />
        <span className={cn('max-w-44 truncate', isNoModels && 'font-medium')}>
          {isNoModels ? t('noModelsAvailable') : selectedModel || t('selectModel')}
        </span>
      </Chip>
    );
  }

  return (
    <DropdownMenu open={open} onOpenChange={onOpenChange}>
      <DropdownMenuTrigger
        render={
          <Chip
            variant="assist"
            data-testid="model-chip"
            data-model-status={status}
            title={
              status === 'invalid'
                ? formatCjkSpacing(t('modelUnavailableBanner', { model: selectedModel }))
                : t('selectModel')
            }
            className={cn(
              status === 'invalid' &&
                'bg-destructive/13 text-destructive hover:bg-destructive/18 hover:text-destructive dark:bg-destructive/20',
              status === 'missing' &&
                'bg-amber-500/15 text-amber-700 hover:bg-amber-500/22 hover:text-amber-700 dark:text-amber-300',
            )}
          >
            {status === 'invalid' ? (
              <AlertTriangle size={13} className="shrink-0" />
            ) : (
              <Cpu
                size={13}
                className={cn(
                  'shrink-0',
                  status === 'missing' ? 'text-amber-700 dark:text-amber-300' : 'text-primary',
                )}
              />
            )}
            <span
              className={cn(
                'max-w-36 truncate font-medium',
                status === 'invalid'
                  ? 'font-mono'
                  : status === 'missing'
                    ? ''
                    : 'text-foreground',
              )}
            >
              {selectedModel || t('selectModel')}
            </span>
            {status === 'invalid' && (
              <span className="shrink-0 text-[11px] font-medium">{t('modelUnavailable')}</span>
            )}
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
        {status === 'invalid' && (
          <>
            <div
              data-testid="model-invalid-banner"
              className="flex items-start gap-1.5 px-2.5 py-2 text-xs leading-snug text-destructive"
            >
              <AlertTriangle size={13} className="mt-0.5 shrink-0" />
              <span>{formatCjkSpacing(t('modelUnavailableBanner', { model: selectedModel }))}</span>
            </div>
            <DropdownMenuSeparator />
          </>
        )}
        <DropdownMenuGroup>
          <DropdownMenuLabel>{t('models')}</DropdownMenuLabel>
          {models.map((m) => {
            const isActive = m.name === selectedModel;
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
