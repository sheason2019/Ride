import { useEffect, useRef, useState } from 'react';
import { AlertTriangle, Check, Play, Send, SlidersHorizontal, Square } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Badge,
  Button,
  Dialog,
  GlassSection,
  GlassSectionEmpty,
  GlassSectionHeader,
  ProgressRing,
  SafeArea,
  TextField,
  TopFab,
  cn,
  formatCjkSpacing,
  useToast,
} from '@ride/ui';
import type { RideModuleSdk } from '@ride/sdk';
import { MarkdownBody } from '../chat/MarkdownBody';
import { useChatScrollAnchor } from '../chat/useChatScrollAnchor';
import { L2TopBar } from '../shared/L2TopBar';
import { novelRpc, subscribeNovelSaveStream } from './api';
import type { NovelModelOption, NovelSaveSummary, SaveSessionView } from './types';

const CHROME_TOP_EXPR = 'calc(var(--ride-chrome-top, 72px) + var(--inset-top, 0px))';

export interface PlayViewProps {
  sdk?: RideModuleSdk;
  saveId: string;
  onBack: () => void;
}

export function PlayView({ sdk, saveId, onBack }: PlayViewProps) {
  const { t } = useTranslation();
  const { showToast } = useToast();
  const [session, setSession] = useState<SaveSessionView | null>(null);
  const [selectedChoiceId, setSelectedChoiceId] = useState<string | null>(null);
  const [inputText, setInputText] = useState('');
  const [submitting, setSubmitting] = useState(false);
  const [dossierOpen, setDossierOpen] = useState(false);
  const [models, setModels] = useState<NovelModelOption[]>([]);
  const [modelsLoaded, setModelsLoaded] = useState(false);
  const [savingConfig, setSavingConfig] = useState<string | null>(null);
  const [draftTitle, setDraftTitle] = useState('');

  useEffect(() => {
    let alive = true;
    void novelRpc<{ models: NovelModelOption[] }>({ op: 'list_models' })
      .then((resp) => {
        if (alive && Array.isArray(resp.models)) {
          setModels(resp.models);
          setModelsLoaded(true);
        }
      })
      .catch((err) => {
        if (alive && dossierOpen) {
          showToast(err instanceof Error ? err.message : String(err), 'error');
        }
      });
    return () => {
      alive = false;
    };
  }, [saveId, dossierOpen, showToast]);

  useEffect(() => {
    if (!dossierOpen) return;
    setDraftTitle(session?.save.title ?? '');
  }, [dossierOpen, session?.save.title]);

  const updateSaveConfig = async (
    key: string,
    patch: { title?: string; model?: string; effort?: string },
  ) => {
    if (savingConfig) return;
    setSavingConfig(key);
    try {
      const res = await novelRpc<{ save: NovelSaveSummary }>({
        op: 'update_save_config',
        save_id: saveId,
        ...patch,
      });
      setSession((prev) =>
        prev
          ? {
              ...prev,
              save: res.save,
              state: { ...prev.state, title: res.save.title },
            }
          : prev,
      );
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setSavingConfig(null);
    }
  };

  const handleSaveTitle = () => {
    const trimmed = draftTitle.trim();
    if (!trimmed || trimmed === session?.save.title) return;
    void updateSaveConfig('title', { title: trimmed });
  };

  const handleSelectModel = (modelName: string) => {
    if (modelName === session?.save.model) return;
    void updateSaveConfig(modelName, { model: modelName });
  };

  const handleSelectEffort = (effort: string) => {
    const current = session?.save.effort ?? '';
    if (effort === current) return;
    void updateSaveConfig(`effort:${effort || 'default'}`, { effort });
  };

  useEffect(() => {
    if (!dossierOpen || !sdk?.navigation.registerBackHandler) return;
    return sdk.navigation.registerBackHandler(() => {
      setDossierOpen(false);
      return true;
    });
  }, [sdk, dossierOpen]);
  const scrollerRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const unsub = subscribeNovelSaveStream(saveId, (ev) => {
      if (ev.type === 'snapshot') {
        setSession(ev.session);
        return;
      }
      if (ev.type === 'prose_delta') {
        setSession((prev) => {
          if (!prev) return prev;
          const scenes = [...prev.scenes];
          const last = scenes[scenes.length - 1];
          const nextId = ev.turn_id || '';
          if (last && last.role === 'narrator' && last.streaming && (!nextId || last.id === nextId)) {
            scenes[scenes.length - 1] = { ...last, text: last.text + ev.delta };
          } else {
            if (last && last.role === 'narrator' && last.streaming) {
              scenes[scenes.length - 1] = { ...last, streaming: false };
            }
            scenes.push({
              id: nextId || `stream-${Date.now()}`,
              role: 'narrator',
              text: ev.delta,
              streaming: true,
            });
          }
          return { ...prev, scenes, busy: true };
        });
        return;
      }
      if (ev.type === 'turn_presented') {
        setSession((prev) =>
          prev
            ? {
                ...prev,
                state: ev.state,
                choices: ev.choices,
                free_input: ev.free_input,
              }
            : prev,
        );
        return;
      }
      if (ev.type === 'status') {
        setSession((prev) =>
          prev
            ? {
                ...prev,
                busy: ev.busy,
                status: ev.status,
                error: ev.error,
              }
            : prev,
        );
      }
    });
    return unsub;
  }, [saveId]);

  const saveModel = session?.save.model?.trim() ?? '';
  const novelModelStatus: 'loading' | 'valid' | 'missing' | 'invalid' = !saveModel
    ? 'missing'
    : !modelsLoaded
      ? 'loading'
      : models.some((m) => m.name === saveModel)
        ? 'valid'
        : 'invalid';
  const modelBlocked = novelModelStatus === 'missing' || novelModelStatus === 'invalid';

  const activeFreeInput =
    session && !session.busy && session.free_input?.enabled ? session.free_input : null;

  const lastSceneTextLen = session?.scenes[session.scenes.length - 1]?.text.length ?? 0;
  const trailingSlotRev =
    (session?.choices.length ?? 0) +
    (activeFreeInput ? 100 : 0) +
    (session?.error ? 1000 : 0) +
    (modelBlocked ? 2000 : 0);

  const {
    scrollContentRef,
    pinToBottom,
    onWheel,
    onTouchStart,
    onTouchMove,
    onTouchEnd,
    onPointerDown,
    onScroll,
  } = useChatScrollAnchor({
    selectedAgentId: saveId,
    rowCount: session?.scenes.length ?? 0,
    tickSeq: lastSceneTextLen,
    trailingSlotRev,
    hasActivity: Boolean(session?.busy),
    scrollContainerRef: scrollerRef,
  });

  useEffect(() => {
    setSelectedChoiceId(null);
  }, [saveId, session?.state.turn_count, session?.state.last_presented_turn_id]);

  const selectedChoice = session?.choices.find((c) => c.id === selectedChoiceId) ?? null;
  const trimmedFreeInput = activeFreeInput
    ? inputText.trim().slice(0, activeFreeInput.max_length)
    : '';
  const hasFreeInputText = trimmedFreeInput.length > 0;
  const canSubmit =
    !submitting &&
    !session?.busy &&
    !modelBlocked &&
    (selectedChoice !== null || hasFreeInputText);

  const handleSubmitAction = async () => {
    if (modelBlocked) {
      setDossierOpen(true);
      return;
    }
    if (!canSubmit) return;
    pinToBottom(false, true);
    setSubmitting(true);
    try {
      if (activeFreeInput && hasFreeInputText) {
        await novelRpc({
          op: 'choose_action',
          save_id: saveId,
          input_text: trimmedFreeInput,
        });
      } else if (selectedChoice) {
        await novelRpc({
          op: 'choose_action',
          save_id: saveId,
          choice_id: selectedChoice.id,
        });
      } else {
        return;
      }
      setSelectedChoiceId(null);
      setInputText('');
      setSession((prev) =>
        prev ? { ...prev, busy: true, choices: [], free_input: undefined } : prev,
      );
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setSubmitting(false);
    }
  };

  const handleStartStory = async () => {
    if (modelBlocked) {
      setDossierOpen(true);
      return;
    }
    if (submitting || session?.busy) return;
    pinToBottom(false, true);
    setSubmitting(true);
    try {
      const res = await novelRpc<{ save?: NovelSaveSummary }>({
        op: 'start_save',
        save_id: saveId,
      });
      setSession((prev) =>
        prev
          ? {
              ...prev,
              busy: true,
              save: res?.save ?? { ...prev.save, turn_count: 1 },
              state: { ...prev.state, turn_count: 1 },
            }
          : prev,
      );
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setSubmitting(false);
    }
  };

  const isUnstarted = Boolean(
    session &&
      !session.busy &&
      session.scenes.length === 0 &&
      session.state.turn_count === 0 &&
      !session.error &&
      session.choices.length === 0 &&
      !activeFreeInput,
  );

  const activeModelObj = models.find((m) => m.name === session?.save.model) ?? null;
  const availableEfforts =
    activeModelObj && Array.isArray(activeModelObj.efforts) ? activeModelObj.efforts : [];

  const handleDirectChoice = async (choiceId: string) => {
    if (modelBlocked) {
      setDossierOpen(true);
      return;
    }
    if (submitting || session?.busy) return;
    pinToBottom(false, true);
    setSubmitting(true);
    try {
      await novelRpc({
        op: 'choose_action',
        save_id: saveId,
        choice_id: choiceId,
      });
      setSelectedChoiceId(null);
      setInputText('');
      setSession((prev) =>
        prev ? { ...prev, busy: true, choices: [], free_input: undefined } : prev,
      );
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setSubmitting(false);
    }
  };

  const handleInterrupt = async () => {
    try {
      await novelRpc({ op: 'interrupt_save', save_id: saveId });
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    }
  };

  const busyLabel =
    session?.status === 'compacting' ? t('agentStatusCompacting') : t('novelWriting');

  return (
    <div
      data-testid="novel-play-screen"
      className="relative flex h-full min-h-0 flex-1 flex-col min-w-0 overflow-hidden"
    >
      <div
        ref={scrollerRef}
        onWheel={onWheel}
        onTouchStart={onTouchStart}
        onTouchMove={onTouchMove}
        onTouchEnd={onTouchEnd}
        onTouchCancel={onTouchEnd}
        onPointerDown={onPointerDown}
        onScroll={onScroll}
        data-testid="novel-play-scroller"
        className="h-full flex-1 overflow-x-hidden overflow-y-auto [overflow-anchor:none]"
      >
        <div ref={scrollContentRef}>
          <SafeArea
            bottomInset="keyboard"
            minimum={{ top: CHROME_TOP_EXPR, left: 16, right: 16, bottom: 36 }}
          >
          <div className="mx-auto flex w-full max-w-[680px] flex-col gap-5 pt-2">
            {!session ? (
              <div className="flex items-center justify-center py-16 text-muted-foreground">
                <ProgressRing size={20} />
              </div>
            ) : (
              <>
                <header className="flex flex-col gap-2.5 pb-1">
                  <div className="flex flex-wrap items-baseline justify-between gap-2">
                    <h2 className="m-0 text-lg font-semibold tracking-tight text-foreground">
                      {session.state.chapter_title || session.save.title}
                    </h2>
                    <span className="font-mono text-xs text-muted-foreground tabular-nums">
                      {session.state.turn_count > 0
                        ? formatCjkSpacing(t('novelTurnLabel', { count: session.state.turn_count }))
                        : t('novelNotStarted')}
                    </span>
                  </div>
                </header>

                {isUnstarted && (
                  <GlassSection variant="card" data-testid="novel-prestart-card">
                    <div className="flex flex-col gap-3 px-5 pt-4 pb-3.5">
                      <div className="flex flex-wrap items-center gap-2">
                        <Badge variant="secondary">{session.save.title}</Badge>
                        {novelModelStatus === 'invalid' ? (
                          <Badge
                            variant="destructive"
                            data-testid="novel-model-status-badge"
                            className="font-mono text-[11px]"
                          >
                            <AlertTriangle size={12} />
                            <span>
                              {saveModel} · {t('modelUnavailable')}
                            </span>
                          </Badge>
                        ) : novelModelStatus === 'missing' ? (
                          <Badge
                            variant="warning"
                            data-testid="novel-model-status-badge"
                            className="text-[11px]"
                          >
                            {t('novelModelMissing')}
                          </Badge>
                        ) : (
                          saveModel && (
                            <Badge variant="glass" className="font-mono text-[11px]">
                              {saveModel}
                            </Badge>
                          )
                        )}
                        {novelModelStatus === 'valid' && session.save.effort && (
                          <Badge variant="glass" className="font-mono text-[11px]">
                            {session.save.effort}
                          </Badge>
                        )}
                      </div>
                      <p
                        className={cn(
                          'm-0 text-sm leading-relaxed',
                          novelModelStatus === 'invalid'
                            ? 'text-destructive'
                            : 'text-muted-foreground',
                        )}
                      >
                        {novelModelStatus === 'invalid'
                          ? formatCjkSpacing(t('novelModelInvalidHint', { model: saveModel }))
                          : novelModelStatus === 'missing'
                            ? formatCjkSpacing(t('novelModelRequiredHint'))
                            : formatCjkSpacing(t('novelPrestartHint'))}
                      </p>
                    </div>
                    <div className="flex flex-wrap items-center gap-2.5 px-5 py-3.5">
                      {modelBlocked && (
                        <Button
                          variant="default"
                          size="m"
                          data-testid="novel-choose-model-btn"
                          onClick={() => setDossierOpen(true)}
                          className="w-full sm:w-auto sm:min-w-[160px]"
                        >
                          <SlidersHorizontal size={15} strokeWidth={2} />
                          <span>{t('novelChooseModelAction')}</span>
                        </Button>
                      )}
                      <Button
                        variant={modelBlocked ? 'tonal' : 'default'}
                        size="m"
                        disabled={submitting || modelBlocked}
                        data-testid="novel-begin-story-btn"
                        onClick={() => void handleStartStory()}
                        className="w-full sm:w-auto sm:min-w-[180px]"
                      >
                        {submitting ? (
                          <ProgressRing size={14} />
                        ) : (
                          <Play size={15} strokeWidth={2} />
                        )}
                        <span>{t('novelBeginStory')}</span>
                      </Button>
                    </div>
                  </GlassSection>
                )}

                {session.scenes.map((scene) =>
                  scene.role === 'player_action' ? (
                    <div
                      key={scene.id}
                      data-testid="novel-player-bookmark"
                      className="my-1 flex items-baseline gap-2.5 border-l-2 border-primary/45 py-0.5 pl-3.5"
                    >
                      <span className="shrink-0 text-[11px] font-medium text-primary/80">
                        {t('novelYourChoice')}
                      </span>
                      <span className="text-xs font-medium text-foreground/85">
                        {scene.choice_label || scene.text}
                      </span>
                    </div>
                  ) : (
                    <article
                      key={scene.id}
                      data-testid="novel-prose-scene"
                      className="text-[15.5px] leading-[1.85] tracking-[0.01em] text-foreground [&_.ride-markdown-prose]:text-[15.5px] [&_.ride-markdown-prose]:leading-[1.85]"
                    >
                      <MarkdownBody text={scene.text} streaming={scene.streaming} />
                    </article>
                  ),
                )}

                {session.error && (
                  <div
                    role="alert"
                    className="glass-mosaic-rose rounded-xl px-3.5 py-2.5 text-xs text-destructive"
                  >
                    {session.error}
                  </div>
                )}

                {!isUnstarted && modelBlocked && (
                  <div
                    role="alert"
                    data-testid="novel-model-alert"
                    className={cn(
                      'flex flex-wrap items-center justify-between gap-3 rounded-xl px-3.5 py-2.5 text-xs',
                      novelModelStatus === 'invalid'
                        ? 'glass-mosaic-rose text-destructive'
                        : 'glass-pane-card text-amber-700 dark:text-amber-300',
                    )}
                  >
                    <div className="flex min-w-0 flex-1 items-start gap-2">
                      <AlertTriangle size={14} className="mt-0.5 shrink-0" />
                      <span>
                        {novelModelStatus === 'invalid'
                          ? formatCjkSpacing(t('novelModelInvalidHint', { model: saveModel }))
                          : formatCjkSpacing(t('novelModelRequiredHint'))}
                      </span>
                    </div>
                    <Button
                      variant="tonal"
                      size="xs"
                      data-testid="novel-fix-model-btn"
                      onClick={() => setDossierOpen(true)}
                    >
                      {t('novelChooseModelAction')}
                    </Button>
                  </div>
                )}

                {session.busy && (
                  <div
                    data-testid="novel-inline-loading"
                    role="status"
                    aria-live="polite"
                    className="flex items-center justify-between gap-3 py-2 text-[12.5px] font-medium text-muted-foreground select-none"
                  >
                    <div className="flex items-center gap-2">
                      <ProgressRing
                        size={13}
                        label={busyLabel}
                        className="shrink-0 text-primary"
                      />
                      <span className="animate-pulse">{busyLabel}</span>
                    </div>
                    <Button variant="ghost" size="xs" onClick={() => void handleInterrupt()}>
                      <Square size={11} />
                      <span>{t('novelStop')}</span>
                    </Button>
                  </div>
                )}

                {!session.busy &&
                  session.choices.length === 1 &&
                  !activeFreeInput &&
                  (() => {
                    const onlyChoice = session.choices[0];
                    return (
                      <div
                        data-testid="novel-choice-dock"
                        className="flex flex-col items-end gap-1.5 pt-2"
                      >
                        <Button
                          variant="default"
                          size="m"
                          disabled={submitting || modelBlocked}
                          data-testid={`novel-choice-btn-${onlyChoice.id}`}
                          onClick={() => void handleDirectChoice(onlyChoice.id)}
                          className="w-full sm:w-auto sm:min-w-[160px]"
                        >
                          {submitting && <ProgressRing size={14} />}
                          <span>{onlyChoice.label}</span>
                        </Button>
                        {onlyChoice.hint && (
                          <span className="px-1 text-xs text-muted-foreground">
                            {onlyChoice.hint}
                          </span>
                        )}
                      </div>
                    );
                  })()}

                {!session.busy && (session.choices.length > 1 || activeFreeInput) && (
                  <div data-testid="novel-choice-dock" className="pt-2">
                    <GlassSection variant="card">
                      {session.choices.length > 0 && (
                        <div className="flex items-center justify-between gap-2 px-4 py-2.5">
                          <span className="text-xs font-medium tracking-wide text-muted-foreground">
                            {t('novelChoosePrompt')}
                          </span>
                        </div>
                      )}

                      {session.choices.length > 0 && (
                        <div className="flex flex-col gap-2 px-3 py-3">
                          {session.choices.map((choice, idx) => {
                            const selected = selectedChoiceId === choice.id;
                            return (
                              <button
                                key={choice.id}
                                type="button"
                                disabled={submitting}
                                aria-pressed={selected}
                                data-selected={selected ? 'true' : undefined}
                                data-testid={`novel-choice-btn-${choice.id}`}
                                onClick={() => {
                                  setSelectedChoiceId((prev) =>
                                    prev === choice.id ? null : choice.id,
                                  );
                                  if (inputText) setInputText('');
                                }}
                                className={cn(
                                  'ride-pressable flex w-full cursor-pointer items-start gap-3 rounded-xl border px-3.5 py-3 text-left outline-none focus-visible:ring-2 focus-visible:ring-ring/50 disabled:pointer-events-none disabled:opacity-60',
                                  selected
                                    ? 'border-primary/40 bg-primary/12 dark:bg-primary/20'
                                    : 'border-glass-lead-line-subtle bg-glass-control hover:bg-glass-control-hover active:bg-glass-control-active',
                                )}
                              >
                                <span
                                  aria-hidden="true"
                                  className={cn(
                                    'inline-flex size-[22px] shrink-0 items-center justify-center rounded-full font-mono text-[11px] font-medium leading-none tabular-nums transition-colors',
                                    selected
                                      ? 'bg-primary text-primary-foreground'
                                      : 'border border-glass-lead-line bg-glass-inset text-muted-foreground',
                                  )}
                                >
                                  {selected ? <Check size={13} strokeWidth={2.5} /> : idx + 1}
                                </span>
                                <span className="flex min-w-0 flex-1 flex-col gap-1">
                                  <span
                                    className={cn(
                                      'text-[14.5px] leading-[22px]',
                                      selected
                                        ? 'font-semibold text-primary'
                                        : 'font-medium text-foreground',
                                    )}
                                  >
                                    {choice.label}
                                  </span>
                                  {choice.hint && (
                                    <span className="text-xs font-normal leading-relaxed text-muted-foreground">
                                      {choice.hint}
                                    </span>
                                  )}
                                </span>
                              </button>
                            );
                          })}
                        </div>
                      )}

                      {activeFreeInput && (
                        <form
                          data-testid="novel-free-input-form"
                          className="flex flex-col gap-2 px-3.5 py-3"
                          onSubmit={(e) => {
                            e.preventDefault();
                            void handleSubmitAction();
                          }}
                        >
                          <div className="flex items-center justify-between gap-2 text-xs text-muted-foreground">
                            <span>{activeFreeInput.prompt}</span>
                            <span className="font-mono tabular-nums">
                              {inputText.length}/{activeFreeInput.max_length}
                            </span>
                          </div>
                          <TextField
                            value={inputText}
                            onChange={(e) => {
                              const next = e.target.value;
                              setInputText(next);
                              if (next.trim().length > 0 && selectedChoiceId !== null) {
                                setSelectedChoiceId(null);
                              }
                            }}
                            maxLength={activeFreeInput.max_length}
                            placeholder={activeFreeInput.placeholder ?? ''}
                            data-testid="novel-free-input-field"
                            className="w-full"
                          />
                        </form>
                      )}

                      <div className="flex items-center justify-end px-3 py-2.5">
                        <Button
                          variant="default"
                          size="m"
                          disabled={!canSubmit}
                          data-testid="novel-choice-submit-btn"
                          onClick={() => void handleSubmitAction()}
                          className="w-full sm:w-auto sm:min-w-[148px]"
                        >
                          {submitting ? (
                            <ProgressRing size={14} />
                          ) : hasFreeInputText ? (
                            <Send size={14} strokeWidth={2} />
                          ) : (
                            <Check size={15} strokeWidth={2} />
                          )}
                          <span>
                            {hasFreeInputText ? t('novelSubmit') : t('novelConfirmChoice')}
                          </span>
                        </Button>
                      </div>
                    </GlassSection>
                  </div>
                )}

              </>
            )}
          </div>
          </SafeArea>
        </div>
      </div>

      <L2TopBar
        title={session?.novel_title ?? t('novelTitle')}
        onBack={onBack}
        right={
          <TopFab
            shape="round"
            label={t('novelSaveConfigTitle')}
            data-testid="novel-dossier-btn"
            onClick={() => setDossierOpen(true)}
          >
            <SlidersHorizontal size={18} strokeWidth={1.75} />
          </TopFab>
        }
      />

      <Dialog
        open={dossierOpen}
        onOpenChange={(open) => {
          if (!open) setDossierOpen(false);
        }}
        title={t('novelSaveConfigTitle')}
        description={session?.novel_title}
        actions={
          <Button variant="tonal" onClick={() => setDossierOpen(false)}>
            {t('close')}
          </Button>
        }
      >
        <div className="flex min-w-0 flex-col gap-3">
          <form
            onSubmit={(e) => {
              e.preventDefault();
              handleSaveTitle();
            }}
          >
            <TextField
              label={t('novelSaveNameLabel')}
              value={draftTitle}
              onChange={(e) => setDraftTitle(e.target.value)}
              onBlur={handleSaveTitle}
              disabled={savingConfig === 'title'}
              data-testid="novel-save-title-input"
              className="w-full"
            />
          </form>

          <GlassSection variant="inset" data-testid="novel-model-picker">
            <GlassSectionHeader
              compact
              title={t('novelSelectModelTitle')}
              description={
                novelModelStatus === 'invalid'
                  ? formatCjkSpacing(t('novelModelInvalidHint', { model: saveModel }))
                  : t('novelSelectModelHint')
              }
            />
            {models.length === 0 ? (
              <GlassSectionEmpty compact>{t('novelNoModelsConfigured')}</GlassSectionEmpty>
            ) : (
              models.map((m) => {
                const selected = session?.save.model === m.name;
                const busy = savingConfig === m.name;
                return (
                  <button
                    key={m.name}
                    type="button"
                    disabled={savingConfig !== null}
                    aria-pressed={selected}
                    data-testid={`novel-model-option-${m.name}`}
                    onClick={() => handleSelectModel(m.name)}
                    className={cn(
                      'ride-pressable-row flex min-h-11 w-full cursor-pointer items-center gap-3 px-3.5 py-2.5 text-left outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring/50 disabled:pointer-events-none disabled:opacity-60',
                      selected && 'bg-primary/10',
                    )}
                  >
                    <span
                      aria-hidden="true"
                      className={cn(
                        'inline-flex size-4 shrink-0 items-center justify-center rounded-full',
                        selected
                          ? 'bg-primary text-primary-foreground'
                          : 'border border-glass-lead-line bg-glass-inset',
                      )}
                    >
                      {busy ? (
                        <ProgressRing size={10} />
                      ) : (
                        selected && <Check size={11} strokeWidth={2.5} />
                      )}
                    </span>
                    <span className="min-w-0 flex-1 truncate font-mono text-xs font-medium text-foreground">
                      {m.name}
                    </span>
                    {m.provider && (
                      <Badge variant="secondary" className="shrink-0 font-mono text-[10.5px]">
                        {m.provider}
                      </Badge>
                    )}
                  </button>
                );
              })
            )}
          </GlassSection>

          {availableEfforts.length > 0 && (
            <GlassSection variant="inset" data-testid="novel-effort-picker">
              <GlassSectionHeader compact title={t('novelEffortLabel')} />
              <div className="flex flex-wrap gap-1.5 px-3.5 py-2.5">
                {['', ...availableEfforts].map((eff) => {
                  const selected = (session?.save.effort ?? '') === eff;
                  return (
                    <Button
                      key={eff || 'default'}
                      variant={selected ? 'cobalt' : 'tonal'}
                      size="xs"
                      disabled={savingConfig !== null}
                      onClick={() => handleSelectEffort(eff)}
                    >
                      {eff || t('novelEffortDefault')}
                    </Button>
                  );
                })}
              </div>
            </GlassSection>
          )}

          <GlassSection variant="inset">
            <GlassSectionHeader compact title={t('novelCastTitle')} />
            {!session || session.characters.length === 0 ? (
              <GlassSectionEmpty compact>{t('novelNoCharacters')}</GlassSectionEmpty>
            ) : (
              session.characters.map((ch) => (
                <div key={ch.id} className="flex flex-col gap-1 px-3.5 py-2.5 text-xs">
                  <div className="flex items-center gap-2">
                    <span className="font-medium text-foreground">{ch.name}</span>
                    {ch.role && <Badge variant="secondary">{ch.role}</Badge>}
                  </div>
                  {ch.appearance && <div className="text-muted-foreground">{ch.appearance}</div>}
                  {ch.relationship && <div className="text-foreground/85">{ch.relationship}</div>}
                </div>
              ))
            )}
          </GlassSection>
        </div>
      </Dialog>
    </div>
  );
}
