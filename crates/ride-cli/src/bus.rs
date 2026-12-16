//! `ride bus …`: inspect the daemon's resolved bus topology and manage explicit
//! `(channel, role)` module ordering overrides.

use clap::{Args, Subcommand};
use ride_kernel::{BusTopology, ListenRole, RidePaths};

#[derive(Debug, Args)]
pub struct BusArgs {
    /// Daemon to talk to [default: this machine's, or 127.0.0.1:17433]
    #[arg(long, global = true, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    url: Option<String>,

    /// Daemon workspace home when not `~/.ride`
    #[arg(long, global = true)]
    home: Option<std::path::PathBuf>,

    #[command(subcommand)]
    command: BusCommand,
}

#[derive(Debug, Subcommand)]
enum BusCommand {
    /// Print the daemon's resolved channel routing topology and waiting modules
    Topology {
        /// Output raw JSON
        #[arg(long)]
        json: bool,
    },
    /// Set or clear explicit ordering for a `(channel, role)` stage
    Order {
        /// Channel name (e.g. `ride-std::ext::prompt-ingest`)
        channel: String,
        /// Listen role (`aspect`, `override`, `default`, `contributor`, `projector`, `observer`)
        role: String,
        /// Ordered qualified module names (`<bundle>/<module>`)
        modules: Vec<String>,
        /// Clear any saved override order for `(channel, role)`
        #[arg(long)]
        clear: bool,
    },
}

impl BusArgs {
    pub async fn run(self) -> Result<(), Box<dyn std::error::Error>> {
        let paths = self.home.clone().map(RidePaths::new).unwrap_or_default();
        let client = ride_kernel::http_client::for_home(self.url, &paths)?;
        match self.command {
            BusCommand::Topology { json } => {
                let topo = client.bundles_topology().await?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&topo)?);
                } else {
                    print_topology(&topo);
                }
            }
            BusCommand::Order {
                channel,
                role,
                modules,
                clear,
            } => {
                let parsed_role = ListenRole::parse(&role)?;
                let order_modules = if clear {
                    Vec::new()
                } else {
                    if modules.is_empty() {
                        return Err(
                            "pass one or more `<bundle>/<module>` names, or `--clear`".into()
                        );
                    }
                    modules
                };
                let topo = client
                    .bundles_set_bus_order(&channel, parsed_role, &order_modules)
                    .await?;
                if clear {
                    println!("cleared bus order override for `{channel}` ({role})");
                } else {
                    println!(
                        "set bus order for `{channel}` ({role}): {}",
                        order_modules.join(", ")
                    );
                }
                print_topology(&topo);
            }
        }
        Ok(())
    }
}

fn print_topology(topo: &BusTopology) {
    if topo.channels.is_empty() && topo.waiting.is_empty() {
        println!("bus topology is empty");
        return;
    }
    for ch in &topo.channels {
        println!("{} [{}]", ch.channel, ch.mode.as_str());
        for step in &ch.steps {
            let state = if step.active { "active" } else { "inactive" };
            println!(
                "  - {}/{} (role={}, prio={}, {state})",
                step.bundle,
                step.module,
                step.role.as_str(),
                step.priority
            );
        }
        for warn in &ch.warnings {
            println!("  ! warning: {warn}");
        }
    }
    if !topo.waiting.is_empty() {
        println!("waiting for required channels:");
        for w in &topo.waiting {
            println!(
                "  - {}/{} (missing: {})",
                w.bundle,
                w.module,
                w.missing_requires.join(", ")
            );
        }
    }
}
