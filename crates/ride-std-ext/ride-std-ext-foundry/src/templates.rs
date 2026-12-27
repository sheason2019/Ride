//! Zero-build JavaScript module templates running on `ride_js_runtime.wasm`.

use serde::{Deserialize, Serialize};
use serde_json::json;

pub const JS_RUNTIME_WASM: &str = "ride_js_runtime.wasm";
pub const DEFAULT_PROTOCOL: &str = "0.1.2";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateKind {
    AgentTools,
    MiniApp,
    TauriEntry,
    Service,
}

pub struct GeneratedFile {
    pub rel_path: String,
    pub content: String,
}

pub struct TemplateSpec<'a> {
    pub id: &'a str,
    pub slug: &'a str,
    pub version: &'a str,
    pub title: &'a str,
    pub template: TemplateKind,
}

pub fn generate(spec: &TemplateSpec<'_>) -> Vec<GeneratedFile> {
    match spec.template {
        TemplateKind::AgentTools => vec![manifest_agent_tools(spec), js_agent_tools(spec)],
        TemplateKind::MiniApp => vec![
            manifest_mini_app(spec),
            js_mini_app(spec),
            ui_html(spec.title),
            ui_css(),
            ui_app_js(spec.title),
        ],
        TemplateKind::TauriEntry => vec![
            manifest_tauri_entry(spec),
            js_tauri_entry(spec),
            ui_html(spec.title),
            ui_css(),
            ui_app_js(spec.title),
        ],
        TemplateKind::Service => vec![manifest_service(spec), js_service(spec)],
    }
}

fn manifest_agent_tools(spec: &TemplateSpec<'_>) -> GeneratedFile {
    let exec_addr = format!("agent/ext/tool-execute/{}", spec.id);
    let doc = json!({
        "id": spec.id,
        "version": spec.version,
        "protocol": DEFAULT_PROTOCOL,
        "wasm": JS_RUNTIME_WASM,
        "assets": "assets",
        "asyncapi": {
            "asyncapi": "3.0.0",
            "info": {
                "title": spec.title,
                "version": spec.version,
                "description": format!("JavaScript Agent tool extension: {}", spec.title)
            },
            "channels": {
                "agentExtToolCatalog": { "address": "agent/ext/tool-catalog" },
                "agentExtToolExecuteSelf": {
                    "address": exec_addr,
                    "description": format!("Execute tools provided by {}", spec.title),
                    "x-default-permissions": "approve",
                    "x-allow-list": ["ghcr.io/sheason2019/ride-std-agent"]
                }
            },
            "operations": {
                "onToolCatalog": { "action": "receive", "channel": { "$ref": "#/channels/agentExtToolCatalog" }, "x-mode": "gather", "x-locality": "local" },
                "serveToolExecuteSelf": { "action": "receive", "channel": { "$ref": "#/channels/agentExtToolExecuteSelf" }, "x-mode": "request", "x-locality": "central" }
            }
        }
    });
    json_file("module.json", doc)
}

fn manifest_mini_app(spec: &TemplateSpec<'_>) -> GeneratedFile {
    let doc = json!({
        "id": spec.id,
        "version": spec.version,
        "protocol": DEFAULT_PROTOCOL,
        "wasm": JS_RUNTIME_WASM,
        "assets": "assets",
        "asyncapi": {
            "asyncapi": "3.0.0",
            "info": {
                "title": spec.title,
                "version": spec.version,
                "description": format!("JavaScript MiniApp module: {}", spec.title)
            },
            "channels": {
                "chatExtMiniapps": { "address": "chat/ext/miniapps" }
            },
            "operations": {
                "onMiniapps": { "action": "receive", "channel": { "$ref": "#/channels/chatExtMiniapps" }, "x-mode": "gather", "x-locality": "any" }
            }
        }
    });
    json_file("module.json", doc)
}

fn manifest_tauri_entry(spec: &TemplateSpec<'_>) -> GeneratedFile {
    let doc = json!({
        "id": spec.id,
        "version": spec.version,
        "protocol": DEFAULT_PROTOCOL,
        "wasm": JS_RUNTIME_WASM,
        "assets": "assets",
        "asyncapi": {
            "asyncapi": "3.0.0",
            "info": {
                "title": spec.title,
                "version": spec.version,
                "description": format!("JavaScript Tauri entry module: {}", spec.title)
            },
            "channels": {
                "tauriExtEntries": { "address": "tauri/ext/entries" }
            },
            "operations": {
                "onEntries": { "action": "receive", "channel": { "$ref": "#/channels/tauriExtEntries" }, "x-mode": "gather", "x-locality": "any" }
            }
        }
    });
    json_file("module.json", doc)
}

fn manifest_service(spec: &TemplateSpec<'_>) -> GeneratedFile {
    let addr = format!("{}/rpc", spec.slug.to_ascii_lowercase());
    let doc = json!({
        "id": spec.id,
        "version": spec.version,
        "protocol": DEFAULT_PROTOCOL,
        "wasm": JS_RUNTIME_WASM,
        "assets": "assets",
        "asyncapi": {
            "asyncapi": "3.0.0",
            "info": {
                "title": spec.title,
                "version": spec.version,
                "description": format!("JavaScript RPC service module: {}", spec.title)
            },
            "channels": {
                "serviceRpc": {
                    "address": addr,
                    "description": format!("RPC endpoint for {}", spec.title),
                    "x-default-permissions": "approve"
                }
            },
            "operations": {
                "serveRpc": { "action": "receive", "channel": { "$ref": "#/channels/serviceRpc" }, "x-mode": "request", "x-locality": "central" }
            }
        }
    });
    json_file("module.json", doc)
}

fn json_file(rel_path: &str, val: serde_json::Value) -> GeneratedFile {
    GeneratedFile {
        rel_path: rel_path.to_string(),
        content: serde_json::to_string_pretty(&val).unwrap_or_default() + "\n",
    }
}

fn js_agent_tools(spec: &TemplateSpec<'_>) -> GeneratedFile {
    let tool_name = format!("{}_hello", spec.slug.replace('-', "_"));
    let exec_ch = format!("agent/ext/tool-execute/{}", spec.id);
    let content = format!(
        r#"const EXEC_CHANNEL = "{exec_ch}";
const TOOL_SPEC = {{
  name: "{tool_name}",
  description: "Example tool provided by {title}.",
  input_schema_json: JSON.stringify({{
    type: "object",
    properties: {{ name: {{ type: "string" }} }},
  }}),
}};

function handleExecute(d) {{
  const req = d.json();
  const args = JSON.parse(req.arguments_json || "{{}}");
  if (req.tool_name === "{tool_name}") {{
    const name = args.name || "world";
    d.replyJson({{
      content_json: JSON.stringify([{{ Text: `Hello, ${{name}} from {title}!` }}]),
      is_error: false,
    }});
  }} else {{
    d.replyJson({{
      content_json: JSON.stringify([{{ Text: `Unknown tool: ${{req.tool_name}}` }}]),
      is_error: true,
    }});
  }}
}}

export async function start(ctx) {{
  if (ctx.role !== "central") return;
  const catalogSub = await ctx.subscribe("agent/ext/tool-catalog");
  const execSub = await ctx.subscribe(EXEC_CHANNEL);
  (async () => {{
    for await (const d of catalogSub) d.replyJson({{ specs: [TOOL_SPEC] }});
  }})();
  (async () => {{
    for await (const d of execSub) handleExecute(d);
  }})();
}}
"#,
        title = spec.title
    );
    GeneratedFile {
        rel_path: "assets/main.js".into(),
        content,
    }
}

fn sqlite_items_http_block() -> &'static str {
    r#"  const db = ride.sqlite.open("app.db");
  db.executeBatch("CREATE TABLE IF NOT EXISTS items (id INTEGER PRIMARY KEY AUTOINCREMENT, text TEXT NOT NULL)");

  ride.http.onRequest(async (req) => {
    if (req.path === "/api/items" && req.method === "GET") {
      const res = db.execute("SELECT id, text FROM items ORDER BY id DESC");
      return ride.http.json({ items: res.rows.map(([id, text]) => ({ id, text })) });
    }
    if (req.path === "/api/items" && req.method === "POST") {
      const body = req.json();
      const text = String(body.text || "").trim();
      if (!text) return ride.http.json({ error: "text is required" }, 400);
      db.execute("INSERT INTO items (text) VALUES (?)", [text]);
      return ride.http.json({ ok: true }, 201);
    }
    return null;
  });"#
}

fn js_mini_app(spec: &TemplateSpec<'_>) -> GeneratedFile {
    let http_block = sqlite_items_http_block();
    let content = format!(
        r#"export async function start(ctx) {{
  if (ctx.role !== "central") return;
{http_block}

  const descriptor = {{
    miniapps: [{{ id: "{slug}", title: "{title}", path: "/", order: 50 }}],
  }};
  const sub = await ctx.subscribe("chat/ext/miniapps");
  (async () => {{
    for await (const d of sub) {{
      d.replyJson(descriptor);
    }}
  }})();
}}
"#,
        slug = spec.slug,
        title = spec.title
    );
    GeneratedFile {
        rel_path: "assets/main.js".into(),
        content,
    }
}

fn js_tauri_entry(spec: &TemplateSpec<'_>) -> GeneratedFile {
    let http_block = sqlite_items_http_block();
    let content = format!(
        r#"export async function start(ctx) {{
  if (ctx.role !== "central") return;
{http_block}

  const entry = {{ title: "{title}", order: 50 }};
  const sub = await ctx.subscribe("tauri/ext/entries");
  (async () => {{
    for await (const d of sub) {{
      d.replyJson(entry);
    }}
  }})();
}}
"#,
        title = spec.title
    );
    GeneratedFile {
        rel_path: "assets/main.js".into(),
        content,
    }
}

fn js_service(spec: &TemplateSpec<'_>) -> GeneratedFile {
    let addr = format!("{}/rpc", spec.slug.to_ascii_lowercase());
    let content = format!(
        r#"export async function start(ctx) {{
  if (ctx.role !== "central") return;
  const sub = await ctx.subscribe("{addr}");
  (async () => {{
    for await (const d of sub) {{
      d.replyJson({{ ok: true, echo: d.text() }});
    }}
  }})();
}}
"#
    );
    GeneratedFile {
        rel_path: "assets/main.js".into(),
        content,
    }
}

fn ui_html(title: &str) -> GeneratedFile {
    GeneratedFile {
        rel_path: "assets/ui/index.html".into(),
        content: format!(
            "<!doctype html>\n<html lang=\"en\">\n  <head>\n    <meta charset=\"utf-8\" />\n    <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\" />\n    <title>{title}</title>\n    <link rel=\"stylesheet\" href=\"./styles.css\" />\n  </head>\n  <body>\n    <main id=\"app\"></main>\n    <script type=\"module\" src=\"./app.js\"></script>\n  </body>\n</html>\n"
        ),
    }
}

fn ui_css() -> GeneratedFile {
    GeneratedFile {
        rel_path: "assets/ui/styles.css".into(),
        content: "body { font-family: system-ui, sans-serif; margin: 0; padding: 16px; }\n".into(),
    }
}

fn ui_app_js(title: &str) -> GeneratedFile {
    GeneratedFile {
        rel_path: "assets/ui/app.js".into(),
        content: format!(
            "const app = document.getElementById('app');\nasync function render() {{\n  const h1 = document.createElement('h1');\n  h1.textContent = '{title}';\n  app.replaceChildren(h1);\n  try {{\n    const res = await fetch('./api/items');\n    if (!res.ok) return;\n    const data = await res.json();\n    const list = document.createElement('ul');\n    for (const item of data.items || []) {{\n      const li = document.createElement('li');\n      li.textContent = item.text;\n      list.appendChild(li);\n    }}\n    app.appendChild(list);\n  }} catch {{}}\n}}\nrender();\n"
        ),
    }
}
