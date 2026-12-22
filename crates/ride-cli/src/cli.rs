use clap::{Args, Parser, Subcommand};
use std::net::IpAddr;
use std::path::PathBuf;

/// Ride workspace client / daemon CLI
#[derive(Debug, Parser)]
#[command(
    name = "ride",
    version = ride_kernel::BUILD_INFO.version,
    long_version = ride_kernel::BUILD_VERSION_LONG,
    long_about = None
)]
#[command(args_conflicts_with_subcommands = true)]
pub struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    // A bare `ride` means `ride connect`.
    #[command(flatten)]
    connect: ConnectArgs,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Connect the TUI to a daemon (the default)
    Connect(ConnectArgs),
    /// Run this machine's daemon: one process hosting one workspace
    Daemon(DaemonArgs),
    /// Have this machine's daemon read config.json again, its remote_secret
    /// included
    Reload,
    /// Install, switch, or remove code bundles
    Bundle(crate::bundle::BundleArgs),
    /// Check that this daemon and its bundles are well, as a program reads it
    Doctor(crate::doctor::DoctorArgs),
}

/// The environment variable a remote daemon's secret is read from before it
/// is asked for.
const SECRET_ENV: &str = "RIDE_SECRET";

#[derive(Debug, Args)]
struct ConnectArgs {
    /// Daemon URL [default: this machine's daemon]. One that refuses this
    /// machine's key is asked for its secret (or reads RIDE_SECRET)
    #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    url: Option<String>,

    /// Agent to open on start
    #[arg(long)]
    agent: Option<String>,
}

#[derive(Debug, Args)]
struct DaemonArgs {
    #[arg(long, default_value_t = ride_kernel::DEFAULT_PORT)]
    port: u16,

    /// Address to listen on. Behind a reverse proxy or frp, bind loopback.
    #[arg(long, default_value = "0.0.0.0")]
    bind: IpAddr,

    /// Workspace home to serve [default: ~/.ride]
    #[arg(long)]
    home: Option<PathBuf>,
}

impl Cli {
    pub async fn run(self) -> Result<(), Box<dyn std::error::Error>> {
        match self.command.unwrap_or(Command::Connect(self.connect)) {
            Command::Connect(args) => Self::connect(args).await,
            Command::Daemon(args) => Self::daemon(args).await,
            Command::Reload => Self::reload().await,
            Command::Bundle(args) => {
                if let Some(watch) = args.run().await? {
                    crate::live::dev_push_loop(
                        &watch.client,
                        &watch.source,
                        &watch.approve,
                        watch.interval_ms,
                    )
                    .await?;
                }
                Ok(())
            }
            Command::Doctor(args) => args.run().await,
        }
    }

    /// The daemon at a typed `url`, and the access token to reach it: the
    /// one this machine's clients were last issued, when the daemon still
    /// takes it; else one its secret (read from RIDE_SECRET or asked for)
    /// proves for. A daemon that takes this machine's key is asked for
    /// nothing.
    pub(crate) async fn sign_in(
        typed: &str,
    ) -> Result<(Option<String>, Option<String>), Box<dyn std::error::Error>> {
        let url = ride_kernel::daemon_url(typed)?;
        match ride_kernel::probe(&url, None).await {
            Err(e) if e.is_unauthorized() => {}
            _ => return Ok((Some(url), None)),
        }
        let home = ride_kernel::RidePaths::default().root().to_path_buf();
        if let Some(token) = ride_kernel::auth::stored_token(&home, &url) {
            match ride_kernel::probe(&url, Some(&token)).await {
                Err(e) if e.is_unauthorized() => {}
                _ => return Ok((Some(url), Some(token))),
            }
        }
        let secret = match std::env::var(SECRET_ENV) {
            Ok(secret) if !secret.is_empty() => secret,
            _ => rpassword::prompt_password(format!("Secret for {url}: "))?,
        };
        let token = ride_kernel::login(&url, &secret)
            .await
            .map_err(|e| e.reason())?;
        let _ = ride_kernel::auth::remember_token(&home, &url, &token);
        Ok((Some(url), Some(token)))
    }

    async fn reload() -> Result<(), Box<dyn std::error::Error>> {
        let paths = ride_kernel::host::RidePaths::default();
        let client = ride_kernel::ZenohRpcClient::for_home(None, &paths)?;
        let payload = serde_json::to_vec(&serde_json::json!({ "op": "reload" }))?;
        let raw = client
            .request_targeted(
                "host/kernel#config",
                None,
                payload,
                std::time::Duration::from_secs(30),
            )
            .await?;
        let outcome: serde_json::Value = if raw.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&raw)?
        };
        println!("reloaded config.json: {outcome}");
        Ok(())
    }

    async fn connect(args: ConnectArgs) -> Result<(), Box<dyn std::error::Error>> {
        let (url, token) = match args.url {
            Some(typed) => Self::sign_in(&typed).await?,
            None => (None, None),
        };
        let mut initial_topics = Vec::new();
        if let Some(agent) = args.agent.as_deref()
            && let Ok(json) = serde_json::to_string(agent)
        {
            initial_topics.push(("ride-std.active-agent".to_string(), json));
        }
        ride_ratatui::run_connect(url, token, &initial_topics).await
    }

    async fn daemon(args: DaemonArgs) -> Result<(), Box<dyn std::error::Error>> {
        let home = args
            .home
            .unwrap_or_else(|| ride_kernel::RidePaths::default().root().to_path_buf());
        let config = ride_kernel::KernelConfig::center_from_home(home.clone())?
            .with_bind(std::net::SocketAddr::new(args.bind, args.port))
            .with_exclusive_lock(true);
        let daemon = ride_kernel::KernelRuntime::start(config).await?;
        println!(
            "listening on {}, workspace {}",
            daemon.url(),
            home.display()
        );
        wait_for_shutdown().await?;
        println!("shutting down");
        Ok(())
    }
}

/// Waits for the signals a service manager sends: Ctrl-C, or SIGTERM on Unix.
async fn wait_for_shutdown() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await?;
    }
    Ok(())
}
