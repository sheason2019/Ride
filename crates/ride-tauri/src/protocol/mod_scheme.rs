use std::path::{Path, PathBuf};

use ride_kernel::bundle::BundleDirs;
use ride_kernel::wasm::ModuleManifest;
use ride_kernel::{RidePaths, SyncedModule};

use super::{
    allowed_origin, options_preflight, parse_scheme_target, resolve_confined_file,
    serve_file_with_range, status_response,
};
use tauri::http::{HeaderValue, Request, Response, StatusCode, header};

pub const L2_ESM_WRAPPER_HTML: &str = "__ride_l2_esm__.html";
pub const L2_ESM_WRAPPER_JS: &str = "__ride_l2_esm__.js";

const L2_ESM_WRAPPER_HTML_BODY: &str = r#"<!doctype html>
<html>
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1.0, viewport-fit=cover" />
    <style>
      html, body {
        margin: 0;
        padding: 0;
        width: 100%;
        height: 100%;
        background: transparent;
        color: var(--foreground, inherit);
        font-family: var(--font-sans, system-ui, sans-serif);
      }
      #ride-module-root {
        width: 100%;
        height: 100%;
        display: flex;
        flex-direction: column;
      }
    </style>
    <script type="module" src="./__ride_l2_esm__.js"></script>
  </head>
  <body>
    <div id="ride-module-root"></div>
  </body>
</html>
"#;

const L2_ESM_WRAPPER_JS_BODY: &str = r#"function applyTokens(snapshot) {
  const root = document.documentElement;
  if (!root || !snapshot) return;
  root.setAttribute('data-theme', snapshot.mode);
  root.classList.toggle('dark', snapshot.mode === 'dark');
  if (snapshot.nativeVibrancy) {
    root.dataset.nativeVibrancy = 'true';
  } else {
    delete root.dataset.nativeVibrancy;
  }
  const glassTier =
    snapshot.glassTier ?? (snapshot.nativeVibrancy ? 'native-vibrancy' : null);
  if (glassTier) {
    root.dataset.glassTier = glassTier;
  } else {
    delete root.dataset.glassTier;
  }
  root.style.background = 'transparent';
  root.style.backgroundColor = 'transparent';
  const tokens = snapshot.tokens || {};
  for (const [k, v] of Object.entries(tokens)) {
    root.style.setProperty(k, v);
  }
}

function normalizeInsets(raw) {
  const num = (v) => {
    const n = Number(v ?? 0);
    return Number.isFinite(n) && n > 0 ? n : 0;
  };
  if (!raw || typeof raw !== 'object') return { top: 0, right: 0, bottom: 0, left: 0, ime: 0 };
  return { top: num(raw.top), right: num(raw.right), bottom: num(raw.bottom), left: num(raw.left), ime: num(raw.ime) };
}

function applyRemainingInsets(insets, chromeTop, keyboardAnimating) {
  const root = document.documentElement;
  if (!root) return;
  const n = normalizeInsets(insets);
  root.style.setProperty('--safe-area-top', `${n.top}px`);
  root.style.setProperty('--safe-area-right', `${n.right}px`);
  root.style.setProperty('--safe-area-bottom', `${n.bottom}px`);
  root.style.setProperty('--safe-area-left', `${n.left}px`);
  root.style.setProperty('--ride-raw-inset-top', `${n.top}px`);
  root.style.setProperty('--ride-raw-inset-right', `${n.right}px`);
  root.style.setProperty('--ride-raw-inset-bottom', `${n.bottom}px`);
  root.style.setProperty('--ride-raw-inset-left', `${n.left}px`);
  root.style.setProperty('--inset-top', `${n.top}px`);
  root.style.setProperty('--inset-right', `${n.right}px`);
  root.style.setProperty('--inset-bottom', `${n.bottom}px`);
  root.style.setProperty('--inset-left', `${n.left}px`);
  root.style.setProperty('--keyboard-height', `${n.ime}px`);
  if (chromeTop !== undefined) {
    const chrome = Number.isFinite(chromeTop) && chromeTop > 0 ? chromeTop : 0;
    root.style.setProperty('--ride-chrome-top', `${chrome}px`);
  }
  if (keyboardAnimating === true) {
    root.setAttribute('data-keyboard-animating', 'true');
  } else if (keyboardAnimating === false) {
    root.removeAttribute('data-keyboard-animating');
  }
}

function sameInsets(a, b) {
  return a.top === b.top && a.right === b.right && a.bottom === b.bottom && a.left === b.left && a.ime === b.ime;
}

function isSafeEntryRelPath(raw) {
  if (typeof raw !== 'string') return false;
  let trimmed = raw.trim().replace(/\\/g, '/');
  while (trimmed.startsWith('./')) {
    trimmed = trimmed.slice(2);
  }
  if (!trimmed || trimmed.startsWith('/') || trimmed.includes('\0') || trimmed.includes(':')) {
    return false;
  }
  const parts = trimmed.split('/');
  if (parts.some((p) => !p || p === '.' || p === '..')) return false;
  return trimmed.endsWith('.js') || trimmed.endsWith('.mjs');
}

function matchesTopicPattern(pattern, topic) {
  if (pattern === '*') return true;
  if (pattern.endsWith('*')) {
    return topic.startsWith(pattern.slice(0, -1));
  }
  return pattern === topic;
}

function parseModuleTarget(payload, caller) {
  const rawTarget =
    payload && typeof payload === 'object' && typeof payload.target === 'string'
      ? payload.target.trim()
      : '';
  if (!rawTarget || rawTarget === 'self') {
    return { target: caller.id ?? 'self', rawTarget: 'self' };
  }
  return { target: rawTarget, rawTarget };
}

function isTargetCallAllowed(declared, prefixes, payload, caller) {
  if (prefixes.some((p) => declared.has(`${p}:*`))) return true;
  const target = parseModuleTarget(payload, caller);
  const sameSelf =
    target.rawTarget === 'self' || (caller.id !== undefined && target.target === caller.id);
  if (sameSelf && prefixes.some((p) => declared.has(`${p}:self`))) {
    return true;
  }
  if (target.target.startsWith('interface:')) {
    const iface = target.target.slice('interface:'.length);
    return prefixes.some(
      (p) => declared.has(`${p}:interface:${iface}`) || declared.has(`${p}:${target.target}`),
    );
  }
  return (
    !!target.target &&
    target.target !== 'self' &&
    prefixes.some((p) => declared.has(`${p}:${target.target}`))
  );
}

function isTopicReadAllowed(declared, topic, caller) {
  if (!topic) return false;
  const shared = caller.sharedContextTopics;
  if (Array.isArray(shared) && shared.length > 0) {
    if (!shared.some((pattern) => matchesTopicPattern(pattern, topic))) {
      return false;
    }
  }
  for (const cap of declared) {
    if (cap === '*' || cap === 'topic:*' || cap === 'topic:read:*') return true;
    if (cap.startsWith('topic:read:') && matchesTopicPattern(cap.slice('topic:read:'.length), topic)) {
      return true;
    }
  }
  return false;
}

function isStreamSubscribeAllowed(declared, opts, caller) {
  if (declared.has('*')) return true;
  return isTargetCallAllowed(declared, ['module_stream'], opts, caller);
}

function normalizeSubPath(raw) {
  let trimmed = String(raw || '').trim();
  if (trimmed.startsWith('#')) trimmed = trimmed.slice(1).trim();
  if (!trimmed || trimmed === '/') return '/';
  const qIdx = trimmed.indexOf('?');
  const pathPart = qIdx < 0 ? trimmed : trimmed.slice(0, qIdx);
  const queryPart = qIdx < 0 ? '' : trimmed.slice(qIdx);
  const cleanPath = !pathPart || pathPart === '/' ? '/' : pathPart.startsWith('/') ? pathPart : `/${pathPart}`;
  return `${cleanPath}${queryPart === '?' ? '' : queryPart}`;
}

function createGuestSdk(port, data) {
  let nextId = 1;
  let currentTheme = {
    ...data.themeSnapshot,
    nativeVibrancy: data.themeSnapshot.nativeVibrancy ?? data.nativeVibrancy,
    glassTier:
      data.themeSnapshot.glassTier ??
      data.glassTier ??
      (data.themeSnapshot.nativeVibrancy ?? data.nativeVibrancy
        ? 'native-vibrancy'
        : undefined),
  };
  let currentContext = data.context;
  let currentLocale = data.locale;
  let currentNavState = data.navigationState;
  let currentPreferences = data.preferences;
  let subPath = normalizeSubPath(data.subPath || '/');
  const declared = new Set(Array.isArray(data.capabilities) ? data.capabilities : []);
  const caller = {
    id: data.id,
    sharedContextTopics: data.sharedContextTopics,
  };
  const pending = new Map();
  const themeListeners = new Set();
  const contextListeners = new Set();
  const subPathListeners = new Set();
  const topicListeners = new Map();
  const streamListeners = new Map();
  const insetListeners = new Set();
  const navStateListeners = new Set();
  const preferencesListeners = new Set();
  let nextStreamSeq = 1;
  let currentInsets = normalizeInsets(data.insets);
  let currentChromeTop = data.chromeTop;
  let currentKeyboardAnimating = data.keyboardAnimating === true;
  let lastNotifiedInsets = currentInsets;
  let lastNotifiedChromeTop = currentChromeTop;

  applyTokens(currentTheme);
  applyRemainingInsets(currentInsets, currentChromeTop, currentKeyboardAnimating);

  const onKeyDown = (e) => {
    if (e.defaultPrevented) return;
    if ((e.metaKey || e.ctrlKey) && !e.altKey) {
      const k = (e.key || '').toLowerCase();
      if (k === 'k' || e.key === ',') {
        e.preventDefault();
        port.postMessage({
          type: 'ride:shortcut',
          shortcut: {
            key: e.key,
            code: e.code,
            metaKey: Boolean(e.metaKey),
            ctrlKey: Boolean(e.ctrlKey),
            shiftKey: Boolean(e.shiftKey),
            altKey: Boolean(e.altKey),
          },
        });
      }
    }
  };
  const call = (kind, payload) =>
    new Promise((resolve, reject) => {
      const id = nextId++;
      pending.set(id, { resolve, reject });
      port.postMessage({ id, kind, payload });
    });

  const isChildFrame = typeof window !== 'undefined' && window.parent !== window;
  const onHashChange = () => {
    try {
      const next = normalizeSubPath(window.location.hash || '/');
      if (next !== subPath) {
        subPath = next;
        for (const cb of subPathListeners) cb(subPath);
        void call('navigation:pushSubPath', { subPath: next, replace: true }).catch(() => {});
      }
    } catch {
      // opaque-origin sandboxed frames may restrict location access
    }
  };
  if (isChildFrame) {
    window.addEventListener('hashchange', onHashChange);
  }

  window.addEventListener('keydown', onKeyDown);

  port.onmessage = (msg) => {
    const payload = msg.data;
    if (!payload) return;
    if (payload.type === 'ride:dispose') {
      window.removeEventListener('keydown', onKeyDown);
      if (isChildFrame) window.removeEventListener('hashchange', onHashChange);
      subPathListeners.clear();
      streamListeners.clear();
      navStateListeners.clear();
      preferencesListeners.clear();
      if (typeof mountedCleanup === 'function') {
        mountedCleanup();
        mountedCleanup = null;
      }
      return;
    }
    if (typeof payload.id === 'number') {
      const entry = pending.get(payload.id);
      if (!entry) return;
      pending.delete(payload.id);
      if (payload.ok) {
        entry.resolve(payload.result);
      } else {
        entry.reject(new Error(payload.error || 'sandbox rpc failed'));
      }
      return;
    }
    if (payload.type === 'ride:theme') {
      currentTheme = payload.snapshot;
      applyTokens(currentTheme);
      applyRemainingInsets(currentInsets, currentChromeTop);
      for (const cb of themeListeners) cb(currentTheme);
    } else if (payload.type === 'ride:nav-state') {
      currentNavState = payload.state;
      for (const cb of navStateListeners) cb(currentNavState);
    } else if (payload.type === 'ride:preferences') {
      currentPreferences = payload.prefs;
      for (const cb of preferencesListeners) cb(currentPreferences);
    } else if (payload.type === 'ride:insets') {
      const next = normalizeInsets(payload.insets);
      const nextChromeTop = payload.chromeTop ?? currentChromeTop;
      const nextAnimating = payload.keyboardAnimating ?? currentKeyboardAnimating;
      if (
        !sameInsets(next, currentInsets) ||
        nextChromeTop !== currentChromeTop ||
        nextAnimating !== currentKeyboardAnimating
      ) {
        currentInsets = next;
        currentChromeTop = nextChromeTop;
        currentKeyboardAnimating = nextAnimating;
        applyRemainingInsets(currentInsets, currentChromeTop, currentKeyboardAnimating);
        if (
          !currentKeyboardAnimating &&
          (!sameInsets(currentInsets, lastNotifiedInsets) ||
            currentChromeTop !== lastNotifiedChromeTop)
        ) {
          lastNotifiedInsets = currentInsets;
          lastNotifiedChromeTop = currentChromeTop;
          for (const cb of [...insetListeners]) cb({ ...currentInsets });
        }
      }
    } else if (payload.type === 'ride:context') {
      currentContext = payload.context;
      if (currentContext?.locale) {
        currentLocale = currentContext.locale;
      }
      for (const cb of contextListeners) cb(currentContext);
    } else if (payload.type === 'ride:locale') {
      currentLocale = payload.locale;
    } else if (payload.type === 'ride:subpath') {
      const next = normalizeSubPath(payload.subPath || '/');
      if (next !== subPath) {
        subPath = next;
        for (const cb of subPathListeners) cb(subPath);
      }
    } else if (payload.type === 'ride:topic') {
      const set = topicListeners.get(payload.topic);
      if (set) {
        for (const cb of set) cb(payload.value);
      }
    } else if (payload.type === 'ride:stream') {
      const cb = streamListeners.get(payload.streamId);
      if (cb) cb(payload.event);
    }
  };

  return {
    ext: {
      http: (opts) => call('ext:http', opts),
    },
    rpc: {
      call: (opts) => call('module:rpc', opts),
    },
    stream: {
      subscribe: (opts, cb) => {
        if (!isStreamSubscribeAllowed(declared, opts, caller)) {
          const target = parseModuleTarget(opts, caller);
          throw new Error(`capability denied (module_stream:${target.target}) for module ${data.id}`);
        }
        const localId = `stream-${nextStreamSeq++}`;
        streamListeners.set(localId, cb);
        call('module:streamSubscribe', { ...opts, localId }).catch(() => {});
        return () => {
          streamListeners.delete(localId);
          void call('module:streamUnsubscribe', { localId }).catch(() => {});
        };
      },
    },
    slots: {
      list: (slotId) => call('slots:list', { slotId }),
      open: (opts) => call('slots:open', opts),
      close: (slotId) => call('slots:close', { slotId }),
    },
    media: {
      uploadPath: (scope, path, target) =>
        call('media:uploadPath', { scope, path, ...(target || {}) }),
      size: (scope, path, target) =>
        call('media:size', { scope, path, ...(target || {}) }),
      streamInfo: () => call('media:streamInfo', {}),
    },
    storage: {
      get: (key) => call('storage:get', { key }),
      set: (key, value) => call('storage:set', { key, value }),
      remove: (key) => call('storage:remove', { key }),
      keys: () => call('storage:keys', {}),
    },
    topics: {
      get: (topic) => call('topics:get', { topic }),
      publish: (topic, value) => call('topics:publish', { topic, value }),
      subscribe: (topic, cb) => {
        if (!isTopicReadAllowed(declared, topic, caller)) {
          throw new Error(`capability denied (topic:read:${topic || '*'}) for module ${data.id}`);
        }
        let set = topicListeners.get(topic);
        if (!set) {
          set = new Set();
          topicListeners.set(topic, set);
        }
        set.add(cb);
        void call('topics:subscribe', { topic }).catch(() => {});
        return () => {
          const current = topicListeners.get(topic);
          if (!current) return;
          current.delete(cb);
          if (current.size === 0) {
            topicListeners.delete(topic);
            void call('topics:unsubscribe', { topic }).catch(() => {});
          }
        };
      },
    },
    context: {
      get: () => call('context:get'),
      subscribe: (cb) => {
        contextListeners.add(cb);
        cb(currentContext);
        return () => contextListeners.delete(cb);
      },
    },
    theme: {
      getSnapshot: () => currentTheme,
      onChange: (cb) => {
        themeListeners.add(cb);
        return () => themeListeners.delete(cb);
      },
    },
    navigation: {
      getSubPath: () => subPath,
      pushSubPath: (nextRaw, pushOpts) => {
        const next = normalizeSubPath(nextRaw);
        if (next === subPath && !pushOpts?.replace) return;
        subPath = next;
        for (const cb of subPathListeners) cb(subPath);
        void call('navigation:pushSubPath', {
          subPath: next,
          replace: Boolean(pushOpts?.replace),
        }).catch(() => {});
      },
      subscribeSubPath: (cb) => {
        subPathListeners.add(cb);
        return () => {
          subPathListeners.delete(cb);
        };
      },
      navigateApp: (targetRoute) => call('navigation:navigateApp', { targetRoute }),
      navigateModule: (target, path = '/', params = {}) =>
        call('navigation:navigateModule', { target, path, params }),
      goBack: () => call('navigation:goBack'),
      getState: () => call('navigation:getState'),
      subscribeState: (cb) => {
        if (!declared.has('*') && !declared.has('navigation')) {
          throw new Error(`capability denied (navigation) for module ${data.id}`);
        }
        navStateListeners.add(cb);
        if (currentNavState) cb(currentNavState);
        else {
          void call('navigation:getState').then((s) => {
            if (!currentNavState) currentNavState = s;
            if (navStateListeners.has(cb)) cb(currentNavState);
          }).catch(() => {});
        }
        return () => navStateListeners.delete(cb);
      },
      openCommandPalette: () => call('navigation:openCommandPalette'),
    },
    preferences: {
      get: () => call('preferences:get'),
      setTheme: (theme) => call('preferences:setTheme', { theme }),
      setLocale: (locale) => call('preferences:setLocale', { locale }),
      subscribe: (cb) => {
        if (!declared.has('*') && !declared.has('preferences')) {
          throw new Error(`capability denied (preferences) for module ${data.id}`);
        }
        preferencesListeners.add(cb);
        if (currentPreferences) cb(currentPreferences);
        else {
          void call('preferences:get').then((p) => {
            if (!currentPreferences) currentPreferences = p;
            if (preferencesListeners.has(cb)) cb(currentPreferences);
          }).catch(() => {});
        }
        return () => preferencesListeners.delete(cb);
      },
    },
    ui: {
      toast: (message, severity) => {
        void call('ui:toast', { message, severity });
      },
      copyText: (text) => call('ui:copyText', { text }),
      openUrl: (url) => call('ui:openUrl', { url }),
      pickFiles: (opts) => call('ui:pickFiles', opts),
      previewImage: (src, alt) => call('ui:previewImage', { src, alt }),
    },
    layout: {
      getSafeAreaInsets: () => ({ top: currentInsets.top, right: currentInsets.right, bottom: currentInsets.bottom, left: currentInsets.left }),
      getKeyboardHeight: () => currentInsets.ime,
      subscribeInsets: (cb) => {
        insetListeners.add(cb);
        cb({ ...currentInsets });
        return () => insetListeners.delete(cb);
      },
      getPlatform: () => data.platform,
      getLocale: () => currentLocale,
    },
  };
}

let mountedCleanup = null;

function isAllowedEntryUrl(url, storageKey) {
  if (typeof url !== 'string' || !url || !storageKey) return false;
  const s = encodeURIComponent(storageKey);
  return (
    url.startsWith(`ride-mod://${s}/`) ||
    url.startsWith(`https://ride-mod.localhost/${s}/`) ||
    url.startsWith(`http://ride-mod.localhost/${s}/`) ||
    url.startsWith(`ride-mod://${storageKey}/`) ||
    url.startsWith(`https://ride-mod.localhost/${storageKey}/`) ||
    url.startsWith(`http://ride-mod.localhost/${storageKey}/`)
  );
}

window.addEventListener('message', async function onInit(event) {
  const data = event.data;
  if (!data || data.type !== 'ride:init' || !event.ports || event.ports.length === 0) {
    return;
  }
  window.removeEventListener('message', onInit);
  const port = event.ports[0];
  const sdk = createGuestSdk(port, data);
  const root = document.getElementById('ride-module-root');
  if (!root) return;
  try {
    let resolvedUrl = null;
    if (isAllowedEntryUrl(data.entryUrl, data.storageKey)) {
      resolvedUrl = data.entryUrl;
    } else if (isSafeEntryRelPath(data.entryRelPath)) {
      resolvedUrl = new URL(data.entryRelPath, import.meta.url).href;
    }
    if (!resolvedUrl) {
      throw new Error(`Invalid ESM module entry for ${data.id}`);
    }
    const loaded = await import(resolvedUrl);
    if (typeof loaded?.mount !== 'function') {
      throw new Error(`Module ${data.id} entry does not export mount(container, sdk)`);
    }
    if (typeof mountedCleanup === 'function') {
      mountedCleanup();
    }
    mountedCleanup = loaded.mount(root, sdk);
  } catch (err) {
    root.textContent = err instanceof Error ? err.message : String(err);
  }
});
"#;

fn serve_synthetic_response(
    request: &Request<Vec<u8>>,
    content_type: &str,
    body: &'static [u8],
    extra_headers: &[(&str, &str)],
) -> Response<Vec<u8>> {
    let origin = allowed_origin(request.headers());
    if request.method() == tauri::http::Method::OPTIONS {
        return options_preflight(origin);
    }
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, body.len().to_string())
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin)
        .header("X-Content-Type-Options", "nosniff");
    for (name, value) in extra_headers {
        if let Ok(val) = HeaderValue::from_str(value) {
            builder = builder.header(*name, val);
        }
    }
    builder
        .body(body.to_vec())
        .unwrap_or_else(|_| status_response(StatusCode::INTERNAL_SERVER_ERROR, origin))
}

pub fn build_l2_html_csp(storage_key: &str) -> String {
    let prefix = format!(
        "ride-mod://{storage_key}/ https://ride-mod.localhost/{storage_key}/ http://ride-mod.localhost/{storage_key}/"
    );
    let dev_ancestors = if cfg!(debug_assertions) {
        " http://localhost:1420 http://127.0.0.1:1420"
    } else {
        ""
    };
    format!(
        "default-src 'none'; \
         script-src {prefix}; \
         style-src 'unsafe-inline' {prefix}; \
         img-src {prefix} ride-media: https://ride-media.localhost http://ride-media.localhost data: blob:; \
         font-src {prefix} data:; \
         media-src {prefix} ride-media: https://ride-media.localhost http://ride-media.localhost data: blob:; \
         connect-src 'none'; \
         frame-ancestors 'self' tauri://localhost https://tauri.localhost http://tauri.localhost{dev_ancestors}"
    )
}

fn manifest_ui_assets(dir: &Path) -> Option<(bool, PathBuf)> {
    let manifest_path = dir.join("module.json");
    if !manifest_path.is_file() {
        return None;
    }
    let raw = std::fs::read_to_string(&manifest_path).ok()?;
    let manifest = ModuleManifest::parse(&raw).ok()?;
    let rel_assets = manifest.normalized_assets()?;
    let canon_root = dir.canonicalize().ok()?;
    let canon_assets = dir.join(rel_assets).canonicalize().ok()?;
    if canon_assets.starts_with(&canon_root) && canon_assets.is_dir() {
        return Some((true, canon_assets));
    }
    Some((true, PathBuf::new()))
}

/// Whether a direct `ride-mod://` request for this module package must be refused
/// on the host record alone (`state.json` says disabled or lacks approvals).
fn module_ui_blocked(paths: &RidePaths, storage_key: &str) -> bool {
    let dirs = BundleDirs::from_dir_name(paths, storage_key);
    let Ok(Some(state)) = ride_kernel::bundle::BundleState::load(&dirs.state()) else {
        return false;
    };
    if state.disabled {
        return true;
    }
    let Ok(raw) = std::fs::read_to_string(dirs.code().join("module.json")) else {
        return false;
    };
    let Ok(manifest) = ModuleManifest::parse(&raw) else {
        return false;
    };
    !ride_kernel::bundle::module_effectively_enabled(&manifest, &state)
}

fn resolve_module_ui_root(
    paths: &RidePaths,
    modules: &[SyncedModule],
    storage_key: &str,
) -> Option<PathBuf> {
    if let Some(entry) = modules.iter().find(|m| m.storage_key == storage_key) {
        if let Some(dir) = entry.assets_dir.as_ref()
            && dir.is_dir()
        {
            return Some(dir.clone());
        }
        if let Some(sha) = entry.assets_sha256.as_deref()
            && ride_kernel::bundle::is_valid_sha256_hex(sha)
        {
            let cached = paths.client_ui_cache().join(sha);
            if cached.join(".assets-ready").is_file() {
                return Some(cached);
            }
        }
    }
    if module_ui_blocked(paths, storage_key) {
        return None;
    }
    let code_dir = BundleDirs::from_dir_name(paths, storage_key).code();
    if let Some((_, dir)) = manifest_ui_assets(&code_dir) {
        return dir.is_dir().then_some(dir);
    }
    let installed = code_dir.join("ui");
    installed.is_dir().then_some(installed)
}

#[cfg(test)]
pub fn handle_mod_request(paths: &RidePaths, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    handle_mod_request_with_modules(paths, &[], request)
}

pub fn handle_mod_request_with_modules(
    paths: &RidePaths,
    modules: &[SyncedModule],
    request: &Request<Vec<u8>>,
) -> Response<Vec<u8>> {
    let origin = allowed_origin(request.headers());
    let target = match parse_scheme_target(&request.uri().to_string(), "ride-mod") {
        Ok(target) => target,
        Err(status) => return status_response(status, origin),
    };
    let Some(root) = resolve_module_ui_root(paths, modules, &target.scope) else {
        return status_response(StatusCode::NOT_FOUND, origin);
    };
    serve_mod_from_root(&root, &target.rel_path, request, &target.scope)
}

pub fn serve_mod_from_root(
    root: &Path,
    rel_path: &str,
    request: &Request<Vec<u8>>,
    storage_key: &str,
) -> Response<Vec<u8>> {
    let origin = allowed_origin(request.headers());
    let rel = if rel_path.is_empty() {
        "index.html"
    } else {
        rel_path
    };
    let csp = build_l2_html_csp(storage_key);
    let html_headers: [(&str, &str); 2] = [
        ("Content-Security-Policy", csp.as_str()),
        ("Cache-Control", "no-store, must-revalidate"),
    ];
    if rel == L2_ESM_WRAPPER_HTML {
        return serve_synthetic_response(
            request,
            "text/html; charset=utf-8",
            L2_ESM_WRAPPER_HTML_BODY.as_bytes(),
            &html_headers,
        );
    }
    if rel == L2_ESM_WRAPPER_JS {
        return serve_synthetic_response(
            request,
            "text/javascript; charset=utf-8",
            L2_ESM_WRAPPER_JS_BODY.as_bytes(),
            &[("Cache-Control", "no-store, must-revalidate")],
        );
    }
    let file_path = match resolve_confined_file(root, rel) {
        Ok(path) => path,
        Err(status) => return status_response(status, origin),
    };
    let is_html = file_path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"));
    if is_html {
        serve_file_with_range(request, &file_path, &html_headers)
    } else {
        serve_file_with_range(
            request,
            &file_path,
            &[("Cache-Control", "no-store, must-revalidate")],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri::http::StatusCode;

    fn request(
        paths: &RidePaths,
        synced: Option<&[SyncedModule]>,
        uri: &str,
        origin: Option<&str>,
    ) -> Response<Vec<u8>> {
        let mut builder = Request::builder().uri(uri);
        if let Some(origin) = origin {
            builder = builder.header("Origin", origin);
        }
        let req = builder.body(Vec::new()).unwrap();
        match synced {
            Some(synced) => handle_mod_request_with_modules(paths, synced, &req),
            None => handle_mod_request(paths, &req),
        }
    }

    fn get(paths: &RidePaths, uri: &str, origin: Option<&str>) -> Response<Vec<u8>> {
        request(paths, None, uri, origin)
    }

    fn get_synced(
        paths: &RidePaths,
        synced: &[SyncedModule],
        uri: &str,
        origin: Option<&str>,
    ) -> Response<Vec<u8>> {
        request(paths, Some(synced), uri, origin)
    }

    fn header<'a>(res: &'a Response<Vec<u8>>, name: &str) -> &'a str {
        res.headers().get(name).unwrap().to_str().unwrap()
    }

    fn ready_cache(paths: &RidePaths, sha: &str) -> PathBuf {
        let dir = paths.client_ui_cache().join(sha);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".assets-ready"), b"1").unwrap();
        dir
    }

    fn synced_module(id: &str, sha: &str, cache_dir: PathBuf) -> SyncedModule {
        SyncedModule {
            id: id.into(),
            storage_key: ride_kernel::bundle::storage_key(id),
            version: "0.2.0".into(),
            provides: Vec::new(),
            wasm_sha256: "0".repeat(64),
            assets_sha256: Some(sha.to_string()),
            assets_dir: Some(cache_dir),
            capabilities: Vec::new(),
            sandbox_dir: PathBuf::new(),
        }
    }

    fn demo_key() -> String {
        ride_kernel::bundle::storage_key("local/demo")
    }

    fn temp_bundle_root() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ride-mod-test-{}", uuid::Uuid::new_v4()));
        let ui_dir = dir.join(format!("modules/{}/code/ui/assets", demo_key()));
        std::fs::create_dir_all(&ui_dir).unwrap();
        std::fs::write(
            dir.join(format!("modules/{}/code/ui/index.html", demo_key())),
            "<!doctype html><html><body>demo</body></html>",
        )
        .unwrap();
        std::fs::write(
            ui_dir.join("entry.js"),
            "export function mount() { return () => {}; }",
        )
        .unwrap();
        std::fs::write(dir.join("secret.txt"), "top-secret").unwrap();
        dir
    }

    struct TestHome(PathBuf);

    impl Drop for TestHome {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn test_paths() -> (TestHome, RidePaths) {
        let home = TestHome(temp_bundle_root());
        let paths = RidePaths::new(&home.0);
        (home, paths)
    }

    #[test]
    fn mod_scheme_serves_esm_and_html_csp_and_blocks_traversal() {
        let (_home, paths) = test_paths();
        let dk = demo_key();

        let esm_res = get(
            &paths,
            &format!("ride-mod://{dk}/assets/entry.js"),
            Some("tauri://localhost"),
        );
        assert_eq!(esm_res.status(), StatusCode::OK);
        assert_eq!(
            header(&esm_res, "content-type"),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(
            header(&esm_res, "access-control-allow-origin"),
            "tauri://localhost"
        );

        let html_res = get(
            &paths,
            &format!("https://ride-mod.localhost/{dk}/index.html"),
            Some("https://tauri.localhost"),
        );
        assert_eq!(html_res.status(), StatusCode::OK);
        assert!(html_res.headers().contains_key("content-security-policy"));
        assert_eq!(
            header(&html_res, "access-control-allow-origin"),
            "https://tauri.localhost"
        );

        for evil in [
            format!("ride-mod://{dk}/../../../secret.txt"),
            format!("ride-mod://{dk}/%2e%2e/%2e%2e/%2e%2e/secret.txt"),
            "https://ride-mod.localhost/../secret.txt".to_string(),
        ] {
            assert_eq!(
                get(&paths, &evil, None).status(),
                StatusCode::FORBIDDEN,
                "uri={evil}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn mod_scheme_rejects_symlink_escape() {
        let (home, paths) = test_paths();
        let dk = demo_key();
        let escape_link = home.0.join(format!("modules/{dk}/code/ui/escape.txt"));
        std::os::unix::fs::symlink(home.0.join("secret.txt"), &escape_link).unwrap();

        let res = get(&paths, &format!("ride-mod://{dk}/escape.txt"), None);
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn mod_scheme_resolves_synced_client_cache() {
        let (_home, paths) = test_paths();
        let sha = "a".repeat(64);
        let cache_dir = ready_cache(&paths, &sha);
        std::fs::write(
            cache_dir.join("entry.js"),
            "export function mount() { return 'cached'; }",
        )
        .unwrap();

        let id = "ghcr.io/sheason2019/ride-std-persona";
        let sk = ride_kernel::bundle::storage_key(id);
        let synced = vec![synced_module(id, &sha, cache_dir)];

        let res = get_synced(
            &paths,
            &synced,
            &format!("ride-mod://{sk}/entry.js"),
            Some("tauri://localhost"),
        );
        assert_eq!(res.status(), StatusCode::OK);
        assert!(String::from_utf8_lossy(res.body()).contains("cached"));

        let bad_res = get_synced(
            &paths,
            &synced,
            &format!("ride-mod://{sk}/../../secret.txt"),
            None,
        );
        assert_eq!(bad_res.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn mod_scheme_refuses_a_disabled_module_even_when_its_files_are_on_disk() {
        let (_home, paths) = test_paths();
        let persona_dirs = BundleDirs::new(&paths, "local/persona");
        let other_dirs = BundleDirs::new(&paths, "local/other");
        let persona_sk = ride_kernel::bundle::storage_key("local/persona");
        let other_sk = ride_kernel::bundle::storage_key("local/other");
        for (dirs, part) in [(&persona_dirs, "persona"), (&other_dirs, "other")] {
            std::fs::create_dir_all(dirs.code().join("ui")).unwrap();
            std::fs::write(
                dirs.code().join("ui/entry.js"),
                format!("export const part = '{part}';"),
            )
            .unwrap();
            let manifest = serde_json::json!({
                "id": format!("local/{part}"),
                "version": "0.2.0",
                "protocol": ride_kernel::wasm::PROTOCOL_VERSION,
                "wasm": "mod.wasm",
                "assets": "ui",
            });
            std::fs::write(dirs.code().join("module.json"), manifest.to_string()).unwrap();
        }
        let mut state = ride_kernel::bundle::BundleState::new("local/persona", "0.2.0");
        state.disabled = true;
        state.save(&persona_dirs.state()).unwrap();
        ride_kernel::bundle::BundleState::new("local/other", "0.2.0")
            .save(&other_dirs.state())
            .unwrap();

        // No synced entry: only the disk fallback could serve this, and the
        // host record says the module is off.
        let blocked = get(&paths, &format!("ride-mod://{persona_sk}/entry.js"), None);
        assert_eq!(blocked.status(), StatusCode::NOT_FOUND);
        assert!(!String::from_utf8_lossy(blocked.body()).contains("persona"));

        // Its sibling module package is untouched by the switch.
        let allowed = get(&paths, &format!("ride-mod://{other_sk}/entry.js"), None);
        assert_eq!(allowed.status(), StatusCode::OK);
        assert!(String::from_utf8_lossy(allowed.body()).contains("other"));

        // Disabling the sibling package blocks it the same way.
        let mut state = ride_kernel::bundle::BundleState::load(&other_dirs.state())
            .unwrap()
            .expect("state exists");
        state.disabled = true;
        state.save(&other_dirs.state()).unwrap();
        let blocked = get(&paths, &format!("ride-mod://{other_sk}/entry.js"), None);
        assert_eq!(blocked.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn mod_scheme_scopes_l2_html_csp_per_module_storage_key() {
        let (_home, paths) = test_paths();
        let sha_a = "a".repeat(64);
        let sha_b = "b".repeat(64);
        let dir_a = ready_cache(&paths, &sha_a);
        let dir_b = ready_cache(&paths, &sha_b);
        std::fs::write(dir_a.join("index.html"), "<html>a</html>").unwrap();
        std::fs::write(dir_b.join("index.html"), "<html>b</html>").unwrap();

        let sk_a = ride_kernel::bundle::storage_key("local/mod-a");
        let sk_b = ride_kernel::bundle::storage_key("local/mod-b");
        let synced = vec![
            synced_module("local/mod-a", &sha_a, dir_a),
            synced_module("local/mod-b", &sha_b, dir_b),
        ];

        let res_a = get_synced(
            &paths,
            &synced,
            &format!("ride-mod://{sk_a}/index.html"),
            None,
        );
        assert_eq!(res_a.status(), StatusCode::OK);
        let csp_a = header(&res_a, "content-security-policy");
        assert!(csp_a.contains("default-src 'none'"), "csp={csp_a}");
        assert!(csp_a.contains("connect-src 'none'"), "csp={csp_a}");
        assert!(
            csp_a.contains(&format!(
                "script-src ride-mod://{sk_a}/ https://ride-mod.localhost/{sk_a}/ http://ride-mod.localhost/{sk_a}/;"
            )),
            "csp={csp_a}"
        );
        assert!(!csp_a.contains(&sk_b), "csp={csp_a}");
        assert!(!csp_a.contains("script-src 'self'"), "csp={csp_a}");

        let res_b = get_synced(
            &paths,
            &synced,
            &format!("https://ride-mod.localhost/{sk_b}/index.html"),
            None,
        );
        assert_eq!(res_b.status(), StatusCode::OK);
        let csp_b = header(&res_b, "content-security-policy");
        assert!(
            csp_b.contains(&format!(
                "script-src ride-mod://{sk_b}/ https://ride-mod.localhost/{sk_b}/ http://ride-mod.localhost/{sk_b}/;"
            )),
            "csp={csp_b}"
        );
        assert!(!csp_b.contains(&sk_a), "csp={csp_b}");
    }

    #[test]
    fn mod_scheme_serves_l2_esm_wrapper_with_strict_per_module_csp() {
        let (_home, paths) = test_paths();
        let sha = "c".repeat(64);
        let cache_dir = ready_cache(&paths, &sha);
        std::fs::write(
            cache_dir.join("entry.js"),
            "export function mount() { return () => {}; }",
        )
        .unwrap();

        let id = "ghcr.io/sheason2019/ride-std-persona";
        let sk = ride_kernel::bundle::storage_key(id);
        let synced = vec![synced_module(id, &sha, cache_dir)];

        let html_res = get_synced(
            &paths,
            &synced,
            &format!("ride-mod://{sk}/__ride_l2_esm__.html"),
            Some("tauri://localhost"),
        );
        assert_eq!(html_res.status(), StatusCode::OK);
        assert_eq!(
            header(&html_res, "content-type"),
            "text/html; charset=utf-8"
        );
        let csp = header(&html_res, "content-security-policy");
        assert!(csp.contains("connect-src 'none'"), "csp={csp}");
        assert!(
            csp.contains(&format!(
                "script-src ride-mod://{sk}/ https://ride-mod.localhost/{sk}/ http://ride-mod.localhost/{sk}/;"
            )),
            "csp={csp}"
        );
        let body = String::from_utf8_lossy(html_res.body());
        assert!(body.contains("background: transparent"));
        assert!(body.contains("./__ride_l2_esm__.js"));

        let js_res = get_synced(
            &paths,
            &synced,
            &format!("ride-mod://{sk}/__ride_l2_esm__.js"),
            Some("tauri://localhost"),
        );
        assert_eq!(js_res.status(), StatusCode::OK);
        assert_eq!(
            header(&js_res, "content-type"),
            "text/javascript; charset=utf-8"
        );
        let js_body = String::from_utf8_lossy(js_res.body());
        assert!(js_body.contains("ride:init"));
        assert!(js_body.contains("ride:insets"));
        assert!(js_body.contains("subscribeInsets"));
        assert!(js_body.contains("ride:shortcut"));
        assert!(js_body.contains("isAllowedEntryUrl"));
        assert_eq!(
            header(&html_res, "cache-control"),
            "no-store, must-revalidate"
        );
        assert_eq!(
            header(&js_res, "cache-control"),
            "no-store, must-revalidate"
        );

        let entry_res = get_synced(
            &paths,
            &synced,
            &format!("ride-mod://{sk}/entry.js?v=cccc"),
            None,
        );
        assert_eq!(entry_res.status(), StatusCode::OK);
        assert_eq!(
            header(&entry_res, "cache-control"),
            "no-store, must-revalidate"
        );
    }

    #[test]
    fn mod_scheme_serves_wry_reverted_localhost_form() {
        // Wry on Android/Windows reverts http(s)://ride-mod.localhost/<storage_key>/...
        // to ride-mod://localhost/<storage_key>/... before invoking the handler.
        let (_home, paths) = test_paths();
        let dk = demo_key();

        for uri in [
            format!("ride-mod://localhost/{dk}/index.html"),
            format!("ride-mod://localhost/{dk}/assets/entry.js"),
            format!("http://ride-mod.localhost/{dk}/index.html"),
        ] {
            let res = get(&paths, &uri, Some("http://tauri.localhost"));
            assert_eq!(res.status(), StatusCode::OK, "uri={uri}");
            assert_eq!(
                header(&res, "access-control-allow-origin"),
                "http://tauri.localhost",
                "uri={uri}"
            );
        }

        let opaque_res = get(
            &paths,
            &format!("ride-mod://localhost/{dk}/assets/entry.js"),
            Some("null"),
        );
        assert_eq!(opaque_res.status(), StatusCode::OK);
        assert_eq!(header(&opaque_res, "access-control-allow-origin"), "*");

        for uri in [
            "ride-mod://localhost/".to_string(),
            "ride-mod://localhost/../secret.txt".to_string(),
            format!("ride-mod://localhost/{dk}/../../secret.txt"),
        ] {
            assert_eq!(
                get(&paths, &uri, None).status(),
                StatusCode::FORBIDDEN,
                "uri={uri}"
            );
        }
    }

    #[test]
    fn esm_wrapper_keeps_parity_with_the_sandbox_sdk() {
        // The zero-build ESM wrapper hand-ports the guest half of @ride/sdk's
        // sandbox.ts; `esm-wrapper-contract.test.ts` pins the same markers
        // from the TypeScript side so neither implementation drifts alone.
        fn assert_all(haystack: &str, markers: &[&str], label: &str) {
            for marker in markers {
                assert!(haystack.contains(marker), "{label} lost `{marker}`");
            }
        }
        let guest_markers = [
            "navigation:getState",
            "navigation:openCommandPalette",
            "ride:nav-state",
            "preferences:get",
            "preferences:setTheme",
            "preferences:setLocale",
            "ride:preferences",
            "ride:dispose",
            "chromeTop",
            "keyboardAnimating",
        ];
        // The guest delegates capability naming to requiredCapability; its
        // markers are pinned there, not in the guest body itself.
        let capability_markers = [
            "module_stream:",
            "topic:read:",
            "preferences:setTheme",
            "navigation:openCommandPalette",
        ];
        let inset_markers = ["--ride-chrome-top", "data-keyboard-animating"];
        let wrapper_markers: Vec<&str> = guest_markers
            .iter()
            .chain(capability_markers.iter())
            .chain(inset_markers.iter())
            .chain(["openCommandPalette", "defaultPrevented", "k === 'k'"].iter())
            .copied()
            .collect();
        assert_all(L2_ESM_WRAPPER_JS_BODY, &wrapper_markers, "esm wrapper");
        // Split so this test's own source does not trip the TS-side check.
        let b_shortcut = concat!("k ===", " 'b'");
        assert!(
            !L2_ESM_WRAPPER_JS_BODY.contains(b_shortcut),
            "esm wrapper shortcut set drifted from sandbox.ts"
        );

        let sdk_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/packages/sdk/src");
        let sandbox =
            std::fs::read_to_string(sdk_dir.join("sandbox.ts")).expect("sandbox.ts readable");
        // Guest surface only: host-side code earlier in the file (attach
        // channel, capability tables) must not satisfy these markers.
        let sandbox_guest = &sandbox[sandbox
            .find("export function createSandboxClientSdk")
            .expect("createSandboxClientSdk present")..];
        assert_all(sandbox_guest, &guest_markers, "sandbox.ts");
        let cap_start = sandbox
            .find("export function requiredCapability")
            .expect("requiredCapability present");
        let cap_end = sandbox[cap_start..]
            .find("export class TopicBroker")
            .map(|i| cap_start + i)
            .unwrap_or(sandbox.len());
        assert_all(
            &sandbox[cap_start..cap_end],
            &capability_markers,
            "sandbox.ts capability",
        );
        let insets =
            std::fs::read_to_string(sdk_dir.join("insets.ts")).expect("insets.ts readable");
        let insets_body = &insets[insets
            .find("export function applyRemainingInsets")
            .expect("applyRemainingInsets present")..];
        assert_all(insets_body, &inset_markers, "insets.ts");
    }

    #[test]
    fn mod_scheme_allows_dev_server_frame_ancestors_in_debug_builds() {
        let csp = build_l2_html_csp("ghcr.io_sheason2019_ride-std-chat");
        let ancestors = csp
            .split("frame-ancestors ")
            .nth(1)
            .expect("frame-ancestors present");
        if cfg!(debug_assertions) {
            assert!(ancestors.contains("http://localhost:1420"), "csp={csp}");
            assert!(ancestors.contains("http://127.0.0.1:1420"), "csp={csp}");
        } else {
            assert!(!ancestors.contains("http://localhost:1420"), "csp={csp}");
            assert!(!ancestors.contains("http://127.0.0.1:1420"), "csp={csp}");
        }
    }
}
