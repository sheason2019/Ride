import { useCallback, useEffect, useRef, useState } from 'react';
import {
  ChevronRight,
  MoreHorizontal,
  Play,
  Plus,
  Trash2,
} from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Badge,
  Button,
  Dialog,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  GlassSection,
  GlassSectionHeader,
  ProgressRing,
  SafeArea,
  TopFab,
  formatCjkSpacing,
  useToast,
} from '@ride/ui';
import type { RideModuleSdk } from '@ride/sdk';
import { L2TopBar } from '../shared/L2TopBar';
import { novelRpc, subscribeNovelDetailStream } from './api';
import type { NovelSaveSummary, PublicNovelDetailView } from './types';

const CHROME_TOP_EXPR = 'calc(var(--ride-chrome-top, 72px) + var(--inset-top, 0px))';

export interface NovelDetailViewProps {
  sdk?: RideModuleSdk;
  novelId: string;
  onBack: () => void;
  onOpenSave: (save: NovelSaveSummary) => void;
  onDeleted: () => void;
}

export function NovelDetailView({
  sdk,
  novelId,
  onBack,
  onOpenSave,
  onDeleted,
}: NovelDetailViewProps) {
  const { t } = useTranslation();
  const { showToast } = useToast();
  const [novel, setNovel] = useState<PublicNovelDetailView | null>(null);
  const [saves, setSaves] = useState<NovelSaveSummary[]>([]);
  const [loading, setLoading] = useState(true);
  const [managingSaves, setManagingSaves] = useState(false);

  const [savesDialogOpen, setSavesDialogOpen] = useState(false);
  const [creatingSave, setCreatingSave] = useState(false);
  const [deleteNovelOpen, setDeleteNovelOpen] = useState(false);
  const [deleteSaveTarget, setDeleteSaveTarget] = useState<NovelSaveSummary | null>(null);

  const loadGenRef = useRef(0);
  const load = useCallback(async () => {
    const gen = ++loadGenRef.current;
    setLoading(true);
    try {
      const detail = await novelRpc<{
        novel: PublicNovelDetailView;
        saves: NovelSaveSummary[];
      }>({
        op: 'get_novel',
        novel_id: novelId,
      });
      if (loadGenRef.current !== gen) return;
      setNovel(detail.novel);
      setSaves(Array.isArray(detail.saves) ? detail.saves : []);
    } catch (err) {
      if (loadGenRef.current !== gen) return;
      showToast(err instanceof Error ? err.message : String(err), 'error');
      onBack();
    } finally {
      if (loadGenRef.current === gen) {
        setLoading(false);
      }
    }
  }, [novelId, showToast, onBack]);

  const onDeletedRef = useRef(onDeleted);
  onDeletedRef.current = onDeleted;

  useEffect(() => {
    void load();
    return subscribeNovelDetailStream(novelId, (ev) => {
      if (ev.type !== 'novel_detail') return;
      loadGenRef.current += 1;
      if (!ev.novel) {
        onDeletedRef.current();
        return;
      }
      setNovel(ev.novel);
      setSaves(Array.isArray(ev.saves) ? ev.saves : []);
      setLoading(false);
    });
  }, [load, novelId]);

  const anyDialogOpen = savesDialogOpen || deleteNovelOpen || deleteSaveTarget !== null;
  useEffect(() => {
    if (!anyDialogOpen || !sdk?.navigation.registerBackHandler) return;
    return sdk.navigation.registerBackHandler(() => {
      if (creatingSave) return true;
      if (deleteSaveTarget !== null) {
        setDeleteSaveTarget(null);
        return true;
      }
      if (deleteNovelOpen) {
        setDeleteNovelOpen(false);
        return true;
      }
      if (savesDialogOpen) {
        setSavesDialogOpen(false);
        return true;
      }
      return false;
    });
  }, [sdk, anyDialogOpen, creatingSave, savesDialogOpen, deleteNovelOpen, deleteSaveTarget]);

  const handleCreateSave = async () => {
    if (creatingSave) return;
    setCreatingSave(true);
    try {
      const res = await novelRpc<{ save: NovelSaveSummary }>({
        op: 'create_save',
        novel_id: novelId,
      });
      setSavesDialogOpen(false);
      setSaves((prev) => [res.save, ...prev]);
      onOpenSave(res.save);
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setCreatingSave(false);
    }
  };

  const handleDeleteSave = async () => {
    if (!deleteSaveTarget) return;
    try {
      await novelRpc({ op: 'delete_save', save_id: deleteSaveTarget.save_id });
      setSaves((prev) => {
        const next = prev.filter((s) => s.save_id !== deleteSaveTarget.save_id);
        if (next.length === 0) setManagingSaves(false);
        return next;
      });
      setDeleteSaveTarget(null);
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    }
  };

  const handleDeleteNovel = async () => {
    try {
      await novelRpc({ op: 'delete_novel', novel_id: novelId });
      setDeleteNovelOpen(false);
      onDeleted();
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    }
  };

  return (
    <div
      data-testid="novel-detail-screen"
      className="relative flex h-full min-h-0 flex-1 flex-col min-w-0 overflow-hidden"
    >
      <div className="flex-1 overflow-y-auto">
        <SafeArea
          minimum={{
            top: CHROME_TOP_EXPR,
            left: 16,
            right: 16,
            bottom: 36,
          }}
        >
          <div className="mx-auto flex w-full max-w-3xl flex-col gap-5 pt-2">
            {loading || !novel ? (
              <div className="flex items-center justify-center py-14 text-muted-foreground">
                <ProgressRing size={20} />
              </div>
            ) : (
              <>
                <GlassSection variant="card" data-testid="novel-cover-card">
                  <div className="flex flex-col gap-3 px-5 pt-5 pb-4">
                    {(novel.genre || novel.pov) && (
                      <div className="flex flex-wrap items-center gap-2">
                        {novel.genre && (
                          <Badge variant="secondary" className="text-[11px]">
                            {novel.genre}
                          </Badge>
                        )}
                        {novel.pov && (
                          <Badge variant="glass" className="text-[11px]">
                            {novel.pov}
                          </Badge>
                        )}
                      </div>
                    )}

                    <h1 className="m-0 text-xl font-semibold tracking-tight text-foreground sm:text-2xl">
                      {novel.title}
                    </h1>

                    {novel.tagline && (
                      <p className="m-0 text-sm leading-snug font-medium text-foreground/90">
                        {novel.tagline}
                      </p>
                    )}

                    {novel.synopsis && (
                      <p className="m-0 text-sm leading-relaxed text-muted-foreground">
                        {novel.synopsis}
                      </p>
                    )}
                  </div>

                  <div className="flex items-center px-5 py-3.5">
                    <Button
                      variant="default"
                      size="m"
                      disabled={creatingSave}
                      data-testid="novel-start-play-btn"
                      onClick={() => {
                        setManagingSaves(false);
                        setSavesDialogOpen(true);
                      }}
                      className="w-full sm:w-auto sm:min-w-[180px]"
                    >
                      <Play size={15} strokeWidth={2} />
                      <span>{t('novelStartReading')}</span>
                    </Button>
                  </div>
                </GlassSection>

                {novel.characters.length > 0 && (
                  <GlassSection variant="card" data-testid="novel-cast-card">
                    <GlassSectionHeader
                      title={t('novelCastTitle')}
                      count={novel.characters.length}
                    />
                    {novel.characters.map((ch) => (
                      <div key={ch.id} className="flex items-start gap-3 px-4 py-3.5">
                        <span
                          aria-hidden="true"
                          className="mt-0.5 inline-flex size-9 shrink-0 items-center justify-center rounded-full bg-primary/12 text-sm font-semibold text-primary"
                        >
                          {ch.name.slice(0, 1)}
                        </span>
                        <div className="min-w-0 flex-1">
                          <div className="flex flex-wrap items-center gap-2">
                            <span className="text-sm font-medium text-foreground">{ch.name}</span>
                            {ch.role && (
                              <Badge variant="secondary" className="text-[11px]">
                                {ch.role}
                              </Badge>
                            )}
                          </div>
                          {(ch.appearance || ch.personality) && (
                            <p className="mt-1 m-0 text-xs leading-relaxed text-muted-foreground">
                              {ch.appearance || ch.personality}
                            </p>
                          )}
                          {ch.relationship && (
                            <p className="mt-1 m-0 text-xs text-foreground/80">
                              {ch.relationship}
                            </p>
                          )}
                        </div>
                      </div>
                    ))}
                  </GlassSection>
                )}

                {novel.chapter_titles.length > 0 && (
                  <GlassSection variant="card" data-testid="novel-chapters-card">
                    <GlassSectionHeader
                      title={t('novelChaptersTitle')}
                      count={novel.chapter_titles.length}
                    />
                    {novel.chapter_titles.map((title, idx) => (
                      <div
                        key={`${idx}-${title}`}
                        className="flex items-center gap-3 px-4 py-2.5 text-sm"
                      >
                        <span className="w-6 shrink-0 font-mono text-xs text-muted-foreground tabular-nums">
                          {String(idx + 1).padStart(2, '0')}
                        </span>
                        <span className="min-w-0 flex-1 truncate text-foreground">{title}</span>
                      </div>
                    ))}
                  </GlassSection>
                )}

                <p className="m-0 px-2 pb-2 text-center text-xs text-muted-foreground">
                  {formatCjkSpacing(t('novelAgentCoCreateHint'))}
                </p>
              </>
            )}
          </div>
        </SafeArea>
      </div>

      <L2TopBar
        title={novel?.title ?? t('novelTitle')}
        onBack={onBack}
        right={
          <DropdownMenu>
            <DropdownMenuTrigger
              render={
                <TopFab
                  shape="round"
                  label={t('novelMoreActions')}
                  data-testid="novel-more-actions-btn"
                >
                  <MoreHorizontal size={18} strokeWidth={1.75} />
                </TopFab>
              }
            />
            <DropdownMenuContent align="end">
              <DropdownMenuItem
                variant="destructive"
                data-testid="novel-delete-menu-item"
                onClick={() => setDeleteNovelOpen(true)}
              >
                <Trash2 size={14} />
                <span>{t('novelDeleteNovel')}</span>
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        }
      />

      <Dialog
        open={savesDialogOpen}
        onOpenChange={(open) => {
          if (!open && !creatingSave) setSavesDialogOpen(false);
        }}
        dismissible={!creatingSave}
        title={t('novelSavesTitle')}
        actions={
          <Button
            variant="tonal"
            disabled={creatingSave}
            onClick={() => setSavesDialogOpen(false)}
          >
            {t('close')}
          </Button>
        }
      >
        <div data-testid="novel-saves-dialog" className="flex min-w-0 flex-col gap-3">
          <GlassSection variant="inset">
            <button
              type="button"
              disabled={creatingSave}
              data-testid="novel-new-save-btn"
              onClick={() => void handleCreateSave()}
              className="ride-pressable-row flex min-h-12 w-full cursor-pointer items-center gap-3 px-3.5 py-3 text-left outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring/50 disabled:pointer-events-none disabled:opacity-60"
            >
              <span className="inline-flex size-8 shrink-0 items-center justify-center rounded-xl bg-primary text-primary-foreground">
                {creatingSave ? <ProgressRing size={14} /> : <Plus size={16} strokeWidth={2.25} />}
              </span>
              <div className="min-w-0 flex-1">
                <div className="text-sm font-medium text-foreground">{t('novelNewSave')}</div>
                <div className="mt-0.5 text-xs text-muted-foreground">{t('novelNewSaveDesc')}</div>
              </div>
              <ChevronRight size={15} className="shrink-0 text-muted-foreground" />
            </button>
          </GlassSection>

          {saves.length > 0 && (
            <GlassSection variant="inset" data-testid="novel-existing-saves-list">
              <GlassSectionHeader
                compact
                title={t('novelExistingSavesHeader')}
                count={saves.length}
                actions={
                  <Button
                    variant="ghost"
                    size="xs"
                    data-testid="novel-manage-saves-btn"
                    onClick={() => setManagingSaves((v) => !v)}
                  >
                    {managingSaves ? t('novelDoneManage') : t('novelManageSaves')}
                  </Button>
                }
              />
              {saves.map((save) => (
                <div
                  key={save.save_id}
                  className="ride-pressable-row flex min-h-12 items-center gap-3 px-3.5 py-2.5"
                >
                  <button
                    type="button"
                    data-testid={`novel-save-item-${save.save_id}`}
                    onClick={() => {
                      setSavesDialogOpen(false);
                      onOpenSave(save);
                    }}
                    className="flex min-w-0 flex-1 cursor-pointer items-center gap-3 text-left outline-none"
                  >
                    <span className="inline-flex size-8 shrink-0 items-center justify-center rounded-xl bg-primary/12 text-primary">
                      <Play size={14} />
                    </span>
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-sm font-medium text-foreground">
                        {save.title}
                      </div>
                      <div className="mt-0.5 flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
                        {save.chapter_title && (
                          <span className="truncate">{save.chapter_title}</span>
                        )}
                        <span className="font-mono text-[11px] tabular-nums">
                          {save.turn_count > 0
                            ? formatCjkSpacing(t('novelTurnLabel', { count: save.turn_count }))
                            : t('novelNotStarted')}
                        </span>
                      </div>
                    </div>
                    {!managingSaves && (
                      <ChevronRight size={15} className="shrink-0 text-muted-foreground" />
                    )}
                  </button>
                  {managingSaves && (
                    <Button
                      variant="destructive"
                      size="xs"
                      data-testid={`novel-delete-save-btn-${save.save_id}`}
                      onClick={() => setDeleteSaveTarget(save)}
                    >
                      <Trash2 size={12} />
                      <span>{t('delete')}</span>
                    </Button>
                  )}
                </div>
              ))}
            </GlassSection>
          )}
        </div>
      </Dialog>

      <Dialog
        open={deleteNovelOpen}
        onOpenChange={(open) => {
          if (!open) setDeleteNovelOpen(false);
        }}
        title={t('novelDeleteNovelTitle', { name: novel?.title ?? '' })}
        description={t('novelDeleteNovelBody')}
        actions={
          <>
            <Button variant="tonal" onClick={() => setDeleteNovelOpen(false)}>
              {t('cancel')}
            </Button>
            <Button variant="destructive" onClick={() => void handleDeleteNovel()}>
              {t('delete')}
            </Button>
          </>
        }
      >
        <div />
      </Dialog>

      <Dialog
        open={deleteSaveTarget !== null}
        onOpenChange={(open) => {
          if (!open) setDeleteSaveTarget(null);
        }}
        title={t('novelDeleteSaveTitle', { name: deleteSaveTarget?.title ?? '' })}
        description={t('novelDeleteSaveBody')}
        actions={
          <>
            <Button variant="tonal" onClick={() => setDeleteSaveTarget(null)}>
              {t('cancel')}
            </Button>
            <Button variant="destructive" onClick={() => void handleDeleteSave()}>
              {t('delete')}
            </Button>
          </>
        }
      >
        <div />
      </Dialog>
    </div>
  );
}
