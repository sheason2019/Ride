import { useCallback, useEffect, useRef, useState, type MutableRefObject, type RefObject } from 'react';
import { useTranslation } from 'react-i18next';
import { formatCjkSpacing } from '@ride/ui';
import type { RideModuleSdk } from '@ride/sdk';
import { resolveMediaUrl } from '../shared/api';
import {
  uint8ArrayToBase64,
  type AgentView,
  type LiveState,
  type ModelView,
  type SlashAnswer,
} from '../shared/types';
import type { ComposerAttachment } from './Composer';
import type { ModelSelectionStatus } from './ModelSelector';

export function useChatComposerActions({
  sdk,
  rpc,
  showToast,
  selectedAgentId,
  selectedAgent,
  liveState,
  rowCount,
  models,
  modelsLoaded,
  effectiveModel,
  effectiveEffort,
  modelStatus,
  setModelMenuOpen,
  setDraftSelection,
  rememberLastUsedModel,
  selectAgent,
  openModuleConfig,
  openAgentConfig,
  composerInputRef,
  pinToBottomRef,
}: {
  sdk: RideModuleSdk;
  rpc: <T = unknown>(req: Record<string, unknown>) => Promise<T>;
  showToast: (message: string, tone?: 'info' | 'success' | 'warning' | 'error') => void;
  selectedAgentId: string | null;
  selectedAgent: AgentView | null;
  liveState: LiveState;
  rowCount: number;
  models: ModelView[];
  modelsLoaded: boolean;
  effectiveModel: string;
  effectiveEffort: string | null;
  modelStatus: ModelSelectionStatus;
  setModelMenuOpen: (open: boolean) => void;
  setDraftSelection: (choice: { model: string; effort: string | null } | null) => void;
  rememberLastUsedModel: (model: string, effort: string | null) => void;
  selectAgent: (agentId: string | null) => Promise<void>;
  openModuleConfig: (section?: string) => void;
  openAgentConfig: (agent: { id: string; name: string }, section?: string) => void;
  composerInputRef: RefObject<HTMLTextAreaElement | null>;
  pinToBottomRef: MutableRefObject<(smooth?: boolean, force?: boolean) => void>;
}) {
  const { t } = useTranslation();
  const objectUrlsRef = useRef<Set<string>>(new Set());
  const sendBaseRowCountRef = useRef<number | null>(null);
  const [composerText, setComposerText] = useState('');
  const [attachments, setAttachments] = useState<ComposerAttachment[]>([]);
  const [uploading, setUploading] = useState(false);
  const [sending, setSending] = useState(false);

  const revokeAttachmentUrl = useCallback((url: string) => {
    if (objectUrlsRef.current.delete(url)) {
      URL.revokeObjectURL(url);
    }
  }, []);

  useEffect(() => {
    const urls = objectUrlsRef.current;
    return () => {
      for (const url of urls) {
        URL.revokeObjectURL(url);
      }
      urls.clear();
    };
  }, []);

  useEffect(() => {
    if (!sending) return;
    const base = sendBaseRowCountRef.current;
    if (liveState.busy || selectedAgent?.busy || (base !== null && rowCount > base)) {
      sendBaseRowCountRef.current = null;
      setSending(false);
    }
  }, [sending, liveState.busy, selectedAgent?.busy, rowCount]);

  const resetSendingState = useCallback(() => {
    setSending(false);
    sendBaseRowCountRef.current = null;
  }, []);

  const guardModelSelection = useCallback((): boolean => {
    if (modelStatus === 'invalid') {
      showToast(formatCjkSpacing(t('modelInvalidBeforeSend', { model: effectiveModel })), 'error');
      if (models.length > 0) setModelMenuOpen(true);
      else openModuleConfig('providers');
      return false;
    }
    if (modelStatus === 'no_models') {
      showToast(formatCjkSpacing(t('noModelsHint')), 'warning');
      openModuleConfig('providers');
      return false;
    }
    if (modelStatus === 'missing') {
      showToast(formatCjkSpacing(t('selectModelBeforeSend')), 'warning');
      if (models.length > 0) setModelMenuOpen(true);
      else openModuleConfig('providers');
      return false;
    }
    return true;
  }, [modelStatus, showToast, t, effectiveModel, models.length, setModelMenuOpen, openModuleConfig]);

  const handleAttachFiles = useCallback(
    async (files: FileList | File[]) => {
      const list = Array.from(files);
      if (list.length === 0) return;
      setUploading(true);
      try {
        const scope = selectedAgentId ?? 'draft';
        for (const file of list) {
          const bytes = new Uint8Array(await file.arrayBuffer());
          const reply = await rpc<{ handle?: string }>({
            op: 'upload_media_bytes',
            scope,
            bytes_base64: uint8ArrayToBase64(bytes),
          });
          if (reply?.handle) {
            const previewUrl = URL.createObjectURL(file);
            objectUrlsRef.current.add(previewUrl);
            setAttachments((prev) => [
              ...prev,
              {
                id: `${Date.now()}-${Math.random().toString(36).slice(2)}`,
                handle: reply.handle!,
                previewUrl,
                label: file.name || 'image.png',
              },
            ]);
          }
        }
      } catch (err) {
        showToast(err instanceof Error ? err.message : String(err), 'error');
      } finally {
        setUploading(false);
      }
    },
    [selectedAgentId, rpc, showToast],
  );

  const handleRemoveAttachment = useCallback(
    (id: string) => {
      setAttachments((prev) => {
        const removed = prev.find((item) => item.id === id);
        if (removed) revokeAttachmentUrl(removed.previewUrl);
        return prev.filter((item) => item.id !== id);
      });
    },
    [revokeAttachmentUrl],
  );

  const handleSend = useCallback(async () => {
    const text = composerText.trim();
    const sentAttachments = attachments;
    const mediaHandles = sentAttachments.map((a) => a.handle);
    if (!text && mediaHandles.length === 0) return;
    if (!guardModelSelection()) return;

    rememberLastUsedModel(effectiveModel, effectiveEffort);
    setComposerText('');
    setAttachments([]);
    sendBaseRowCountRef.current = selectedAgentId ? rowCount : 0;
    setSending(true);
    try {
      if (!selectedAgentId) {
        const created = await rpc<AgentView>({
          op: 'start_agent',
          name: '',
          model: effectiveModel || null,
          effort: effectiveEffort,
          text,
          media: mediaHandles,
        });
        if (created?.id) {
          await selectAgent(created.id);
        }
      } else {
        await rpc({
          op: 'send_chat',
          agent_id: selectedAgentId,
          text,
          media: mediaHandles,
        });
      }
      for (const att of sentAttachments) {
        revokeAttachmentUrl(att.previewUrl);
      }
      pinToBottomRef.current(true, true);
    } catch (err) {
      sendBaseRowCountRef.current = null;
      setSending(false);
      showToast(err instanceof Error ? err.message : String(err), 'error');
      setComposerText(text);
      if (sentAttachments.length > 0) {
        setAttachments((prev) => [...sentAttachments, ...prev]);
      }
    }
  }, [
    composerText,
    attachments,
    guardModelSelection,
    rememberLastUsedModel,
    effectiveModel,
    effectiveEffort,
    selectedAgentId,
    rowCount,
    rpc,
    selectAgent,
    revokeAttachmentUrl,
    pinToBottomRef,
    showToast,
  ]);

  const handleWithdraw = useCallback(
    async (itemId?: string | null) => {
      if (!selectedAgentId || liveState.inbox.length === 0) return;
      try {
        const res = await rpc<{ text?: string; media?: string[] } | null>({
          op: 'withdraw',
          agent_id: selectedAgentId,
          ...(itemId ? { item_id: itemId } : {}),
        });
        if (!res) return;
        const nextText = (res.text ?? '').trim();
        const nextMedia = res.media ?? [];
        if (nextText) {
          setComposerText((prev) => (prev.trim() ? `${nextText}\n${prev}` : nextText));
        }
        if (nextMedia.length > 0) {
          const restored: ComposerAttachment[] = nextMedia.map((handle, idx) => ({
            id: `withdrawn-${Date.now()}-${idx}-${Math.random().toString(36).slice(2)}`,
            handle,
            previewUrl: resolveMediaUrl(selectedAgentId, handle),
            label: handle.split('/').pop() || 'image.png',
          }));
          setAttachments((prev) => [...restored, ...prev]);
        }
        requestAnimationFrame(() => {
          const el = composerInputRef.current;
          if (el) {
            el.focus();
            el.setSelectionRange(el.value.length, el.value.length);
          }
        });
      } catch (err) {
        showToast(err instanceof Error ? err.message : String(err), 'error');
      }
    },
    [selectedAgentId, liveState.inbox.length, rpc, composerInputRef, showToast],
  );

  const handleDeleteQueued = useCallback(
    async (item: { id?: string | null }) => {
      if (!selectedAgentId) return;
      try {
        await rpc({
          op: 'withdraw',
          agent_id: selectedAgentId,
          ...(item.id ? { item_id: item.id } : {}),
        });
      } catch (err) {
        showToast(err instanceof Error ? err.message : String(err), 'error');
      }
    },
    [selectedAgentId, rpc, showToast],
  );

  const handleSendQueuedNow = useCallback(
    async (item: { id?: string | null; text: string; media: string[] }) => {
      if (!selectedAgentId) return;
      try {
        if (item.id) {
          await rpc({
            op: 'send_inbox_now',
            agent_id: selectedAgentId,
            item_id: item.id,
          });
        } else {
          await rpc({ op: 'withdraw', agent_id: selectedAgentId });
          await rpc({ op: 'interrupt', agent_id: selectedAgentId });
          await rpc({
            op: 'send_chat',
            agent_id: selectedAgentId,
            text: item.text,
            media: item.media,
          });
        }
        pinToBottomRef.current(true, true);
      } catch (err) {
        showToast(err instanceof Error ? err.message : String(err), 'error');
      }
    },
    [selectedAgentId, rpc, pinToBottomRef, showToast],
  );

  const handleInterrupt = useCallback(async () => {
    if (!selectedAgentId) return;
    try {
      await rpc({ op: 'interrupt', agent_id: selectedAgentId });
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    }
  }, [selectedAgentId, rpc, showToast]);

  const handleCompact = useCallback(async () => {
    if (!selectedAgentId) return;
    try {
      await rpc({ op: 'compact', agent_id: selectedAgentId });
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    }
  }, [selectedAgentId, rpc, showToast]);

  const handleRunSlash = useCallback(
    async (line: string) => {
      const trimmed = line.trim();
      const ans = await rpc<SlashAnswer | null>({
        op: 'resolve_slash',
        line: trimmed,
        selected: 0,
      }).catch(() => null);
      if (ans) {
        const args = ans.args.trim();
        if (ans.action === 'Config') {
          const parts = args ? args.split(/\s+/) : [];
          if (parts[0] === 'agent') {
            if (selectedAgent) {
              openAgentConfig(selectedAgent, parts[1] || undefined);
            } else {
              showToast(t('selectAgentFirst'), 'error');
            }
            return;
          }
          openModuleConfig(parts[0] || undefined);
          return;
        }
        if (ans.action === 'NewAgent') {
          if (!args) {
            await selectAgent(null);
            return;
          }
          if (!guardModelSelection()) return;
          const created = await rpc<AgentView>({
            op: 'create_agent',
            name: args,
            model: effectiveModel || null,
            effort: effectiveEffort,
          });
          if (created?.id) {
            rememberLastUsedModel(effectiveModel, effectiveEffort);
            await selectAgent(created.id);
          }
          return;
        }
        if (ans.action === 'Models') {
          if (!args) {
            openModuleConfig('providers');
            return;
          }
          if (!selectedAgentId) {
            if (modelsLoaded && !models.some((m) => m.name === args)) {
              const available = models.map((m) => m.name).join(', ');
              showToast(
                formatCjkSpacing(
                  available
                    ? `${t('modelInvalidBeforeSend', { model: args })} (${available})`
                    : t('noModelsHint'),
                ),
                'error',
              );
              return;
            }
            setDraftSelection({ model: args, effort: null });
            rememberLastUsedModel(args, null);
            return;
          }
        }
        if (ans.action === 'Modules') {
          void sdk.navigation.navigateApp('/central/detail');
          return;
        }
        if (ans.action === 'Reload') {
          try {
            const res = await rpc<{ summary?: string }>({ op: 'reload_config' });
            showToast(res?.summary || t('reloadedModuleConfig'), 'success');
          } catch (err) {
            showToast(
              t('reloadFailed', { error: err instanceof Error ? err.message : String(err) }),
              'error',
            );
          }
          return;
        }
      }
      if (selectedAgentId) {
        try {
          await rpc({ op: 'run_slash', agent_id: selectedAgentId, line: ans?.line ?? trimmed });
        } catch (err) {
          showToast(err instanceof Error ? err.message : String(err), 'error');
        }
      }
    },
    [
      rpc,
      selectedAgent,
      openAgentConfig,
      showToast,
      t,
      openModuleConfig,
      selectAgent,
      guardModelSelection,
      effectiveModel,
      effectiveEffort,
      rememberLastUsedModel,
      selectedAgentId,
      modelsLoaded,
      models,
      setDraftSelection,
      sdk,
    ],
  );

  const handleResolveSlash = useCallback(
    async (line: string, selected: number) => {
      const ans = await rpc<SlashAnswer | null>({
        op: 'resolve_slash',
        line,
        selected,
      });
      return ans?.line ?? null;
    },
    [rpc],
  );

  return {
    composerText,
    setComposerText,
    attachments,
    uploading,
    sending,
    resetSendingState,
    handleAttachFiles,
    handleRemoveAttachment,
    handleSend,
    handleWithdraw,
    handleDeleteQueued,
    handleSendQueuedNow,
    handleInterrupt,
    handleCompact,
    handleRunSlash,
    handleResolveSlash,
  };
}
