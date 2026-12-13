#![allow(
    dead_code,
    reason = "helpers are shared across multiple integration test binaries"
)]

//! Lightweight test harness over `ride_client::Client` driving `ride-std-client`
//! via `kernel::module_rpc` and `ride-std::client::stream`.

use std::fmt;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine;
use ride_client::{Client, ConnectionState, ModuleAddress, ScopedStreamEvent};
use ride_kernel::KernelError;
use ride_kernel::host::RidePaths;
use ride_kernel::wasm::wasm_executor;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

#[allow(
    dead_code,
    reason = "only daemon-booting integration tests seed ride-std"
)]
pub fn seed_engine(home: &Path) {
    if home.join("bundles/ride-std/state.json").is_file() {
        return;
    }
    let target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .and_then(Path::parent)
                .expect("workspace root")
                .join("target")
        });
    ride_kernel::bundle::seed_bundle_from_dir(
        &RidePaths::new(home),
        &target_dir.join("wasm32-wasip2/release"),
    )
    .expect("seed staged ride-std bundle into test home");
}

pub type DaemonClient = StdClient;

fn std_client_addr() -> ModuleAddress {
    ModuleAddress::new("ride-std", "ride-std-client")
}

fn run_sync<F, T>(future: F) -> T
where
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let handle = wasm_executor().spawn(future);
    futures::executor::block_on(tokio::task::coop::unconstrained(async move {
        handle.await.expect("spawned helper task completes")
    }))
}

pub mod view {
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub enum AgentState {
        Idle,
        Answering,
        Compacting,
        Interrupted,
        Failed(String),
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct AgentView {
        pub id: String,
        pub name: String,
        #[serde(default)]
        pub model: Option<String>,
        #[serde(default)]
        pub effort: Option<String>,
        #[serde(default)]
        pub parent_id: Option<String>,
        pub state: AgentState,
        #[serde(default)]
        pub state_label: String,
    }

    impl AgentView {
        pub fn is_busy(&self) -> bool {
            matches!(self.state, AgentState::Answering | AgentState::Compacting)
        }

        pub fn state_label(&self) -> &str {
            &self.state_label
        }

        pub fn interrupted(&self) -> bool {
            matches!(self.state, AgentState::Interrupted)
        }

        pub fn failed(&self) -> Option<&str> {
            match &self.state {
                AgentState::Failed(message) => Some(message),
                _ => None,
            }
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct MessageDraft {
        #[serde(default)]
        pub text: String,
        #[serde(default)]
        pub display_text: Option<String>,
        #[serde(default)]
        pub media: Vec<String>,
    }

    impl MessageDraft {
        pub fn draft_text(&self) -> String {
            if let Some(display) = &self.display_text {
                return display.clone();
            }
            let mut lines: Vec<&str> = Vec::new();
            if !self.text.trim().is_empty() {
                lines.push(&self.text);
            }
            lines.extend(std::iter::repeat_n("[image]", self.media.len()));
            lines.join("\n")
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub enum PromptRole {
        User,
        Assistant,
        Report,
        Compaction,
        Notice,
        Other,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub enum PromptStatus {
        Streaming,
        Complete,
        Interrupted,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct ContentPart {
        pub text: String,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub enum NoticePart {
        Interrupted,
        Failed(String),
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub enum ChatPart {
        Content(ContentPart),
        Thinking(serde_json::Value),
        Tool(serde_json::Value),
        Video(serde_json::Value),
        File(serde_json::Value),
        Notice(NoticePart),
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct PromptView {
        pub id: String,
        pub role: PromptRole,
        pub status: PromptStatus,
        #[serde(default)]
        pub parts: Vec<ChatPart>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct RowsMove {
        pub listing: Option<u64>,
        pub changed: Vec<u64>,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConversationMove {
    Whole,
    Rows(view::RowsMove),
    Live,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationSnapshot {
    pub agent_id: String,
    pub row_count: u64,
    pub inbox: Vec<view::MessageDraft>,
    pub state_label: Option<String>,
    pub is_busy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    pub status: u16,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalError {
    pub code: String,
    pub message: String,
    pub status: Option<u16>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientError {
    Unauthorized(String),
    Transport(String),
    Api(ApiError),
    Stream(String),
    Credential(String),
    InvalidUrl(String),
    InvalidRequest(String),
    AgentBusy(String),
    UnknownAgent(String),
    UnknownAsset(String),
    AgentNameTaken(String),
    UnknownModel(String),
    NoModel(String),
    UnknownRecord(String),
    UnknownCommand(String),
    Usage(String),
    Closed(String),
    Uninitialized(String),
    Other(ExternalError),
}

impl ClientError {
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Unauthorized(_) => Some(401),
            Self::Api(err) => Some(err.status),
            Self::InvalidRequest(_)
            | Self::AgentNameTaken(_)
            | Self::UnknownModel(_)
            | Self::NoModel(_)
            | Self::UnknownRecord(_)
            | Self::UnknownCommand(_)
            | Self::Usage(_) => Some(400),
            Self::AgentBusy(_) => Some(409),
            Self::UnknownAgent(_) | Self::UnknownAsset(_) => Some(404),
            Self::Other(err) => err.status,
            _ => None,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Unauthorized(m)
            | Self::Transport(m)
            | Self::Stream(m)
            | Self::Credential(m)
            | Self::InvalidUrl(m)
            | Self::InvalidRequest(m)
            | Self::AgentBusy(m)
            | Self::UnknownAgent(m)
            | Self::UnknownAsset(m)
            | Self::AgentNameTaken(m)
            | Self::UnknownModel(m)
            | Self::NoModel(m)
            | Self::UnknownRecord(m)
            | Self::UnknownCommand(m)
            | Self::Usage(m)
            | Self::Closed(m)
            | Self::Uninitialized(m) => m.clone(),
            Self::Api(err) => err.message.clone(),
            Self::Other(err) => err.message.clone(),
        }
    }

    fn from_kernel(err: KernelError) -> Self {
        if let KernelError::Internal(ref raw) | KernelError::Refused(ref raw) = err
            && let Ok(parsed) = serde_json::from_str::<Self>(raw)
        {
            return parsed;
        }
        if err.is_unauthorized() {
            return Self::Unauthorized(err.reason());
        }
        match &err {
            KernelError::Http { status, .. } => Self::Api(ApiError {
                status: *status,
                message: err.reason(),
            }),
            KernelError::Invalid(_) => Self::InvalidRequest(err.reason()),
            KernelError::Transport(_) => Self::Transport(err.reason()),
            _ => Self::Other(ExternalError {
                code: err.code().into(),
                message: err.reason(),
                status: err.status(),
                detail: err.detail().map(str::to_string),
            }),
        }
    }

    fn from_failure_json(val: &Value) -> Self {
        let code = val["code"].as_str().unwrap_or("other").to_string();
        let message = val["message"].as_str().unwrap_or("").to_string();
        let status = val["status"].as_u64().and_then(|s| u16::try_from(s).ok());
        let detail = val["detail"].as_str().map(str::to_string);
        if status == Some(401) || code == "unauthorized" {
            return Self::Unauthorized(message);
        }
        match code.as_str() {
            "transport" => Self::Transport(message),
            "api" => match status {
                Some(status) => Self::Api(ApiError { status, message }),
                None => Self::Other(ExternalError {
                    code,
                    message,
                    status,
                    detail,
                }),
            },
            "stream" => Self::Stream(message),
            "unknown_agent" => Self::UnknownAgent(message),
            "agent_busy" => Self::AgentBusy(message),
            "invalid_request" => Self::InvalidRequest(message),
            _ => Self::Other(ExternalError {
                code,
                message,
                status,
                detail,
            }),
        }
    }
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message())
    }
}

struct AbortGuard(tokio::task::AbortHandle);

impl Drop for AbortGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Inner {
    client: Client,
    agents: watch::Receiver<Option<Vec<view::AgentView>>>,
    conversation: watch::Receiver<Option<ConversationSnapshot>>,
    errors: watch::Receiver<Option<ClientError>>,
    errors_tx: watch::Sender<Option<ClientError>>,
    conversation_tx: watch::Sender<Option<ConversationSnapshot>>,
    moves: Mutex<Option<mpsc::UnboundedReceiver<ConversationMove>>>,
    pending_select: Arc<Mutex<Option<Option<String>>>>,
    _pump: Option<AbortGuard>,
}

#[derive(Clone)]
pub struct StdClient {
    inner: Arc<Inner>,
}

impl Deref for StdClient {
    type Target = Client;

    fn deref(&self) -> &Self::Target {
        &self.inner.client
    }
}

fn snapshot_from_live(agent_id: String, live: &Value) -> ConversationSnapshot {
    let inbox = serde_json::from_value(live["inbox"].clone()).unwrap_or_default();
    ConversationSnapshot {
        agent_id,
        row_count: live["row_count"].as_u64().unwrap_or(0),
        inbox,
        state_label: live["state_label"].as_str().map(str::to_string),
        is_busy: live["busy"].as_bool().unwrap_or(false),
    }
}

fn parse_move(step: &Value) -> Option<ConversationMove> {
    match step["kind"].as_str()? {
        "whole" => Some(ConversationMove::Whole),
        "live" => Some(ConversationMove::Live),
        "moved" => serde_json::from_value::<view::RowsMove>(step["data"].clone())
            .ok()
            .map(ConversationMove::Rows),
        _ => None,
    }
}

fn stage_local_media(media: &[PathBuf]) -> Result<Vec<String>, ClientError> {
    media
        .iter()
        .map(|p| {
            let s = p.to_string_lossy();
            if s.starts_with("asset:")
                || s.starts_with("http://")
                || s.starts_with("https://")
                || s.starts_with("data:")
            {
                return Ok(s.into_owned());
            }
            let bytes = std::fs::read(p)
                .map_err(|err| ClientError::InvalidRequest(format!("{}: {err}", p.display())))?;
            Ok(format!(
                "data:application/octet-stream;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(&bytes)
            ))
        })
        .collect()
}

fn handle_stream_event(
    event: ScopedStreamEvent,
    agents_tx: &watch::Sender<Option<Vec<view::AgentView>>>,
    errors_tx: &watch::Sender<Option<ClientError>>,
    conversation_tx: &watch::Sender<Option<ConversationSnapshot>>,
    moves_tx: &mpsc::UnboundedSender<ConversationMove>,
    saw_selection: &mut bool,
) {
    let payload = &event.payload;
    match payload["type"].as_str() {
        Some("agents") => {
            if let Ok(list) =
                serde_json::from_value::<Vec<view::AgentView>>(payload["data"].clone())
            {
                agents_tx.send_replace(Some(list));
                errors_tx.send_replace(None);
            }
        }
        Some("error") => {
            let err = ClientError::from_failure_json(&payload["error"]);
            errors_tx.send_replace(Some(err));
        }
        Some("conversation_step") => {
            let selected = payload["selected"].as_str().map(str::to_string);
            if selected.is_none() && !*saw_selection {
                return;
            }
            if let Some(id) = selected {
                *saw_selection = true;
                conversation_tx.send_replace(Some(snapshot_from_live(id, &payload["live"])));
            } else {
                conversation_tx.send_replace(None);
            }
            if let Some(moved) = parse_move(&payload["step"]) {
                let _ = moves_tx.send(moved);
            }
        }
        _ => {}
    }
}

fn connection_error(state: &ConnectionState) -> ClientError {
    match state {
        ConnectionState::Error { message } => {
            let lower = message.to_ascii_lowercase();
            if lower.contains("401") || lower.contains("unauthorized") {
                ClientError::Unauthorized(message.clone())
            } else {
                ClientError::Transport(message.clone())
            }
        }
        other => ClientError::Transport(format!("connection state is {other:?}")),
    }
}

impl StdClient {
    fn wrap(client: Client) -> Self {
        let (agents_tx, agents) = watch::channel(None);
        let (conversation_tx, conversation) = watch::channel(None);
        let (errors_tx, errors) = watch::channel(None);
        let (moves_tx, moves_rx) = mpsc::unbounded_channel();
        let pending_select: Arc<Mutex<Option<Option<String>>>> = Arc::new(Mutex::new(None));

        let pump = {
            let client = client.clone();
            let agents_tx = agents_tx.clone();
            let errors_tx = errors_tx.clone();
            let conversation_tx = conversation_tx.clone();
            let pending_select = Arc::clone(&pending_select);
            let handle = wasm_executor().spawn(async move {
                let mut conn = client.connection_state();
                let conn_state = {
                    let Ok(state) = conn
                        .wait_for(|s| {
                            !matches!(s, ConnectionState::Connecting | ConnectionState::Syncing)
                        })
                        .await
                    else {
                        return;
                    };
                    state.clone()
                };
                if !matches!(conn_state, ConnectionState::Connected { .. }) {
                    errors_tx.send_replace(Some(connection_error(&conn_state)));
                    return;
                }
                let mut sub = match client
                    .subscribe_module_stream(
                        &ModuleAddress::host(),
                        &std_client_addr(),
                        "ride-std::client::stream",
                        None,
                    )
                    .await
                {
                    Ok(sub) => sub,
                    Err(err) => {
                        errors_tx.send_replace(Some(ClientError::from_kernel(err)));
                        return;
                    }
                };

                let pending = pending_select
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                if let Some(choice) = pending {
                    let req = match choice {
                        Some(id) => json!({ "op": "select", "agent_id": id }),
                        None => json!({ "op": "unselect" }),
                    };
                    match client
                        .module_rpc(
                            &ModuleAddress::host(),
                            &std_client_addr(),
                            "kernel::module_rpc",
                            req,
                        )
                        .await
                    {
                        Ok(_) => {
                            errors_tx.send_replace(None);
                        }
                        Err(err) => {
                            errors_tx.send_replace(Some(ClientError::from_kernel(err)));
                        }
                    }
                }

                let mut saw_selection = false;
                while let Some(event) = sub.recv().await {
                    handle_stream_event(
                        event,
                        &agents_tx,
                        &errors_tx,
                        &conversation_tx,
                        &moves_tx,
                        &mut saw_selection,
                    );
                }
            });
            Some(AbortGuard(handle.abort_handle()))
        };

        Self {
            inner: Arc::new(Inner {
                client,
                agents,
                conversation,
                errors,
                errors_tx,
                conversation_tx,
                moves: Mutex::new(Some(moves_rx)),
                pending_select,
                _pump: pump,
            }),
        }
    }

    pub fn with_files(paths: RidePaths, base_url: impl Into<String>) -> Self {
        Self::wrap(Client::with_files(paths, base_url))
    }

    pub fn with_token(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        Self::wrap(Client::with_token(base_url, token))
    }

    pub async fn login(url: &str, secret: &str) -> Result<String, ClientError> {
        Client::login(url, secret)
            .await
            .map_err(ClientError::from_kernel)
    }

    pub fn token_new(home: &Path) -> Result<(), ClientError> {
        Client::token_new(home).map_err(ClientError::from_kernel)
    }

    pub fn token_issue(home: &Path, ttl: u64) -> Result<String, ClientError> {
        Client::token_issue(home, ttl).map_err(ClientError::from_kernel)
    }

    pub fn agent_list(&self) -> watch::Receiver<Option<Vec<view::AgentView>>> {
        self.inner.agents.clone()
    }

    pub fn errors(&self) -> watch::Receiver<Option<ClientError>> {
        self.inner.errors.clone()
    }

    pub fn conversation(&self) -> watch::Receiver<Option<ConversationSnapshot>> {
        self.inner.conversation.clone()
    }

    pub fn take_moves(&self) -> Option<mpsc::UnboundedReceiver<ConversationMove>> {
        self.inner
            .moves
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    async fn ensure_connected(&self) -> Result<(), ClientError> {
        let mut conn = self.inner.client.connection_state();
        let wait =
            conn.wait_for(|s| !matches!(s, ConnectionState::Connecting | ConnectionState::Syncing));
        match tokio::time::timeout(std::time::Duration::from_secs(30), wait).await {
            Ok(Ok(state)) => match &*state {
                ConnectionState::Connected { .. } => Ok(()),
                _ => Err(connection_error(&state)),
            },
            Ok(Err(_)) => Err(ClientError::Closed("connection watch closed".into())),
            Err(_) => Err(ClientError::Transport("bundle sync timed out".into())),
        }
    }

    async fn rpc(&self, req: Value) -> Result<Value, ClientError> {
        self.ensure_connected().await?;
        self.inner
            .client
            .module_rpc(
                &ModuleAddress::host(),
                &std_client_addr(),
                "kernel::module_rpc",
                req,
            )
            .await
            .map_err(ClientError::from_kernel)
    }

    pub fn select(&self, id: &str) {
        {
            let mut guard = self
                .inner
                .pending_select
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !self.inner.client.connection_ready() {
                *guard = Some(Some(id.to_string()));
                return;
            }
        }
        let client = self.inner.client.clone();
        let id = id.to_string();
        let res = run_sync(async move {
            client
                .module_rpc(
                    &ModuleAddress::host(),
                    &std_client_addr(),
                    "kernel::module_rpc",
                    json!({ "op": "select", "agent_id": id }),
                )
                .await
                .map_err(ClientError::from_kernel)
        });
        match res {
            Ok(_) => {
                self.inner.errors_tx.send_replace(None);
            }
            Err(err) => {
                self.inner.errors_tx.send_replace(Some(err));
            }
        }
    }

    pub fn unselect(&self) {
        {
            let mut guard = self
                .inner
                .pending_select
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !self.inner.client.connection_ready() {
                *guard = Some(None);
                return;
            }
        }
        let client = self.inner.client.clone();
        let _ = run_sync(async move {
            client
                .module_rpc(
                    &ModuleAddress::host(),
                    &std_client_addr(),
                    "kernel::module_rpc",
                    json!({ "op": "unselect" }),
                )
                .await
        });
    }

    pub fn prompt_at(&self, agent_id: &str, index: usize) -> Option<view::PromptView> {
        let client = self.inner.client.clone();
        let agent_id = agent_id.to_string();
        let val = run_sync(async move {
            client
                .module_rpc(
                    &ModuleAddress::host(),
                    &std_client_addr(),
                    "kernel::module_rpc",
                    json!({ "op": "prompt_at", "agent_id": agent_id, "index": index as u64 }),
                )
                .await
        })
        .ok()?;
        serde_json::from_value(val).ok()?
    }

    pub async fn create_agent(
        &self,
        name: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<view::AgentView, ClientError> {
        let val = self
            .rpc(json!({
                "op": "create_agent",
                "name": name,
                "model": model,
                "effort": effort,
            }))
            .await?;
        serde_json::from_value(val).map_err(|err| ClientError::InvalidRequest(err.to_string()))
    }

    pub async fn get_agent(&self, id: &str) -> Result<view::AgentView, ClientError> {
        let val = self.rpc(json!({ "op": "get_agent", "id": id })).await?;
        serde_json::from_value(val).map_err(|err| ClientError::InvalidRequest(err.to_string()))
    }

    pub async fn delete_agent(&self, id: &str) -> Result<Vec<String>, ClientError> {
        let val = self.rpc(json!({ "op": "delete_agent", "id": id })).await?;
        serde_json::from_value(val).map_err(|err| ClientError::InvalidRequest(err.to_string()))
    }

    pub async fn send_chat(
        &self,
        agent_id: &str,
        text: &str,
        media: &[PathBuf],
    ) -> Result<(), ClientError> {
        let staged = stage_local_media(media)?;
        self.rpc(json!({
            "op": "send_chat",
            "agent_id": agent_id,
            "text": text,
            "media": staged,
        }))
        .await?;
        if let Ok(live) = self.rpc(json!({ "op": "live_state" })).await {
            let currently_selected = self
                .inner
                .conversation_tx
                .borrow()
                .as_ref()
                .is_some_and(|snap| snap.agent_id == agent_id);
            if currently_selected {
                self.inner
                    .conversation_tx
                    .send_replace(Some(snapshot_from_live(agent_id.to_string(), &live)));
            }
        }
        Ok(())
    }

    pub async fn interrupt(&self, agent_id: &str) -> Result<(), ClientError> {
        self.rpc(json!({ "op": "interrupt", "agent_id": agent_id }))
            .await?;
        Ok(())
    }

    pub async fn compact(&self, agent_id: &str) -> Result<(), ClientError> {
        self.rpc(json!({ "op": "compact", "agent_id": agent_id }))
            .await?;
        Ok(())
    }

    pub async fn withdraw(
        &self,
        agent_id: &str,
    ) -> Result<Option<view::MessageDraft>, ClientError> {
        let val = self
            .rpc(json!({ "op": "withdraw", "agent_id": agent_id }))
            .await?;
        serde_json::from_value(val).map_err(|err| ClientError::InvalidRequest(err.to_string()))
    }

    pub async fn run_slash(&self, agent_id: &str, line: &str) -> Result<(), ClientError> {
        self.rpc(json!({ "op": "run_slash", "agent_id": agent_id, "line": line }))
            .await?;
        Ok(())
    }

    pub async fn set_model(&self, agent_id: &str, model: &str) -> Result<(), ClientError> {
        self.rpc(json!({ "op": "set_model", "agent_id": agent_id, "model": model }))
            .await?;
        Ok(())
    }

    pub async fn set_effort(
        &self,
        agent_id: &str,
        effort: Option<&str>,
    ) -> Result<(), ClientError> {
        self.rpc(json!({ "op": "set_effort", "agent_id": agent_id, "effort": effort }))
            .await?;
        Ok(())
    }
}
