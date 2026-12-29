const COPY = {
  en: {
    back: "← Back",
    title: "Counter",
    desc: "Shared counter backed by Central WASM HTTP handler.",
    reset: "Reset",
    loadFailed: "Failed to load counter",
    updateFailed: "Failed to update counter",
  },
  zh: {
    back: "← 返回",
    title: "计数器",
    desc: "由 Central WASM HTTP Handler 托管的共享计数器示例。",
    reset: "重置",
    loadFailed: "加载计数器失败",
    updateFailed: "更新计数器失败",
  },
};

const valueEl = document.getElementById("counter-value");
const decBtn = document.getElementById("dec-btn");
const incBtn = document.getElementById("inc-btn");
const resetBtn = document.getElementById("reset-btn");
const backBtn = document.getElementById("back-btn");
const topbarTitleEl = document.getElementById("topbar-title");
const cardTitleEl = document.getElementById("card-title");
const cardDescEl = document.getElementById("card-desc");
const errorEl = document.getElementById("error-msg");

let lang = (navigator.language || "en").toLowerCase().startsWith("zh") ? "zh" : "en";
let count = null;
let busy = false;
let hostOrigin = null;
let nextRpcId = 1;

function applyTheme(mode) {
  const dark =
    mode === "dark" ||
    (mode !== "light" && window.matchMedia?.("(prefers-color-scheme: dark)")?.matches);
  document.documentElement.setAttribute("data-theme", dark ? "dark" : "light");
}

function applyLocale(rawLocale) {
  lang = String(rawLocale || "").toLowerCase().startsWith("zh") ? "zh" : "en";
  const t = COPY[lang];
  document.documentElement.lang = lang;
  document.title = t.title;
  backBtn.textContent = t.back;
  topbarTitleEl.textContent = t.title;
  cardTitleEl.textContent = t.title;
  cardDescEl.textContent = t.desc;
  resetBtn.textContent = t.reset;
}

function applyInsets(insets, windowChromeTop) {
  const top = Number(insets?.top ?? 0);
  const chromeTop = Number(windowChromeTop ?? 0);
  document.documentElement.style.setProperty("--inset-top", `${Number.isFinite(top) ? top : 0}px`);
  document.documentElement.style.setProperty(
    "--chrome-top",
    `${Number.isFinite(chromeTop) ? chromeTop : 0}px`,
  );
}

function renderState() {
  valueEl.textContent = count === null ? "…" : String(count);
  decBtn.disabled = busy || count === null;
  incBtn.disabled = busy || count === null;
  resetBtn.disabled = busy || count === null || count === 0;
}

function showError(prefix, err) {
  const detail = err instanceof Error ? err.message : String(err);
  errorEl.textContent = `${prefix}: ${detail}`;
  errorEl.hidden = false;
}

function clearError() {
  errorEl.textContent = "";
  errorEl.hidden = true;
}

async function readCounterJson(resp) {
  const text = await resp.text();
  let parsed = null;
  if (text) {
    try {
      parsed = JSON.parse(text);
    } catch {
      if (!resp.ok) throw new Error(text || `HTTP ${resp.status}`);
      throw new Error("Invalid counter response");
    }
  }
  if (!resp.ok) {
    throw new Error(parsed?.error || text || `HTTP ${resp.status}`);
  }
  if (!parsed || typeof parsed.count !== "number") {
    throw new Error("Invalid counter response");
  }
  return parsed.count;
}

async function loadCount() {
  try {
    const resp = await fetch("./api/counter", { method: "GET" });
    count = await readCounterJson(resp);
    clearError();
  } catch (err) {
    showError(COPY[lang].loadFailed, err);
  } finally {
    renderState();
  }
}

async function runOp(op) {
  busy = true;
  renderState();
  try {
    const resp = await fetch("./api/counter", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ op }),
    });
    count = await readCounterJson(resp);
    clearError();
  } catch (err) {
    showError(COPY[lang].updateFailed, err);
  } finally {
    busy = false;
    renderState();
  }
}

decBtn.addEventListener("click", () => void runOp("decrement"));
incBtn.addEventListener("click", () => void runOp("increment"));
resetBtn.addEventListener("click", () => void runOp("reset"));

if (window.parent && window.parent !== window) {
  backBtn.hidden = false;
  backBtn.addEventListener("click", () => {
    if (!hostOrigin) return;
    window.parent.postMessage(
      { type: "ride:rpc", id: nextRpcId++, kind: "navigation:goBack" },
      hostOrigin,
    );
  });

  window.addEventListener("message", (event) => {
    if (event.source !== window.parent) return;
    const msg = event.data;
    if (!msg || typeof msg !== "object" || typeof msg.type !== "string") return;
    if (msg.type === "ride:env") {
      if (typeof event.origin === "string" && event.origin && event.origin !== "null") {
        hostOrigin = event.origin;
      }
      applyTheme(msg.theme?.mode);
      if (msg.locale) applyLocale(msg.locale);
      applyInsets(msg.insets, msg.windowChromeTop);
    } else if (msg.type === "ride:theme") {
      applyTheme(msg.theme?.mode);
    } else if (msg.type === "ride:locale") {
      applyLocale(msg.locale);
    } else if (msg.type === "ride:insets") {
      applyInsets(msg.insets, msg.windowChromeTop);
    }
  });

  window.parent.postMessage({ type: "ride:ready" }, "*");
}

applyTheme();
applyLocale(lang);
renderState();
void loadCount();
