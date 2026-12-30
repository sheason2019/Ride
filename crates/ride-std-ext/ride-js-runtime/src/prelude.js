const encoder = {
  encode(str) {
    const s = String(str ?? "");
    const out = [];
    for (let i = 0; i < s.length; i++) {
      let c = s.charCodeAt(i);
      if (c < 0x80) out.push(c);
      else if (c < 0x800) out.push(0xc0 | (c >> 6), 0x80 | (c & 0x3f));
      else if (c >= 0xd800 && c <= 0xdbff && i + 1 < s.length) {
        const c2 = s.charCodeAt(++i);
        const cp = 0x10000 + (((c & 0x3ff) << 10) | (c2 & 0x3ff));
        out.push(0xf0 | (cp >> 18), 0x80 | ((cp >> 12) & 0x3f), 0x80 | ((cp >> 6) & 0x3f), 0x80 | (cp & 0x3f));
      } else out.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 0x3f), 0x80 | (c & 0x3f));
    }
    return new Uint8Array(out);
  },
};

const decoder = {
  decode(bytes) {
    if (!bytes) return "";
    const u8 = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    let out = "";
    for (let i = 0; i < u8.length; ) {
      const b0 = u8[i++];
      if (b0 < 0x80) out += String.fromCharCode(b0);
      else if (b0 < 0xe0) out += String.fromCharCode(((b0 & 0x1f) << 6) | (u8[i++] & 0x3f));
      else if (b0 < 0xf0) out += String.fromCharCode(((b0 & 0x0f) << 12) | ((u8[i++] & 0x3f) << 6) | (u8[i++] & 0x3f));
      else {
        const cp = (((b0 & 0x07) << 18) | ((u8[i++] & 0x3f) << 12) | ((u8[i++] & 0x3f) << 6) | (u8[i++] & 0x3f)) - 0x10000;
        out += String.fromCharCode(0xd800 + (cp >> 10), 0xdc00 + (cp & 0x3ff));
      }
    }
    return out;
  },
};

function decodeQueryPart(raw) {
  const s = String(raw ?? "").replace(/\+/g, " ");
  try { return decodeURIComponent(s); } catch { return s; }
}

class URLSearchParams {
  #pairs = [];
  constructor(init = "") {
    if (init instanceof URLSearchParams) {
      this.#pairs = init.#pairs.map(([k, v]) => [k, v]);
    } else if (typeof init === "string") {
      const qs = init.startsWith("?") ? init.slice(1) : init;
      if (qs) {
        for (const part of qs.split("&")) {
          if (!part) continue;
          const eq = part.indexOf("=");
          const k = eq < 0 ? part : part.slice(0, eq);
          const v = eq < 0 ? "" : part.slice(eq + 1);
          this.#pairs.push([decodeQueryPart(k), decodeQueryPart(v)]);
        }
      }
    } else if (Array.isArray(init)) {
      for (const pair of init) this.#pairs.push([String(pair[0]), String(pair[1])]);
    } else if (init && typeof init === "object") {
      if (typeof init[Symbol.iterator] === "function") {
        for (const pair of init) this.#pairs.push([String(pair[0]), String(pair[1])]);
      } else {
        for (const [k, v] of Object.entries(init)) this.#pairs.push([String(k), String(v)]);
      }
    }
  }
  get(name) { const k = String(name); const hit = this.#pairs.find(([p]) => p === k); return hit ? hit[1] : null; }
  getAll(name) { const k = String(name); return this.#pairs.filter(([p]) => p === k).map(([, v]) => v); }
  has(name) { const k = String(name); return this.#pairs.some(([p]) => p === k); }
  set(name, value) {
    const k = String(name);
    const v = String(value);
    const idx = this.#pairs.findIndex(([p]) => p === k);
    if (idx < 0) { this.#pairs.push([k, v]); return; }
    this.#pairs[idx] = [k, v];
    this.#pairs = this.#pairs.filter(([p], i) => i === idx || p !== k);
  }
  append(name, value) { this.#pairs.push([String(name), String(value)]); }
  delete(name) { const k = String(name); this.#pairs = this.#pairs.filter(([p]) => p !== k); }
  entries() { return this.#pairs.map(([k, v]) => [k, v])[Symbol.iterator](); }
  keys() { return this.#pairs.map(([k]) => k)[Symbol.iterator](); }
  values() { return this.#pairs.map(([, v]) => v)[Symbol.iterator](); }
  forEach(cb, thisArg) { for (const [k, v] of this.#pairs) cb.call(thisArg, v, k, this); }
  [Symbol.iterator]() { return this.entries(); }
  toString() {
    return this.#pairs
      .map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(v)}`)
      .join("&");
  }
}

globalThis.URLSearchParams = URLSearchParams;

globalThis.TextEncoder = function TextEncoder() { return encoder; };
globalThis.TextDecoder = function TextDecoder() { return decoder; };

globalThis.console = {
  log: (...a) => globalThis.__ride_tui_log?.("info", a.map(String).join(" ")),
  info: (...a) => globalThis.__ride_tui_log?.("info", a.map(String).join(" ")),
  warn: (...a) => globalThis.__ride_tui_log?.("warn", a.map(String).join(" ")),
  error: (...a) => globalThis.__ride_tui_log?.("error", a.map(String).join(" ")),
  debug: (...a) => globalThis.__ride_tui_log?.("debug", a.map(String).join(" ")),
};

function toBytes(v) {
  if (v == null) return new Uint8Array(0);
  if (v instanceof Uint8Array) return v;
  if (v instanceof ArrayBuffer) return new Uint8Array(v);
  if (typeof v === "string") return encoder.encode(v);
  return encoder.encode(JSON.stringify(v));
}

function unwrap([ok, val]) {
  if (!ok) throw new Error(val || "ride host error");
  return val ? JSON.parse(val) : null;
}

const activeTimers = new Map();
let nextTimerId = 1;
globalThis.setTimeout = (fn, ms = 0, ...args) => {
  const id = nextTimerId++;
  activeTimers.set(id, true);
  __ride_clock_sleep_ms(Math.max(0, Number(ms) || 0)).then(() => {
    if (activeTimers.delete(id)) {
      try { Promise.resolve(fn(...args)).catch((e) => console.error("[timer]", e?.stack || e)); }
      catch (e) { console.error("[timer]", e?.stack || e); }
    }
  });
  return id;
};
globalThis.clearTimeout = (id) => activeTimers.delete(id);
globalThis.setInterval = (fn, ms = 0, ...args) => {
  const id = nextTimerId++;
  activeTimers.set(id, true);
  const loop = async () => {
    while (activeTimers.get(id)) {
      await __ride_clock_sleep_ms(Math.max(1, Number(ms) || 1));
      if (activeTimers.get(id)) {
        try { Promise.resolve(fn(...args)).catch((e) => console.error("[timer]", e?.stack || e)); }
        catch (e) { console.error("[timer]", e?.stack || e); }
      }
    }
  };
  loop();
  return id;
};
globalThis.clearInterval = (id) => activeTimers.delete(id);
globalThis.__ride_has_active_timers = () => activeTimers.size > 0;

function wrapDelivery(meta, payload) {
  const handle = meta.handle;
  return {
    meta: { channel: meta.channel, caller: meta.caller, peer: meta.peer, callChain: meta.callChain },
    traceId: meta.traceId,
    payload,
    text: () => decoder.decode(payload),
    json: () => JSON.parse(decoder.decode(payload)),
    reply: (data) => __ride_delivery_reply(handle, toBytes(data)),
    replyJson: (obj) => __ride_delivery_reply(handle, encoder.encode(JSON.stringify(obj))),
    replyChunk: (data) => unwrap(__ride_delivery_reply_chunk(handle, toBytes(data))),
    fail: (reason) => __ride_delivery_fail(handle, String(reason ?? "error")),
    close: () => __ride_close_handle(handle),
  };
}

async function* deliveryIter(subId) {
  try {
    while (true) {
      const [done, metaJson, payload] = await __ride_sub_next_delivery(subId);
      if (done) break;
      yield wrapDelivery(JSON.parse(metaJson), payload);
    }
  } finally {
    __ride_close_handle(subId);
  }
}

let userHttpHandler = null;
globalThis.__ride_dispatch_http = async (metaJson, bodyBytes) => {
  if (!userHttpHandler) return null;
  const meta = JSON.parse(metaJson);
  const searchParams = new URLSearchParams(meta.query || "");
  const queryParams = Object.fromEntries(searchParams);
  const req = {
    method: meta.method,
    url: meta.query ? `${meta.path}?${meta.query}` : meta.path,
    path: meta.path,
    query: meta.query || "",
    queryParams,
    searchParams,
    headers: meta.headers,
    body: bodyBytes,
    text: () => decoder.decode(bodyBytes),
    json: () => JSON.parse(decoder.decode(bodyBytes)),
  };
  const res = await userHttpHandler(req);
  if (res == null) return null;
  const status = res.status ?? 200;
  const headers = res.headers ?? {};
  const body = toBytes(res.body ?? "");
  return [JSON.stringify({ status, headers }), body];
};

globalThis.fetch = async (url, init = {}) => {
  const metaJson = JSON.stringify({
    url: String(url),
    method: init.method ?? "GET",
    headers: init.headers ?? {},
  });
  const [ok, respMetaJson, bytes, err] = await __ride_http_fetch(metaJson, toBytes(init.body));
  if (!ok) throw new Error(err || "fetch failed");
  const respMeta = JSON.parse(respMetaJson);
  return {
    ok: respMeta.status >= 200 && respMeta.status < 300,
    status: respMeta.status,
    headers: respMeta.headers,
    arrayBuffer: async () => bytes.buffer,
    bytes: async () => bytes,
    text: async () => decoder.decode(bytes),
    json: async () => JSON.parse(decoder.decode(bytes)),
  };
};

globalThis.__ride_make_ctx = () => {
  const info = JSON.parse(__ride_ctx_info());
  return {
    ...info,
    hasExtension: (name) => Array.isArray(info.extensions) && info.extensions.includes(name),
    subscribe: (ch) => globalThis.ride.bus.subscribe(ch),
    ready: () => __ride_ctx_ready(),
  };
};

globalThis.ride = {
  sleep: (ms) => __ride_clock_sleep_ms(Math.max(0, Number(ms) || 0)),
  bus: {
    async request(channel, payload, opts = {}) {
      const [ok, bytes, err] = await __ride_bus_request(channel, toBytes(payload), JSON.stringify(opts));
      if (!ok) throw new Error(err || "bus request failed");
      return bytes;
    },
    async requestJson(channel, payload, opts = {}) {
      return JSON.parse(decoder.decode(await this.request(channel, payload, opts)));
    },
    async requestStream(channel, payload, opts = {}) {
      const id = unwrap(await __ride_bus_request_stream(channel, toBytes(payload), JSON.stringify(opts)));
      return (async function* () {
        try {
          while (true) {
            const [ok, done, bytes, err] = await __ride_chunk_stream_next(id);
            if (!ok) throw new Error(err || "stream error");
            if (done) break;
            yield bytes;
          }
        } finally {
          __ride_close_handle(id);
        }
      })();
    },
    async gather(channel, payload, opts = {}) {
      return unwrap(await __ride_bus_gather(channel, toBytes(payload), JSON.stringify(opts)));
    },
    async publish(channel, payload, opts = {}) {
      unwrap(await __ride_bus_publish(channel, toBytes(payload), JSON.stringify(opts)));
    },
    async subscribe(channel) {
      const id = unwrap(await __ride_bus_subscribe(channel));
      return deliveryIter(id);
    },
    async declareLiveliness(channel) {
      const id = unwrap(await __ride_bus_declare_liveliness(channel));
      return { close: () => __ride_close_handle(id) };
    },
    async subscribeLiveliness(pattern, history = true) {
      const id = unwrap(await __ride_bus_subscribe_liveliness(pattern, Boolean(history)));
      return (async function* () {
        try {
          while (true) {
            const raw = await __ride_liveliness_next(id);
            if (!raw) break;
            yield JSON.parse(raw);
          }
        } finally {
          __ride_close_handle(id);
        }
      })();
    },
  },
  http: {
    onRequest(fn) {
      userHttpHandler = fn;
      __ride_http_mark_handler(typeof fn === "function");
    },
    json(data, status = 200, headers = {}) {
      return {
        status,
        headers: { "content-type": "application/json; charset=utf-8", ...headers },
        body: encoder.encode(JSON.stringify(data)),
      };
    },
    text(text, status = 200, contentType = "text/plain; charset=utf-8") {
      return { status, headers: { "content-type": contentType }, body: encoder.encode(text) };
    },
  },
  sqlite: {
    open(path) {
      const id = unwrap(__ride_sqlite_open(path));
      return {
        execute: (sql, params = []) => unwrap(__ride_sqlite_exec(id, sql, JSON.stringify(params))),
        executeBatch: (sql) => unwrap(__ride_sqlite_exec_batch(id, sql)),
        transaction: (stmts) => unwrap(__ride_sqlite_transaction(id, JSON.stringify(stmts))),
        backupTo: (dest) => unwrap(__ride_sqlite_backup_to(id, dest)),
        close: () => __ride_close_handle(id),
      };
    },
  },
  fs: {
    read: (p) => { const [ok, b, e] = __ride_fs_read(p); if (!ok) throw new Error(e); return b; },
    readText: (p) => decoder.decode(globalThis.ride.fs.read(p)),
    write: (p, data) => unwrap(__ride_fs_write(p, toBytes(data))),
    exists: (p) => __ride_fs_exists(p),
    stat: (p) => unwrap(__ride_fs_stat(p)),
    readDir: (p) => unwrap(__ride_fs_read_dir(p)),
    mkdir: (p) => unwrap(__ride_fs_mkdir(p)),
    remove: (p) => unwrap(__ride_fs_remove(p)),
    rename: (from, to) => unwrap(__ride_fs_rename(from, to)),
  },
  sys: {
    info: () => JSON.parse(__ride_sys_info()),
    hostFsPath: (p) => __ride_sys_host_fs_path(p),
    unmapHostPath: (p) => __ride_sys_unmap_host_path(p),
  },
  permissions: {
    async check(permission) {
      return globalThis.ride.bus.requestJson(
        "kernel/permissions/ensure",
        { permission: String(permission), mode: "check" },
        { node: "local" },
      );
    },
    async ensure(permission, opts = {}) {
      return globalThis.ride.bus.requestJson(
        "kernel/permissions/ensure",
        {
          permission: String(permission),
          mode: opts.mode === "check" ? "check" : "ensure",
          ...(opts.detail != null ? { detail: String(opts.detail) } : {}),
          ...(opts.guide ? { guide: true } : {}),
        },
        { node: "local" },
      );
    },
  },
  process: {
    async spawn(req, withStdin = false) {
      const { eventsId, stdinId } = unwrap(await __ride_process_spawn(JSON.stringify(req), Boolean(withStdin)));
      return {
        events: (async function* () {
          try {
            while (true) {
              const raw = await __ride_process_next_event(eventsId);
              if (!raw) break;
              yield JSON.parse(raw);
            }
          } finally {
            __ride_close_handle(eventsId);
          }
        })(),
        writeStdin: stdinId != null ? (line) => __ride_process_write_stdin(stdinId, String(line)) : null,
        closeStdin: stdinId != null ? () => __ride_close_handle(stdinId) : null,
        kill: () => __ride_close_handle(eventsId),
      };
    },
  },
  ratatui: {
    registerCommand: (spec) => unwrap(__ride_tui_register_command(JSON.stringify(spec))),
    async registerRoute(spec) {
      const streamId = unwrap(await __ride_tui_register_route(JSON.stringify(spec)));
      return (async function* () {
        try {
          while (true) {
            const surfaceId = await __ride_tui_next_surface(streamId);
            if (!surfaceId) break;
            yield wrapSurface(surfaceId);
          }
        } finally {
          __ride_close_handle(streamId);
        }
      })();
    },
    log: (level, msg) => __ride_tui_log(level, String(msg)),
    clipboardWrite: (text) => unwrap(__ride_tui_clipboard_write(String(text))),
    clipboardReadText: () => unwrap(__ride_tui_clipboard_read_text()),
  },
};

function wrapNode(id) {
  return {
    id,
    setStyle: (s) => __ride_tui_node_op(id, "set_style", JSON.stringify(s ?? {})),
    setText: (content, wrap = "wrap", align = "left") => __ride_tui_node_op(id, "set_text", JSON.stringify({ content, wrap, align })),
    setMarkdown: (content, streaming = false, dimmed = false) => __ride_tui_node_op(id, "set_markdown", JSON.stringify({ content, streaming, dimmed })),
    appendMarkdown: (delta) => __ride_tui_node_op(id, "append_markdown", JSON.stringify({ delta })),
    setInput: (props) => __ride_tui_node_op(id, "set_input", JSON.stringify(props ?? {})),
    setInputValue: (value) => __ride_tui_node_op(id, "set_input_value", JSON.stringify({ value })),
    getInputValue: () => unwrap(__ride_tui_node_op(id, "get_input_value", "{}")),
    setList: (items, selected = null, emptyText = null) => __ride_tui_node_op(id, "set_list", JSON.stringify({ items, selected, emptyText })),
    setScrollOffset: (x, y) => __ride_tui_node_op(id, "set_scroll_offset", JSON.stringify({ x, y })),
    setSpinner: (label = null, tone = "default") => __ride_tui_node_op(id, "set_spinner", JSON.stringify({ label, tone })),
    setDivider: (label = null, vertical = false) => __ride_tui_node_op(id, "set_divider", JSON.stringify({ label, vertical })),
    appendChild: (child) => __ride_tui_node_op(id, "append_child", JSON.stringify({ childId: child.id })),
    insertBefore: (child, ref) => __ride_tui_node_op(id, "insert_before", JSON.stringify({ childId: child.id, refId: ref.id })),
    removeChild: (child) => __ride_tui_node_op(id, "remove_child", JSON.stringify({ childId: child.id })),
    clearChildren: () => __ride_tui_node_op(id, "clear_children", "{}"),
    close: () => __ride_close_handle(id),
  };
}

function wrapSurface(id) {
  return {
    id,
    createNode: (kind, props = {}, style = {}) => wrapNode(unwrap(__ride_tui_create_node(id, kind, JSON.stringify(props), JSON.stringify(style)))),
    setRoot: (node) => __ride_tui_surface_op(id, "set_root", JSON.stringify({ nodeId: node.id })),
    clearRoot: () => __ride_tui_surface_op(id, "clear_root", "{}"),
    focus: (node) => __ride_tui_surface_op(id, "focus", JSON.stringify({ nodeId: node.id })),
    blur: () => __ride_tui_surface_op(id, "blur", "{}"),
    commit: () => __ride_tui_surface_op(id, "commit", "{}"),
    ack: (handled) => __ride_tui_surface_op(id, "ack", JSON.stringify({ handled: Boolean(handled) })),
    navigate: (routePath, paramsJson = null) => unwrap(__ride_tui_surface_op(id, "navigate", JSON.stringify({ routePath, paramsJson }))),
    openModal: (routePath, paramsJson = null) => unwrap(__ride_tui_surface_op(id, "open_modal", JSON.stringify({ routePath, paramsJson }))),
    closeModal: () => unwrap(__ride_tui_surface_op(id, "close_modal", "{}")),
    goBack: () => unwrap(__ride_tui_surface_op(id, "go_back", "{}")),
    toast: (level, msg) => __ride_tui_surface_op(id, "toast", JSON.stringify({ level, msg })),
    requestHostAction: (action) => unwrap(__ride_tui_surface_op(id, "request_host_action", JSON.stringify({ action }))),
    async events() {
      const evId = unwrap(await __ride_tui_surface_events(id));
      return (async function* () {
        try {
          while (true) {
            const raw = await __ride_tui_next_event(evId);
            if (!raw) break;
            yield JSON.parse(raw);
          }
        } finally {
          __ride_close_handle(evId);
        }
      })();
    },
    close: () => __ride_close_handle(id),
  };
}
