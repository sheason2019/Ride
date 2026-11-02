use clap::{Args, Parser, Subcommand};
use std::net::IpAddr;
use std::path::PathBuf;

/// Ride workspace client / daemon CLI
#[derive(Debug, Parser)]
#[command(name = "ride", version, long_about = None)]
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
    #[arg(long, default_value_t = ride_daemon::DEFAULT_PORT)]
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
        }
    }

    /// The daemon at a typed `url`, and the access token to reach it: the
    /// one this machine's clients were last issued, when the daemon still
    /// takes it; else one its secret (read from RIDE_SECRET or asked for)
    /// proves for. A daemon that takes this machine's key is asked for
    /// nothing.
    async fn sign_in(
        typed: &str,
    ) -> Result<(Option<String>, Option<String>), Box<dyn std::error::Error>> {
        let url = ride_daemon::daemon_url(typed)?;
        match ride_daemon::DaemonClient::probe(&url, None).await {
            Err(e) if e.status() == Some(401) => {}
            _ => return Ok((Some(url), None)),
        }
        // A stored token goes first: only one the daemon refuses for itself
        // — it expired — falls through to the secret, and one that cannot
        // be asked about (the daemon is away) is still the best to hold.
        let home = ride_daemon::RidePaths::default().root().to_path_buf();
        if let Some(token) = ride_daemon::credential::stored_token(&home, &url) {
            match ride_daemon::DaemonClient::probe(&url, Some(&token)).await {
                Err(e) if e.status() == Some(401) => {}
                _ => return Ok((Some(url), Some(token))),
            }
        }
        let secret = match std::env::var(SECRET_ENV) {
            Ok(secret) if !secret.is_empty() => secret,
            _ => rpassword::prompt_password(format!("Secret for {url}: "))?,
        };
        let token = ride_daemon::DaemonClient::login(&url, &secret)
            .await
            .map_err(|e| e.reason())?;
        // The sign-in outlives this run: the next connect, this machine's
        // GUI included, starts from it. One that cannot be written down is
        // no reason to drop the connection it was for.
        let _ = ride_daemon::credential::remember_token(&home, &url, &token);
        Ok((Some(url), Some(token)))
    }

    async fn reload() -> Result<(), Box<dyn std::error::Error>> {
        let models = ride_daemon::DaemonClient::connect(None)
            .agents
            .reload()
            .await?;
        let summary = ride_daemon::agents::ModelEntry::summary(&models);
        println!("reloaded config.json: {summary}");
        Ok(())
    }

    async fn connect(args: ConnectArgs) -> Result<(), Box<dyn std::error::Error>> {
        let (url, token) = match args.url {
            Some(typed) => Self::sign_in(&typed).await?,
            None => (None, None),
        };
        ride_ratatui::app::run_connect(url, token, args.agent.as_deref()).await
    }

    async fn daemon(args: DaemonArgs) -> Result<(), Box<dyn std::error::Error>> {
        let home = args
            .home
            .unwrap_or_else(|| ride_daemon::RidePaths::default().root().to_path_buf());
        let config = ride_daemon::DaemonConfig::load(home.clone())?;
        let daemon = ride_daemon::Daemon::new(ride_daemon::DaemonConfig {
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
        // The conversations go to the log before the workspace is dropped
        // with the service: a stop that writes the buffer's tail saves every
        // client a whole-conversation replay when the daemon is back.
        if let Err(err) = daemon.flush_on_stop().await {
            eprintln!("warning: a conversation's buffered tail could not be written: {err}");
        }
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
