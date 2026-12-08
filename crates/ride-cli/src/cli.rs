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
            Command::Bundle(args) => args.run().await,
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
        match ride_kernel::http_client::probe(&url, None).await {
            Err(e) if e.is_unauthorized() => {}
            _ => return Ok((Some(url), None)),
        }
        let home = ride_kernel::RidePaths::default().root().to_path_buf();
        if let Some(token) = ride_kernel::auth::stored_token(&home, &url) {
            match ride_kernel::http_client::probe(&url, Some(&token)).await {
                Err(e) if e.is_unauthorized() => {}
                _ => return Ok((Some(url), Some(token))),
            }
        }
        let secret = match std::env::var(SECRET_ENV) {
            Ok(secret) if !secret.is_empty() => secret,
            _ => rpassword::prompt_password(format!("Secret for {url}: "))?,
        };
        let token = ride_kernel::http_client::login(&url, &secret)
            .await
            .map_err(|e| e.reason())?;
        let _ = ride_kernel::auth::remember_token(&home, &url, &token);
        Ok((Some(url), Some(token)))
    }

    async fn reload() -> Result<(), Box<dyn std::error::Error>> {
        let paths = ride_kernel::host::RidePaths::default();
        let client = ride_kernel::http_client::for_home(None, &paths)?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let id = format!("cli-{}-{stamp}", std::process::id());
        let text = serde_json::json!({ "id": id, "op": "ReloadConfig" }).to_string();
        let outcome = client
            .ws_call("rpc", &text, |frame| {
                let resp = serde_json::from_str::<serde_json::Value>(frame).ok()?;
                if resp.get("id").and_then(serde_json::Value::as_str) != Some(id.as_str()) {
                    return None;
                }
                if let Some(json_str) = resp
                    .get("outcome")
                    .and_then(|o| o.get("Ok"))
                    .and_then(|ok| ok.get("Json"))
                    .and_then(serde_json::Value::as_str)
                {
                    return Some(
                        serde_json::from_str(json_str)
                            .map_err(|err| ride_kernel::KernelError::internal(err.to_string())),
                    );
                }
                if let Some(err) = resp.get("outcome").and_then(|o| o.get("Err")) {
                    let status = err
                        .get("status")
                        .and_then(serde_json::Value::as_u64)
                        .and_then(|s| u16::try_from(s).ok())
                        .unwrap_or(500);
                    let message = err
                        .get("message")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("config reload failed")
                        .to_string();
                    return Some(Err(ride_kernel::KernelError::Http { status, message }));
                }
                None
            })
            .await?;
        println!("reloaded config.json: {outcome}");
        Ok(())
    }

    async fn connect(args: ConnectArgs) -> Result<(), Box<dyn std::error::Error>> {
        let (url, token) = match args.url {
            Some(typed) => Self::sign_in(&typed).await?,
            None => (None, None),
        };
        #[cfg(feature = "modular-tui")]
        {
            let mut initial_topics = Vec::new();
            if let Some(agent) = args.agent.as_deref()
                && let Ok(json) = serde_json::to_string(agent)
            {
                initial_topics.push(("ride-std.active-agent".to_string(), json));
            }
            ride_tui::run_connect(url, token, &initial_topics).await
        }
        #[cfg(not(feature = "modular-tui"))]
        {
            ride_ratatui::app::run_connect(url, token, args.agent.as_deref()).await
        }
    }

    async fn daemon(args: DaemonArgs) -> Result<(), Box<dyn std::error::Error>> {
        let home = args
            .home
            .unwrap_or_else(|| ride_kernel::RidePaths::default().root().to_path_buf());
        let config = ride_kernel::DaemonConfig::load(home.clone())?;
        let daemon = ride_kernel::Daemon::new(ride_kernel::DaemonConfig {
            home: home.clone(),
            bind: args.bind,
            port: args.port,
            ..config
        })
        .await?;
        println!(
            "listening on http://{}:{}, workspace {}",
            args.bind,
            daemon.port,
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
