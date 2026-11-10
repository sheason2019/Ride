//! A ride: many agents together. Where it is, what its agents run on, and its
//! slash commands. It reloads what is read from disk: the config. Each agent
//! runs as its own [`AgentRuntime`], with its history, made on its first use
//! and kept until it is deleted.
//!
//! [`AgentRuntime`]: crate::agent_runtime::AgentRuntime

mod agents;
mod bundle;
pub(crate) mod characters;
pub mod logs;
pub(crate) mod media;
pub(crate) mod narrators;
pub(crate) mod self_state;
pub use bundle::ImportSummary;
pub use self_state::{AgentSelf, MemoryNode, PersonaState, memory_tree};
pub(crate) mod stories;

use crate::agent_runtime::{AgentRuntime, Settings};
use crate::config::RideConfig;
use crate::connectors::Connectors;
use crate::error::RideError;
use crate::store::Store;
use crate::tools::{self, Offered};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use tokio::sync::{Mutex, broadcast};

/// How many changes a watcher may fall behind before it misses some.
const CHANGES: usize = 1024;

pub struct Ride {
    pub root: PathBuf,
    pub settings: Arc<Settings>,
    /// Which agent changed: what is written about it, or what it is doing. A
    /// record joining its history is told to its own watchers only.
    pub changes: broadcast::Sender<String>,
    /// Which Story archive was published or removed.
    pub story_changes: broadcast::Sender<String>,
    /// Told each time the ride has reloaded: the models and the commands
    /// may be others now.
    pub reloads: broadcast::Sender<()>,
    /// Where the workspace's agents, Stories and their events are kept.
    pub(crate) store: Store,
    /// The tools an agent is offered.
    tools: Offered,
    /// The external connectors (inbox sources), supervised and
    /// followed from the config.
    connectors: Connectors,
    /// Where a dispatch call may run, by name: the workspace's, not an
    /// agent's.
    /// The runtime of each agent used so far. Held while one is made, so each
    /// is made once.
    runtimes: Mutex<HashMap<String, Arc<AgentRuntime>>>,
    /// One at a time per agent, held while a runtime is opened or taken out:
    /// the map above is not held across that work, so a cold open makes no
    /// other agent wait, and an agent is still made once.
    openings: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// Workspace-wide kernel orchestrator sharing a single duplex WebSocket
    /// link between the daemon and connected clients.
    orchestrator: ride_kernel::Orchestrator,
    /// This ride, weakly: what an agent's runs resolve their images through.
    me: Weak<Ride>,
}

/// Candidate paths where the standalone compiled `ride_ai.wasm` module may sit.
fn builtin_ai_wasm_bytes(root: &Path) -> Option<Vec<u8>> {
    let workspace_target = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()?
        .parent()?
        .join("target/wasm32-unknown-unknown/release/ride_ai.wasm");
    for candidate in [
        root.join("bundle/kernel/ride_ai.wasm"),
        root.join("modules/ride_ai.wasm"),
        workspace_target,
    ] {
        if let Ok(bytes) = std::fs::read(&candidate) {
            return Some(bytes);
        }
    }
    None
}

impl Ride {
    /// Opens the ride over a workspace directory and a config. `offered`
    /// makes from the ride the tools its agents are offered beside the
    /// built-in tools. Reading `config.json` is the host's job.
    pub async fn open(
        root: impl AsRef<Path>,
        config: RideConfig,
        offered: impl FnOnce(Weak<Ride>) -> Offered,
    ) -> Result<Arc<Self>, RideError> {
        let root = root.as_ref().to_path_buf();
        Self::open_at(root, config, offered).await
    }

    async fn open_at(
        root: PathBuf,
        config: RideConfig,
        offered: impl FnOnce(Weak<Ride>) -> Offered,
    ) -> Result<Arc<Self>, RideError> {
        let store = Store::new(&root);
        let sources_config = config.sources.clone();
        let endpoints = config.provider_endpoints();
        let orchestrator =
            ride_kernel::Orchestrator::new().with_module(crate::agent_runtime::HttpSseModule);
        if let Some(bytes) = builtin_ai_wasm_bytes(&root)
            && let Ok(wasm) = ride_kernel::WasmRuntime::new()
            && let Ok(ai_mod) = wasm.load_module(&bytes)
        {
            orchestrator.mount_module(Arc::new(ai_mod));
            if let Ok(frame) = ride_kernel::Frame::json("config.providers", &endpoints) {
                let _ = orchestrator.bus().publish("config.providers", frame).await;
            }
        }
        let ride = Arc::new_cyclic(|me| {
            let host = offered(me.clone());
            Self {
                settings: Arc::new(Settings::load(config)),
                changes: broadcast::channel(CHANGES).0,
                story_changes: broadcast::channel(CHANGES).0,
                reloads: broadcast::channel(1).0,
                store,
                tools: tools::offered(me.clone(), host),
                connectors: Connectors::new(root.clone(), me.clone()),
                runtimes: Mutex::new(HashMap::new()),
                openings: Mutex::new(HashMap::new()),
                orchestrator,
                root,
                me: me.clone(),
            }
        });
        ride.connectors.reconcile(sources_config);
        Ok(ride)
    }

    /// The daemon-wide [`ride_kernel::Orchestrator`] shared across the
    /// workspace and its single client WebSocket link.
    pub fn orchestrator(&self) -> &ride_kernel::Orchestrator {
        &self.orchestrator
    }

    /// Agents run on `config` from their next loop on. An agent whose model
    /// `config` no longer has is refused a loop.
    pub fn reload(&self, config: RideConfig) {
        let sources = config.sources.clone();
        if let Ok(frame) =
            ride_kernel::Frame::json("config.providers", &config.provider_endpoints())
        {
            let bus = self.orchestrator.bus();
            let _ = futures::executor::block_on(bus.publish("config.providers", frame));
        }
        self.settings.reload(config);
        self.connectors.reconcile(sources);
        let _ = self.reloads.send(());
    }
}

#[cfg(test)]
impl Ride {
    /// A ride in memory, whose agents are offered the built-in tools only.
    pub(crate) async fn bare() -> Arc<Self> {
        fn none(
            _: crate::tools::Caller,
            _: crate::agent_runtime::History,
        ) -> Vec<Box<dyn ride_agent::Tool>> {
            Vec::new()
        }
        Self::open_at(
            std::env::temp_dir().join(format!("ride-bare-{}", uuid::Uuid::new_v4())),
            Default::default(),
            |_| Arc::new(none),
        )
        .await
        .unwrap()
    }
}

#[cfg(test)]
mod wasm_ai_tests {
    use super::*;
    use futures::StreamExt;
    use futures::future::BoxFuture;
    use futures::stream::{self, BoxStream};
    use ride_kernel::{
        AuthStyle, Bus, BusModule, Capability, ContentBlock, Frame, ModelConfig, ModuleManifest,
        Prompt, PromptDelta, ProviderConfig, Role,
    };
    use serde_json::json;

    #[tokio::test]
    async fn ride_ai_wasm_component_loads_and_streams_through_kernel_bus() {
        let Some(bytes) = builtin_ai_wasm_bytes(Path::new(".")) else {
            return;
        };
        let wasm = ride_kernel::WasmRuntime::new().unwrap();
        let ai_wasm = wasm.load_module(&bytes).expect("ride_ai.wasm loads");
        assert_eq!(ai_wasm.manifest().name, "ride-ai");

        struct MockSseService;

        impl BusModule for MockSseService {
            fn manifest(&self) -> ModuleManifest {
                ModuleManifest::new("mock-sse")
                    .with_capability(Capability::service("http.sse.stream"))
            }

            fn open(
                &self,
                _bus: &Bus,
                _target: &str,
                input: Frame,
            ) -> BoxFuture<'_, Result<BoxStream<'static, Result<Frame, String>>, String>>
            {
                Box::pin(async move {
                    let req: crate::agent_runtime::HttpSseRequest = input.decode()?;
                    assert_eq!(req.url, "https://wasm.ai/v1/chat/completions");
                    let chunk = json!({
                        "choices": [{
                            "delta": { "content": "from ride_ai.wasm component!" }
                        }]
                    })
                    .to_string();
                    Ok(stream::iter([
                        Ok(Frame::new("sse", chunk.into_bytes())),
                        Ok(Frame::new("sse", b"[DONE]".to_vec())),
                    ])
                    .boxed())
                })
            }
        }

        let orchestrator = ride_kernel::Orchestrator::new()
            .with_module(ai_wasm)
            .with_module(MockSseService);
        let bus = orchestrator.bus();

        let mut endpoints = std::collections::BTreeMap::new();
        endpoints.insert(
            "wasm-provider".to_string(),
            ProviderConfig {
                api_type: ride_kernel::ApiType::OpenAiChatComplete,
                base_url: "https://wasm.ai/v1".into(),
                api_key: "k".into(),
                auth_style: AuthStyle::Bearer,
            },
        );
        bus.publish(
            "config.providers",
            Frame::json("config.providers", &endpoints).unwrap(),
        )
        .await
        .unwrap();

        let provider = bus.provider_named("ai.stream", "wasm-provider");
        let deltas: Vec<_> = provider
            .stream(
                &ModelConfig {
                    id: "m".into(),
                    max_output_tokens: 32,
                    effort: None,
                },
                "session-wasm",
                vec![Prompt::new(
                    Role::User,
                    vec![ContentBlock::Text { text: "hi".into() }],
                )],
                vec![],
            )
            .map(Result::unwrap)
            .collect()
            .await;

        assert_eq!(
            deltas,
            vec![PromptDelta::Text("from ride_ai.wasm component!".into())]
        );
    }
}
