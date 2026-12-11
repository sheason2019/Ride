// Zero-build guest for the L2 sandbox port protocol. The host sends one
// `ride:init` message carrying a MessagePort; requests are
// { id, kind, payload } and replies are { id, ok, result | error }.
// This is the same wire @ride/sdk's createSandboxClientSdk() speaks
// (kinds: storage:get, storage:set, ui:toast, module:rpc, ext:http, …);
// when you adopt a Vite/React build, delete this shim and use the SDK.
//
// This file must stay external: the L2 CSP's script-src has no
// 'unsafe-inline', so an inline <script> block in index.html is blocked.
const status = document.getElementById("status");
const save = document.getElementById("save");
let port = null;
let nextId = 1;
const pending = new Map();

function call(kind, payload) {
  return new Promise((resolve, reject) => {
    const id = nextId++;
    pending.set(id, { resolve, reject });
    port.postMessage({ id, kind, payload });
  });
}

window.addEventListener("message", async (event) => {
  const data = event.data;
  if (!data || data.type !== "ride:init" || !event.ports?.length) return;
  port = event.ports[0];
  port.addEventListener("message", (message) => {
    const reply = message.data;
    const waiter = pending.get(reply?.id);
    if (!waiter) return;
    pending.delete(reply.id);
    if (reply.ok) waiter.resolve(reply.result);
    else waiter.reject(new Error(reply.error ?? "host call failed"));
  });
  port.start();
  status.textContent = `Connected as ${data.bundle}/${data.module}`;
  save.disabled = false;
});

save.addEventListener("click", () => {
  if (!port) return;
  void call("storage:set", { key: "greeting", value: "hello from iframe-ui" })
    .then(() => call("ui:toast", { message: "saved to module storage" }))
    .catch((err) => { status.textContent = String(err); });
});
