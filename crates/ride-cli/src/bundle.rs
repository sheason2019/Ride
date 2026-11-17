//! `ride bundle …`: install, switch, and remove code bundles from a terminal.
//!
//! This is the primary door for the install surface, because it is the one
//! place that can ask a question and wait for an answer: a bundle that declares
//! `host_fs` must be approved item by item, and approval is the user's, not a
//! default. The `/bundle` slash command reaches the same endpoints from inside
//! a conversation; the CLI is what covers the case where no conversation is
//! open.
//!
//! Every call goes through the daemon (`KernelClient`), never to a port
//! directly: the daemon's routing, authentication, and reconnection are what a
//! client here already has.

use std::io::{IsTerminal, Write};
use std::path::PathBuf;

use clap::{Args, Subcommand};
use ride_kernel::{KernelClient, RidePaths};
use serde_json::Value;

#[derive(Debug, Args)]
pub struct BundleArgs {
    /// Daemon to talk to [default: this machine's, or 127.0.0.1:17433]
    #[arg(long, global = true, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    url: Option<String>,

    /// That daemon's workspace home, when it is not `~/.ride`. A session is
    /// signed with this home's key, so a daemon started with `--home` needs its
    /// own home here to be talked to at all
    #[arg(long, global = true)]
    home: Option<std::path::PathBuf>,

    #[command(subcommand)]
    command: BundleCommand,
}

#[derive(Debug, Subcommand)]
enum BundleCommand {
    /// Every installed bundle, and whether it is running
    List,
    /// Install (or upgrade) the code bundle in a zip
    Install {
        /// The bundle's zip: `bundle.json` plus its wasm
        path: PathBuf,
        /// Approve one dangerous permission; repeatable
        #[arg(long = "approve", value_parser = parse_permission)]
        approve: Vec<String>,
        /// Approve everything the bundle declares. Only with a non-interactive
        /// stdin, so a pipe cannot grant a capability silently
        #[arg(long)]
        yes: bool,
        /// Install and leave it off, approving nothing yet
        #[arg(long)]
        no_mount: bool,
    },
    /// Switch an installed bundle on
    Enable { name: String },
    /// Switch an installed bundle off, keeping its data
    Disable { name: String },
    /// Remove an installed bundle's code, keeping its data unless `--purge`
    Remove {
        name: String,
        /// Delete the bundle's data as well
        #[arg(long)]
        purge: bool,
    },
}

/// The four permissions a manifest may declare, spelled as the manifest spells
/// them. A typo is refused here rather than arriving at the daemon as a name it
/// cannot map.
fn parse_permission(name: &str) -> Result<String, String> {
    match name {
        "host_fs" | "host_exec" | "host_env" | "host_net" => Ok(name.to_string()),
        other => Err(format!(
            "`{other}` is not a dangerous permission: host_fs, host_exec, host_env, host_net"
        )),
    }
}

/// One line per dangerous permission, saying what it grants. The cost of these
/// differs by orders of magnitude, which is why approval is item by item.
fn describe(permission: &str) -> &'static str {
    match permission {
        "host_fs" => "read and write the host filesystem (the real root, as /host)",
        "host_exec" => "run host processes (bash, stdio)",
        "host_env" => "read host environment variables",
        "host_net" => "reach the network",
        _ => "unknown permission",
    }
}

impl BundleArgs {
    pub async fn run(self) -> Result<(), Box<dyn std::error::Error>> {
        // A session is signed with the key of the home the client was built
        // for, and the daemon verifies it with its own: pointing at a daemon
        // under another `--home` therefore means naming that home too.
        let paths = self
            .home
            .clone()
            .map(RidePaths::new)
            .unwrap_or_default();
        let client = match self.url {
            Some(typed) => {
                let url = ride_kernel::daemon_url(&typed)?;
                KernelClient::with_files(paths, url)
            }
            None => KernelClient::connect(None),
        };
        match self.command {
            BundleCommand::List => {
                print_bundles(&client.bundles().await?);
                Ok(())
            }
            BundleCommand::Install {
                path,
                approve,
                yes,
                no_mount,
            } => install(&client, &path, approve, yes, no_mount).await,
            BundleCommand::Enable { name } => {
                print_report(&client.bundles_set_enabled(&name, true).await?);
                Ok(())
            }
            BundleCommand::Disable { name } => {
                print_report(&client.bundles_set_enabled(&name, false).await?);
                Ok(())
            }
            BundleCommand::Remove { name, purge } => {
                let value = client.bundles_remove(&name, purge).await?;
                println!(
                    "removed {}{}",
                    value
                        .get("removed")
                        .and_then(Value::as_str)
                        .unwrap_or(&name),
                    if purge {
                        ", data and all"
                    } else {
                        ", its data kept"
                    }
                );
                Ok(())
            }
        }
    }
}

async fn install(
    client: &KernelClient,
    path: &PathBuf,
    mut approve: Vec<String>,
    yes: bool,
    no_mount: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let zip = std::fs::read(path)?;
    // Installing with an approval nobody typed is a decision, so it is only
    // allowed when nothing is watching: a pipe may pass `--yes`, a person is
    // asked. Installing with nothing approved is always fine: the bundle lands
    // and does not run, which is the state approval starts from.
    let interactive = std::io::stdin().is_terminal();
    if yes && interactive {
        return Err(
            "`--yes` approves every declared permission; run it with a non-interactive stdin, or name them with `--approve`"
                .into(),
        );
    }
    if no_mount {
        approve.clear();
    }
    if interactive && approve.is_empty() && !no_mount {
        // Ask what the bundle wants before granting anything: install it with
        // nothing approved, read back what is pending, then ask.
        let report = client.bundles_install(zip.clone(), &[]).await?;
        let pending = pending_of(&report);
        if pending.is_empty() {
            print_report(&report);
            return Ok(());
        }
        println!(
            "{} {} asks for:",
            report
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("this bundle"),
            report.get("version").and_then(Value::as_str).unwrap_or("")
        );
        for permission in &pending {
            println!("  {permission:<10} {}", describe(permission));
        }
        print!("Grant these? The bundle stays installed and off without them. [y/N] ");
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            print_report(&report);
            return Ok(());
        }
        approve = pending;
        let report = client.bundles_install(zip, &approve).await?;
        print_report(&report);
        return Ok(());
    }
    // `--yes` with a non-interactive stdin: every permission the bundle
    // declares is approved, and the report says so rather than granting it
    // quietly.
    if yes {
        let report = client.bundles_install(zip.clone(), &[]).await?;
        approve = pending_of(&report);
        if !approve.is_empty() {
            eprintln!("approving without asking: {}", approve.join(", "));
            let report = client.bundles_install(zip, &approve).await?;
            print_report(&report);
            return Ok(());
        }
        print_report(&report);
        return Ok(());
    }
    print_report(&client.bundles_install(zip, &approve).await?);
    Ok(())
}

fn pending_of(report: &Value) -> Vec<String> {
    report
        .get("pending")
        .and_then(Value::as_array)
        .map(|pending| {
            pending
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn print_report(report: &Value) {
    let name = report
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("bundle");
    let version = report.get("version").and_then(Value::as_str).unwrap_or("");
    let enabled = report
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    println!(
        "{name} {version}: {}",
        if enabled {
            "running"
        } else {
            "installed, not running"
        }
    );
    let pending = pending_of(report);
    if !pending.is_empty() {
        println!("  waiting for approval: {}", pending.join(", "));
        for permission in &pending {
            println!("    {permission:<10} {}", describe(permission));
        }
        println!("  `ride bundle install <zip> --approve <permission>` grants one");
    }
    if let Some(warnings) = report.get("warnings").and_then(Value::as_array) {
        for warning in warnings {
            println!("  warning: {}", warning.as_str().unwrap_or_default());
        }
    }
}

fn print_bundles(list: &Value) {
    let Some(bundles) = list.as_array() else {
        println!("{list}");
        return;
    };
    if bundles.is_empty() {
        println!("no bundles installed");
        return;
    }
    for bundle in bundles {
        let name = bundle.get("name").and_then(Value::as_str).unwrap_or("");
        let version = bundle.get("version").and_then(Value::as_str).unwrap_or("");
        let enabled = bundle
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let approved = bundle
            .get("approved")
            .and_then(Value::as_array)
            .map(|approved| {
                approved
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
        println!(
            "{name:<24} {version:<10} {:<10} approved: {}",
            if enabled { "enabled" } else { "disabled" },
            if approved.is_empty() {
                "none"
            } else {
                &approved
            }
        );
        if let Some(error) = bundle.get("last_error").and_then(Value::as_str) {
            println!("  last error: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_permission_a_manifest_could_declare_is_accepted() {
        for name in ["host_fs", "host_exec", "host_env", "host_net"] {
            assert_eq!(parse_permission(name).expect(name), name);
        }
        assert!(parse_permission("host_disk").is_err());
    }

    #[test]
    fn pending_is_read_from_the_report_without_inventing_any() {
        let report = serde_json::json!({
            "name": "hello-bundle",
            "version": "0.1.0",
            "enabled": false,
            "pending": ["host_fs", "host_exec"],
        });
        assert_eq!(pending_of(&report), vec!["host_fs", "host_exec"]);
        assert!(pending_of(&serde_json::json!({})).is_empty());
    }
}
