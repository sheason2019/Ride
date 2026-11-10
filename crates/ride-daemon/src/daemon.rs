//! This machine's daemon: the singularity claim, and the HTTP service
//! assembled from the serving end of every domain.

use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::Path;

use axum::Router;

use crate::config::RidePaths;
use crate::connection::{Machines, OwnClient, serve_own_client};
use crate::credential::{self, AuthState, auth_middleware};
use crate::http::Failure;
use crate::{
    DaemonConfig, agents, bundles, connection, health, local_url, media, narrators, prompts,
    stories, tools,
};

/// Why a daemon could not start: the claim is taken, a file or the workspace
/// would not open, or the service would not bind.
#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error(
        "ride daemon is already running{}; stop it first",
        .0.map(|pid| format!(" (pid {pid})")).unwrap_or_default()
    )]
    AlreadyRunning(Option<u32>),

    #[error(transparent)]
    Config(#[from] crate::config::ConfigError),

    #[error(transparent)]
    Workspace(#[from] ride_runtime::error::RideError),

    #[error(transparent)]
    Credential(#[from] crate::credential::CredentialError),

    /// The listen address did not resolve to a socket address.
    #[error("invalid bind address: {0}")]
    BadAddress(#[source] std::io::Error),

    #[error("no bind address resolved")]
    NoAddress,

    #[error("failed to bind {addr}: {source}")]
    Bind {
        addr: SocketAddr,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to read local addr: {0}")]
    LocalAddr(#[source] std::io::Error),
}

impl From<DaemonError> for Failure {
    fn from(err: DaemonError) -> Self {
        match err {
            DaemonError::Config(source) => Failure::from(source),
            DaemonError::Workspace(source) => Failure::from(&source),
            DaemonError::Credential(source) => Failure::new("credential", source.to_string()),
            DaemonError::Bind { addr, source } => {
                Failure::new("daemon_bind", source.to_string()).with_detail(addr.to_string())
            }
            DaemonError::AlreadyRunning(pid) => {
                let message = match pid {
                    Some(pid) => {
                        format!("ride daemon is already running (pid {pid}); stop it first")
                    }
                    None => "ride daemon is already running; stop it first".to_string(),
                };
                let failure = Failure::new("daemon_running", message);
                match pid {
                    Some(pid) => failure.with_detail(pid.to_string()),
                    None => failure,
                }
            }
            DaemonError::BadAddress(source) => Failure::new("daemon_address", source.to_string()),
            DaemonError::NoAddress => Failure::new("daemon_address", "no bind address resolved"),
            DaemonError::LocalAddr(source) => Failure::new("daemon_address", source.to_string()),
            DaemonError::Io(source) => Failure::new("daemon_io", source.to_string()),
        }
    }
}

/// The listening side of this crate — [`DaemonClient`] is its dial-side
/// counterpart.
///
/// A daemon runs in one of two ways:
/// - **Standalone service** (`ride daemon`): [`Daemon::new`] takes the
///   machine's claim on `daemon.lock` — a second construction fails, naming
///   the running pid — and brings the HTTP service up over the workspace.
///   A stop drops the [`Daemon`], which stops the service, closes the
///   workspace, and releases the claim, in that order; the OS also releases
///   the claim when the process dies, whatever the file still says.
/// - **Embedded** (TUI and GUI): [`Daemon::embedded`] reuses whoever already
///   holds `daemon.lock`, or claims it and hosts a daemon inside the client
///   process for the rest of its life.
pub struct Daemon {
    server: tokio::task::AbortHandle,
    /// Held for its lifetime, not read: the lock stays taken until the claim
    /// is released.
    _claim: File,
    /// Where the holder describes itself: pid and URL, beside the claim.
    holder: std::path::PathBuf,
    /// The daemon's own client: the feed through which the server runs its
    /// own dispatch tools, held for as long as the daemon serves.
    _own_client: OwnClient,
    orchestrator: ride_kernel::Orchestrator,
    pub port: u16,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        // Stop serving before releasing the claim: the next daemon must not
        // acquire a machine that is still answering. The workspace goes with
        // the service's router; the claim is released as the fields unwind.
        self.server.abort();
    }
}

/// What the daemon holding the claim says about itself.
#[derive(Serialize, Deserialize)]
struct Holder {
    pid: u32,
    url: Option<String>,
}

impl Daemon {
    pub async fn new(config: DaemonConfig) -> Result<Self, DaemonError> {
        let paths = RidePaths::new(config.home.clone());
        let claim = Self::acquire_claim(&paths)?;

        // The workspace root is the home itself; make sure it can be served.
        let root = paths.root();
        std::fs::create_dir_all(root)?;

        let machines = Machines::default();
        let workspace = ride_runtime::Ride::open(root, config.config, |ride| {
            tools::offered(ride, machines.clone())
        })
        .await?;
        // The daemon serves itself as one machine among the others: its own
        // client holds a feed here, so a call naming the server travels the
        // same road as a call to any client, and the sweeper holds that feed
        // to the same heartbeat. Its code is the system's own, which is what
        // a URL shows; a system that keeps none serves no tools, the way a
        // web page does.
        let server_machine = connection::machine_code();
        let own_id = connection::draw_connect_id();
        let _own_client = serve_own_client(
            &machines,
            &own_id,
            server_machine,
            &root.display().to_string(),
        );
        let auth = AuthState::open(&paths)?;
        auth.admit(config.remote_secret).await?;
        // The inboxes move whether or not a stream is open to carry them.
        prompts::serve_inboxes(workspace.clone());
        let orchestrator = workspace.orchestrator().clone();
        // The workspace's domains share one state and one auth layer; every
        // other router brings its own. A reload reaches the auth as well.
        let app = agents::routes()
            .merge(stories::routes())
            .merge(narrators::routes())
            .merge(prompts::routes())
            .merge(media::routes())
            .merge(bundles::routes())
            .route("/api/link", axum::routing::get(link_ws))
            .route_layer(axum::middleware::from_fn_with_state(
                auth.clone(),
                auth_middleware,
            ))
            .layer(axum::Extension(auth.clone()))
            .with_state(workspace)
            .merge(health::router(auth.clone()))
            .merge(credential::challenge::router(auth.clone()))
            .merge(connection::router(machines, auth.clone()));
        let (addr, server) =
            serve(app, std::net::SocketAddr::new(config.bind, config.port)).await?;
        let mut daemon = Self {
            server,
            _claim: claim,
            holder: paths.daemon_holder(),
            _own_client,
            orchestrator,
            port: addr.port(),
        };
        daemon.announce();
        Ok(daemon)
    }

    /// The daemon-wide [`ride_kernel::Orchestrator`] shared across the
    /// workspace and its single client WebSocket link (`/api/link`).
    pub fn orchestrator(&self) -> &ride_kernel::Orchestrator {
        &self.orchestrator
    }

    /// URL of the daemon running under `paths`, once it is listening.
    pub fn running_url(paths: &RidePaths) -> Option<String> {
        let lock = paths.daemon_lock();
        let file = File::open(&lock).ok()?;
        match FileExt::try_lock_shared(&file) {
            // Someone holds the claim; their holder says where they listen.
            Err(e) if locked(&e) => Self::read_holder(&paths.daemon_holder())?.url,
            _ => None,
        }
    }

    /// Makes sure a daemon serves the default home in embedded mode, starting
    /// one in this process when none holds `daemon.lock`, and returns its URL.
    pub async fn embedded() -> Result<String, DaemonError> {
        Self::embedded_in(&RidePaths::default()).await
    }

    /// Makes sure a daemon serves `paths` in embedded mode, starting one in
    /// this process when none holds its `daemon.lock`, and returns its URL.
    /// If a previous holder left its port in the holder, that port is tried
    /// first so a client already dialed into it reaches the new daemon at the
    /// same address.
    pub async fn embedded_in(paths: &RidePaths) -> Result<String, DaemonError> {
        static EMBEDDED: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _guard = EMBEDDED.lock().await;
        if let Some(url) = Self::running_url(paths) {
            return Ok(url);
        }
        let mut config = DaemonConfig::load(paths.root().to_path_buf())?;
        if let Some(port) = Self::last_port(paths) {
            config.port = port;
        }
        let started = match Self::new(config.clone()).await {
            Err(DaemonError::Bind { .. }) if config.port != crate::DEFAULT_PORT => {
                Self::new(DaemonConfig {
                    port: crate::DEFAULT_PORT,
                    ..config
                })
                .await
            }
            other => other,
        };
        match started {
            Ok(daemon) => {
                let url = local_url(daemon.port);
                std::mem::forget(daemon);
                Ok(url)
            }
            Err(DaemonError::AlreadyRunning(_)) => {
                if let Some(url) = Self::running_url(paths) {
                    return Ok(url);
                }
                Err(DaemonError::AlreadyRunning(None))
            }
            Err(err) => Err(err),
        }
    }

    fn last_port(paths: &RidePaths) -> Option<u16> {
        let url = Self::read_holder(&paths.daemon_holder())?.url?;
        url.rsplit_once(':')?.1.parse().ok()
    }

    fn announce(&mut self) {
        Self::record(&self.holder, Some(&local_url(self.port)));
    }

    fn acquire_claim(paths: &RidePaths) -> Result<File, DaemonError> {
        let path = paths.daemon_lock();
        std::fs::create_dir_all(paths.root())?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)?;
        if let Err(source) = file.try_lock_exclusive() {
            if locked(&source) {
                let pid = Self::read_holder(&paths.daemon_holder()).map(|h| h.pid);
                return Err(DaemonError::AlreadyRunning(pid));
            }
            return Err(source.into());
        }
        // The claim is ours; a holder left by the one before it is stale.
        let _ = std::fs::remove_file(paths.daemon_holder());
        Ok(file)
    }

    fn record(path: &Path, url: Option<&str>) {
        let holder = Holder {
            pid: std::process::id(),
            url: url.map(str::to_string),
        };
        if let Ok(body) = serde_json::to_string(&holder) {
            let _ = std::fs::write(path, body);
        }
    }

    fn read_holder(path: &Path) -> Option<Holder> {
        serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
    }
}

/// Whether fs2 refused a lock because another holder has it. Windows answers
/// a whole-file lock violation with `ERROR_LOCK_VIOLATION` (33), which is not
/// mapped to `WouldBlock`.
fn locked(err: &std::io::Error) -> bool {
    if err.kind() == ErrorKind::WouldBlock {
        return true;
    }
    #[cfg(windows)]
    {
        err.raw_os_error() == Some(33)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Bind `app` and serve it until the returned handle is aborted. Pure
/// transport: no workspace, no lock, no state — the runtime is owned by
/// whoever called this, and this loop only holds a clone of the router.
async fn serve(
    app: Router,
    bind: impl ToSocketAddrs,
) -> Result<(SocketAddr, tokio::task::AbortHandle), DaemonError> {
    let addr = bind
        .to_socket_addrs()
        .map_err(DaemonError::BadAddress)?
        .next()
        .ok_or(DaemonError::NoAddress)?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|source| DaemonError::Bind { addr, source })?;
    let bound = listener.local_addr().map_err(DaemonError::LocalAddr)?;

    let (alive, stopped) = tokio::sync::watch::channel(());
    let app = app.layer(axum::middleware::from_fn(
        move |req, next: axum::middleware::Next| {
            let mut stopped = stopped.clone();
            async move {
                use axum::response::IntoResponse;
                let resp = tokio::select! {
                    resp = next.run(req) => resp,
                    _ = stopped.changed() => {
                        return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                };
                let (parts, body) = resp.into_parts();
                let bytes = body.into_data_stream();
                let stream = async_stream::stream! {
                    tokio::pin!(bytes);
                    loop {
                        tokio::select! {
                            chunk = futures::StreamExt::next(&mut bytes) => match chunk {
                                Some(chunk) => yield chunk,
                                None => break,
                            },
                            _ = stopped.changed() => break,
                        }
                    }
                };
                axum::response::Response::from_parts(parts, axum::body::Body::from_stream(stream))
            }
        },
    ));

    let server = tokio::spawn(async move {
        let _alive = alive;
        // Nagle is off on every accepted socket: the frames a stream carries
        // are small — a token at a time — and coalescing them bunches updates
        // into 40-200ms clumps a screen feels as a stutter. The WS upgrade
        // rides the same TCP connection, so the flag covers it too.
        use axum::serve::ListenerExt;
        let listener = listener.tap_io(|stream| {
            let _ = stream.set_nodelay(true);
        });
        if let Err(e) = axum::serve(listener, app).await {
            eprintln!("ride daemon error: {e}");
        }
    })
    .abort_handle();

    Ok((bound, server))
}

/// The single shared duplex WebSocket link (`/api/link`) between the daemon's
/// `Kernel` orchestrator and a client's `Client` orchestrator, with built-in
/// `PING_EVERY` / `QUIET_AFTER` heartbeat keepalive.
async fn link_ws(
    axum::extract::State(workspace): axum::extract::State<std::sync::Arc<ride_runtime::Ride>>,
    upgrade: axum::extract::ws::WebSocketUpgrade,
) -> axum::response::Response {
    use axum::extract::ws::Message;
    use futures::{SinkExt, StreamExt};

    upgrade
        .max_message_size(crate::http::MAX_SOCKET_FRAME_BYTES)
        .max_frame_size(crate::http::MAX_SOCKET_FRAME_BYTES)
        .on_upgrade(move |socket| async move {
            let (mut out, mut input) = socket.split();
            let (link_tx, mut link_rx) =
                tokio::sync::mpsc::unbounded_channel::<ride_kernel::Frame>();
            workspace.orchestrator().attach_link(link_tx);
            let bus = workspace.orchestrator().bus();
            let _ = bus.link_open(ride_kernel::Frame::empty()).await;
            let mut beat = tokio::time::interval(crate::http::sse::PING_EVERY);
            beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut heard = std::time::Instant::now();
            loop {
                tokio::select! {
                    _ = beat.tick() => {
                        if heard.elapsed() >= crate::http::sse::QUIET_AFTER
                            || out.send(Message::Ping(Vec::new().into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Some(outbound) = link_rx.recv() => {
                        let Ok(text) = serde_json::to_string(&outbound) else {
                            continue;
                        };
                        if out.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    frame = input.next() => {
                        let Some(Ok(message)) = frame else { break };
                        heard = std::time::Instant::now();
                        let Message::Text(text) = message else { continue };
                        let Ok(inbound) = serde_json::from_str::<ride_kernel::Frame>(&text) else {
                            continue;
                        };
                        let _ = bus.link_receive(inbound).await;
                    }
                }
            }
            let _ = bus.link_close().await;
            let _ = out.close().await;
        })
}
