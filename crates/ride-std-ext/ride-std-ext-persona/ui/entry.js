function resolveMediaUrl(agentId, raw, platform) {
  if (!raw) return '';
  if (
    raw.startsWith('data:') ||
    raw.startsWith('http://') ||
    raw.startsWith('https://') ||
    raw.startsWith('blob:') ||
    raw.startsWith('ride-media://')
  ) {
    return raw;
  }
  const rel = raw.startsWith('asset:') ? raw.slice(6).replace(/^\/+/, '') : raw.replace(/^\/+/, '');
  if (platform === 'windows' || platform === 'android') {
    const protocol =
      typeof window !== 'undefined' && window.location?.protocol === 'http:' ? 'http' : 'https';
    return `${protocol}://ride-media.localhost/${encodeURIComponent(agentId)}/${rel}`;
  }
  return `ride-media://${encodeURIComponent(agentId)}/${rel}`;
}

function escapeHtml(text) {
  return String(text ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

export function mount(container, sdk) {
  let disposed = false;
  let currentAgentId = null;
  let routeAgentId = null;
  let topicAgentId = null;
  let ctxAgentId = null;
  let editing = false;
  let draft = null;
  let state = { loading: true, error: null, data: null, saving: false };

  const isZh = (sdk.layout?.getLocale?.() || '').toLowerCase().startsWith('zh');
  const labels = isZh
    ? {
        noAgent: '请先选择一个 Agent。',
        loading: '正在读取人设…',
        noProfile: '还没有公开资料。',
        noPersona: '还没有写下自己的人设。',
        edit: '编辑',
        save: '保存',
        saving: '保存中…',
        cancel: '取消',
        savedToast: '人设已更新',
        nameLabel: '名称',
        descLabel: '简介',
        personaLabel: '人设正文',
      }
    : {
        noAgent: 'Select an agent first.',
        loading: 'Loading persona…',
        noProfile: 'No public profile yet.',
        noPersona: 'No persona written yet.',
        edit: 'Edit',
        save: 'Save',
        saving: 'Saving…',
        cancel: 'Cancel',
        savedToast: 'Persona updated',
        nameLabel: 'Name',
        descLabel: 'Description',
        personaLabel: 'Persona',
      };

  const draftKey = (agentId) => `persona:draft:${agentId}`;

  async function saveDraft(agentId, nextDraft) {
    if (!agentId || !sdk.storage?.set) return;
    try {
      await sdk.storage.set(draftKey(agentId), nextDraft);
    } catch {
      // storage capability may be omitted in minimal test harnesses
    }
  }

  async function clearDraft(agentId) {
    if (!agentId || !sdk.storage?.remove) return;
    try {
      await sdk.storage.remove(draftKey(agentId));
    } catch {
      // ignore
    }
  }

  async function loadDraft(agentId) {
    if (!agentId || !sdk.storage?.get) return null;
    try {
      const value = await sdk.storage.get(draftKey(agentId));
      return value && typeof value === 'object' ? value : null;
    } catch {
      return null;
    }
  }

  function render() {
    if (disposed) return;
    if (!currentAgentId) {
      container.innerHTML = `<div data-testid="persona-empty" style="color:var(--md-sys-color-on-surface-variant);font-size:14px;">${labels.noAgent}</div>`;
      return;
    }
    if (state.loading) {
      container.innerHTML = `<div data-testid="persona-loading" style="color:var(--md-sys-color-on-surface-variant);font-size:14px;">${labels.loading}</div>`;
      return;
    }
    if (state.error) {
      container.innerHTML = `<div data-testid="persona-error" style="color:var(--md-sys-color-error);font-size:14px;">${escapeHtml(state.error)}</div>`;
      return;
    }

    const data = state.data || {};
    const platform = sdk.layout?.getPlatform?.() || 'macos';
    const avatarUrl = resolveMediaUrl(currentAgentId, data.avatar || '', platform);
    const initial = (data.name || currentAgentId || '?').slice(0, 1).toUpperCase();
    const avatarHtml = avatarUrl
      ? `<img src="${escapeHtml(avatarUrl)}" alt="${escapeHtml(data.name || '')}" style="width:56px;height:56px;border-radius:16px;object-fit:cover;flex-shrink:0;" />`
      : `<div style="width:56px;height:56px;border-radius:16px;background:var(--md-sys-color-secondary-container);color:var(--md-sys-color-on-secondary-container);display:flex;align-items:center;justify-content:center;font-weight:600;font-size:20px;flex-shrink:0;">${escapeHtml(initial)}</div>`;

    if (editing) {
      const activeName = draft?.name ?? data.name ?? '';
      const activeDesc = draft?.description ?? data.description ?? '';
      const activeText = draft?.text ?? data.persona?.text ?? '';
      container.innerHTML = `
        <form data-testid="persona-edit-form" style="display:flex;flex-direction:column;gap:10px;">
          <label style="display:flex;flex-direction:column;gap:4px;font-size:12px;">
            <span>${labels.nameLabel}</span>
            <input name="name" value="${escapeHtml(activeName)}" style="padding:8px 10px;border-radius:10px;border:1px solid var(--md-sys-color-outline);background:var(--md-sys-color-surface);color:var(--md-sys-color-on-surface);" />
          </label>
          <label style="display:flex;flex-direction:column;gap:4px;font-size:12px;">
            <span>${labels.descLabel}</span>
            <input name="description" value="${escapeHtml(activeDesc)}" style="padding:8px 10px;border-radius:10px;border:1px solid var(--md-sys-color-outline);background:var(--md-sys-color-surface);color:var(--md-sys-color-on-surface);" />
          </label>
          <label style="display:flex;flex-direction:column;gap:4px;font-size:12px;">
            <span>${labels.personaLabel}</span>
            <textarea name="text" rows="5" style="padding:8px 10px;border-radius:10px;border:1px solid var(--md-sys-color-outline);background:var(--md-sys-color-surface);color:var(--md-sys-color-on-surface);font-family:inherit;">${escapeHtml(activeText)}</textarea>
          </label>
          <div style="display:flex;justify-content:flex-end;gap:8px;">
            <button type="button" data-action="cancel" style="padding:6px 14px;border-radius:999px;border:0;background:transparent;color:var(--md-sys-color-primary);cursor:pointer;">${labels.cancel}</button>
            <button type="submit" ${state.saving ? 'disabled' : ''} style="padding:6px 16px;border-radius:999px;border:0;background:var(--md-sys-color-primary);color:var(--md-sys-color-on-primary);cursor:pointer;">${state.saving ? labels.saving : labels.save}</button>
          </div>
        </form>
      `;

      const form = container.querySelector('form');
      const syncDraftFromForm = () => {
        if (!form) return;
        const fd = new FormData(form);
        draft = {
          name: String(fd.get('name') || ''),
          description: String(fd.get('description') || ''),
          text: String(fd.get('text') || ''),
        };
        void saveDraft(currentAgentId, draft);
      };
      form?.addEventListener('input', syncDraftFromForm);
      form?.querySelector('[data-action="cancel"]')?.addEventListener('click', () => {
        editing = false;
        draft = null;
        void clearDraft(currentAgentId);
        render();
      });
      form?.addEventListener('submit', async (ev) => {
        ev.preventDefault();
        const fd = new FormData(form);
        const body = {
          name: String(fd.get('name') || ''),
          description: String(fd.get('description') || ''),
          text: String(fd.get('text') || ''),
        };
        state = { ...state, saving: true };
        render();
        try {
          const reply = await sdk.ext.http({
            module: 'self',
            method: 'PUT',
            path: `/agents/${encodeURIComponent(currentAgentId)}/self`,
            body,
          });
          if (reply.status >= 200 && reply.status < 300) {
            state = { loading: false, error: null, data: reply.body, saving: false };
            editing = false;
            draft = null;
            void clearDraft(currentAgentId);
            sdk.ui.toast(labels.savedToast, 'success');
          } else {
            state = { ...state, saving: false, error: reply.body?.error || `HTTP ${reply.status}` };
          }
        } catch (err) {
          state = { ...state, saving: false, error: err instanceof Error ? err.message : String(err) };
        }
        render();
      });
      return;
    }

    const descText = (data.description || '').trim();
    const personaText = (data.persona?.text || '').trim();
    container.innerHTML = `
      <div data-testid="persona-view" style="display:flex;flex-direction:column;gap:12px;">
        <div style="display:flex;align-items:flex-start;gap:12px;">
          ${avatarHtml}
          <div style="flex:1;min-width:0;">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
              <div data-testid="persona-name" style="font-weight:600;font-size:16px;">${escapeHtml(data.name || currentAgentId)}</div>
              <button type="button" data-action="edit" data-testid="persona-edit-btn" style="padding:4px 12px;border-radius:999px;border:0;background:var(--md-sys-color-secondary-container);color:var(--md-sys-color-on-secondary-container);cursor:pointer;font-size:12px;">${labels.edit}</button>
            </div>
            <div data-testid="persona-description" style="margin-top:4px;font-size:13px;color:var(--md-sys-color-on-surface-variant);line-height:1.5;">
              ${descText ? escapeHtml(descText) : labels.noProfile}
            </div>
          </div>
        </div>
        <div data-testid="persona-text" style="padding:12px;border-radius:12px;background:var(--md-sys-color-surface-container-low);font-size:14px;line-height:1.55;white-space:pre-wrap;user-select:text;">
          ${personaText ? escapeHtml(personaText) : `<span style="color:var(--md-sys-color-on-surface-variant);">${labels.noPersona}</span>`}
        </div>
      </div>
    `;
    container.querySelector('[data-action="edit"]')?.addEventListener('click', () => {
      editing = true;
      render();
    });
  }

  async function loadSelf(agentId) {
    currentAgentId = agentId;
    editing = false;
    draft = null;
    if (!agentId) {
      state = { loading: false, error: null, data: null, saving: false };
      render();
      return;
    }
    state = { loading: true, error: null, data: null, saving: false };
    render();
    try {
      const [reply, storedDraft] = await Promise.all([
        sdk.ext.http({
          module: 'self',
          method: 'GET',
          path: `/agents/${encodeURIComponent(agentId)}/self`,
        }),
        loadDraft(agentId),
      ]);
      if (disposed || currentAgentId !== agentId) return;
      if (reply.status >= 200 && reply.status < 300) {
        if (storedDraft) {
          draft = storedDraft;
          editing = true;
        }
        state = { loading: false, error: null, data: reply.body, saving: false };
      } else {
        state = {
          loading: false,
          error: reply.body?.error || `HTTP ${reply.status}`,
          data: null,
          saving: false,
        };
      }
    } catch (err) {
      if (disposed) return;
      state = {
        loading: false,
        error: err instanceof Error ? err.message : String(err),
        data: null,
        saving: false,
      };
    }
    render();
  }

  function reconcileAgentId() {
    const nextId = routeAgentId || topicAgentId || ctxAgentId || null;
    if (nextId !== currentAgentId) {
      void loadSelf(nextId);
    }
  }

  const applyContext = (ctx) => {
    const paramId = ctx?.routeParams?.agentId;
    routeAgentId = typeof paramId === 'string' && paramId ? paramId : null;
    const legacyId = ctx?.agentId;
    ctxAgentId = typeof legacyId === 'string' && legacyId ? legacyId : null;
    reconcileAgentId();
  };

  const applyTopic = (val) => {
    if (typeof val === 'string' && val) {
      topicAgentId = val;
    } else if (val && typeof val === 'object' && typeof val.agentId === 'string' && val.agentId) {
      topicAgentId = val.agentId;
    } else {
      topicAgentId = null;
    }
    reconcileAgentId();
  };

  const unsubCtx = sdk.context.subscribe(applyContext);
  let unsubTopic = null;
  if (sdk.topics?.subscribe) {
    try {
      unsubTopic = sdk.topics.subscribe('ride-std.active-agent', applyTopic);
    } catch {
      unsubTopic = null;
    }
  }

  void sdk.context.get().then(applyContext);
  if (sdk.topics?.get) {
    void sdk.topics.get('ride-std.active-agent').then(applyTopic).catch(() => {});
  }

  return () => {
    disposed = true;
    unsubCtx?.();
    unsubTopic?.();
  };
}
