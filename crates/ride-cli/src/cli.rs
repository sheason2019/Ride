use clap::{Args, Parser, Subcommand};
use std::net::IpAddr;
use std::path::PathBuf;

/// Ride workspace peer / central CLI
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
    /// Connect the TUI to a central (the default)
    Connect(ConnectArgs),
    /// Run this machine's central: one process hosting one workspace
    Central(CentralArgs),
    /// Have this machine's central read config.json again, its remote_secret
    /// included
    Reload,
    /// Install, switch, or remove code modules
    Module(crate::module::ModuleArgs),
    /// Check that this central and its modules are well, as a program reads it
    Doctor(crate::doctor::DoctorArgs),
    /// Show build information and open-source dependency licenses
    About(crate::about::AboutArgs),
}

/// The environment variable a remote central's secret is read from before it
/// is asked for.
const SECRET_ENV: &str = "RIDE_SECRET";

#[derive(Debug, Args)]
struct ConnectArgs {
    /// Central URL [default: this machine's central]. One that refuses this
    /// machine's key is asked for its secret (or reads RIDE_SECRET)
    #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    url: Option<String>,

    /// Agent to open on start
    #[arg(long)]
    agent: Option<String>,
}

#[derive(Debug, Args)]
struct CentralArgs {
    /// TCP port to listen on [default: 17433]
    #[arg(long)]
    port: Option<u16>,

    /// IP address to listen on [default: 0.0.0.0]. Behind a reverse proxy or frp, bind loopback.
    #[arg(long)]
    bind: Option<IpAddr>,

    /// Workspace home to serve [default: ~/.ride]
    #[arg(long)]
    home: Option<PathBuf>,
}

fn resolve_central_bind(args: &CentralArgs) -> std::net::SocketAddr {
    std::net::SocketAddr::new(
        args.bind
            .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)),
        args.port.unwrap_or(ride_kernel::DEFAULT_PORT),
    )
}

impl Cli {
    pub async fn run(self) -> Result<(), Box<dyn std::error::Error>> {
        match self.command.unwrap_or(Command::Connect(self.connect)) {
            Command::Connect(args) => Self::connect(args).await,
            Command::Central(args) => Self::central(args).await,
            Command::Reload => Self::reload().await,
            Command::Module(args) => {
                if let Some(watch) = args.run().await? {
                    crate::live::dev_push_loop(
                        &watch.peer,
                        &watch.paths,
                        &watch.source,
                        &watch.approve,
                        watch.interval_ms,
                    )
                    .await?;
                }
                Ok(())
            }
            Command::Doctor(args) => args.run().await,
            Command::About(args) => args.run().await,
        }
    }

    /// The central at a typed `url`, and the access token to reach it: the
    /// one this machine's peers were last issued, when the central still
    /// takes it; else one its secret (read from RIDE_SECRET or asked for)
    /// proves for. A central that takes this machine's key is asked for
    /// nothing.
    pub(crate) async fn sign_in(
        typed: &str,
    ) -> Result<(Option<String>, Option<String>), Box<dyn std::error::Error>> {
        let url = ride_kernel::normalize_locator(typed)?;
        match ride_kernel::probe(&url, None).await {
            Ok(_) => return Ok((Some(url), None)),
            Err(e) if e.is_unauthorized() => {}
            Err(e) => return Err(e.reason().into()),
        }
        let home = ride_kernel::RidePaths::default().root().to_path_buf();
        if let Some(token) = ride_kernel::auth::stored_token(&home, &url) {
            match ride_kernel::probe(&url, Some(&token)).await {
                Ok(_) => return Ok((Some(url), Some(token))),
                Err(e) if e.is_unauthorized() => {}
                Err(e) => return Err(e.reason().into()),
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
        let peer = ride_kernel::MqClient::for_home(None, &paths)?;
        let raw = peer
            .request_targeted(
                ride_kernel::KERNEL_CONFIG_RELOAD_CHANNEL,
                None,
                b"{}".to_vec(),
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

    async fn central(args: CentralArgs) -> Result<(), Box<dyn std::error::Error>> {
        let bind = resolve_central_bind(&args);
        let home = args
            .home
            .unwrap_or_else(|| ride_kernel::RidePaths::default().root().to_path_buf());
        let config = ride_kernel::KernelConfig::central_from_home(home.clone())?
            .with_bind(bind)
            .with_exclusive_lock(true);
        let central = ride_kernel::KernelRuntime::start(config).await?;
        println!(
            "listening on {}, workspace {}",
            central.url(),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_central(args: &[&str]) -> CentralArgs {
        let cli = Cli::try_parse_from(args).expect("parse central args");
        match cli.command {
            Some(Command::Central(central)) => central,
            other => panic!("expected central subcommand, got {other:?}"),
        }
    }

    #[test]
    fn central_bind_defaults_and_overrides() {
        assert_eq!(
            resolve_central_bind(&parse_central(&["ride", "central"])),
            "0.0.0.0:17433".parse().unwrap()
        );
        assert_eq!(
            resolve_central_bind(&parse_central(&[
                "ride",
                "central",
                "--bind",
                "127.0.0.1",
                "--port",
                "18080",
            ])),
            "127.0.0.1:18080".parse().unwrap()
        );
    }
}
