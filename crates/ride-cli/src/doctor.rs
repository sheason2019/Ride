//! `ride doctor`: is this daemon well, said in a shape an agent can act on.
//!
//! The caller of this is often a program that just changed something — installed
//! a bundle, replaced the engine, edited config.json — and now has to decide
//! whether to go on or back out. A paragraph of prose would leave it guessing,
//! so every check answers with a level out of three (`ok`, `warn`, `fail`), one
//! sentence naming what it saw, and the JSON keeps the same shape as the printed
//! lines. The exit code carries the same verdict for a caller that only reads
//! that: 0 when nothing failed, 1 when something did.
//!
//! What it does *not* do is decide anything. It reports; the caller chooses. The
//! one thing it knows that a caller cannot easily see is where the running
//! engine came from: `/api/version` says which engine the daemon is serving and
//! whether an engine is installed on disk, and a running source other than
//! `installed` while a file is present is the failure this whole command exists
//! to make visible.

use clap::Args;
use ride_kernel::{KernelClient, RidePaths};
use serde_json::{Value, json};

#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// Daemon to check [default: this machine's, or 127.0.0.1:17433]
    #[arg(long, global = true, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    url: Option<String>,

    /// That daemon's workspace home, when it is not `~/.ride`
    #[arg(long, global = true)]
    home: Option<std::path::PathBuf>,

    /// Print the report as JSON. The exit code carries the verdict either way
    #[arg(long)]
    json: bool,
}

/// How much a check's finding matters. `Fail` is what makes the exit code 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Ok,
    Warn,
    Fail,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Fail => "fail",
        }
    }
}

/// One finding: what was asked, what the answer was, and what to do about it.
struct Check {
    id: &'static str,
    level: Level,
    detail: String,
    /// What a caller should try next. Only on a level that wants an action:
    /// an `ok` that suggests a fix reads like a problem.
    next: Option<String>,
}

impl Check {
    fn ok(id: &'static str, detail: impl Into<String>) -> Self {
        Self {
            id,
            level: Level::Ok,
            detail: detail.into(),
            next: None,
        }
    }

    fn warn(id: &'static str, detail: impl Into<String>, next: impl Into<String>) -> Self {
        Self {
            id,
            level: Level::Warn,
            detail: detail.into(),
            next: Some(next.into()),
        }
    }

    fn fail(id: &'static str, detail: impl Into<String>, next: impl Into<String>) -> Self {
        Self {
            id,
            level: Level::Fail,
            detail: detail.into(),
            next: Some(next.into()),
        }
    }

    fn to_json(&self) -> Value {
        match &self.next {
            Some(next) => json!({
                "id": self.id, "level": self.level.as_str(),
                "detail": self.detail, "next": next,
            }),
            None => json!({
                "id": self.id, "level": self.level.as_str(), "detail": self.detail,
            }),
        }
    }
}

impl DoctorArgs {
    pub async fn run(self) -> Result<(), Box<dyn std::error::Error>> {
        let paths = self.home.clone().map(RidePaths::new).unwrap_or_default();
        let client = match self.url {
            Some(typed) => {
                KernelClient::with_files(paths.clone(), ride_kernel::daemon_url(&typed)?)
            }
            None => KernelClient::connect(None),
        };
        let report = diagnose(&client, &paths).await;
        if self.json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            print_human(&report);
        }
        let failed = report["checks"]
            .as_array()
            .is_some_and(|checks| checks.iter().any(|check| check["level"] == "fail"));
        if failed {
            std::process::exit(1);
        }
        Ok(())
    }
}

/// Run every check and assemble the report. A check that cannot run at all
/// says so as its own finding rather than aborting the ones after it: a caller
/// learns more from "the daemon did not answer, and here is what the disk says"
/// than from one error.
async fn diagnose(client: &KernelClient, paths: &RidePaths) -> Value {
    let mut checks = Vec::new();
    let version = match client.bundle_request("GET", "/api/version", None).await {
        Ok(value) => {
            checks.push(Check::ok("daemon", "the daemon answered"));
            Some(value)
        }
        Err(err) => {
            checks.push(Check::fail(
                "daemon",
                format!("no answer: {}", err.message),
                "start it with `ride daemon`, or pass the right --url",
            ));
            None
        }
    };
    if let Some(version) = &version {
        checks.extend(engine_checks(version));
        checks.extend(bundle_checks(version));
    }
    checks.push(config_check(paths));
    let failed = checks.iter().any(|check| check.level == Level::Fail);
    let warned = checks.iter().any(|check| check.level == Level::Warn);
    json!({
        "ok": !failed,
        // The running engine and the file on disk, at the top level: a caller
        // that only wants to know whether its install took should not have to
        // parse prose out of the checks to find them. They are the same values
        // the `engine` and `engine-install` checks were built from.
        "engine": version.as_ref().map(|version| version["engine"].clone()),
        "installed": version.as_ref().map(|version| version["installed"].clone()),
        "checks": checks.iter().map(Check::to_json).collect::<Vec<_>>(),
        // The one line a caller can print to a person without reading the rest.
        "next": if !failed && !warned {
            "nothing to do".to_string()
        } else {
            checks
                .iter()
                .find_map(|check| check.next.clone())
                .unwrap_or_else(|| "read the failing check".to_string())
        },
    })
}

/// Is the daemon running the engine that is installed, or a different one?
///
/// The running engine's source and the presence of a file on disk decide it:
/// the daemon reports where it is *serving* from, and the disk says what was
/// *written*. An installed file with a running source other than `installed`
/// means it landed and nothing picked it up — the failure that looks like
/// success from the outside, so it is a `fail` with the way out named.
fn engine_checks(version: &Value) -> Vec<Check> {
    let running = &version["engine"];
    let installed = &version["installed"];
    if running.is_null() {
        return vec![Check::warn(
            "engine",
            "the daemon did not say which engine it runs",
            "this daemon predates engine reporting; restart it on this build",
        )];
    }
    let source = running["source"].as_str().unwrap_or("unknown");
    let mut checks = vec![Check::ok("engine", format!("running {source}"))];
    if installed.is_null() {
        // Nothing installed: the embedded engine is the whole answer, and it
        // is not a problem — it is the state a fresh machine starts in.
        if source != "embedded" {
            checks.push(Check::warn(
                "engine-install",
                format!("running {source} but no engine is installed under bundles/ride-std/"),
                "the copy being served is not the one an install would write",
            ));
        }
        return checks;
    }
    if source == "installed" {
        checks.push(Check::ok(
            "engine-install",
            "the installed engine is the one running",
        ));
    } else {
        checks.push(Check::fail(
            "engine-install",
            format!(
                "an engine is installed but the daemon is running {source}; the install did not take effect"
            ),
            "install the engine again, or restart the daemon so it picks the installed copy",
        ));
    }
    checks
}

/// What each installed bundle's record says, and whether that matches what the
/// kernel says is mounted. The kernel corrects `enabled` to what is really on
/// the table before it answers, so a record that says one thing and a listing
/// that says another is the sign of a bundle that never mounted.
fn bundle_checks(version: &Value) -> Vec<Check> {
    let Some(bundles) = version["bundles"].as_array() else {
        return vec![Check::warn(
            "bundles",
            "the daemon did not list its bundles",
            "the install surface answered with something other than a list",
        )];
    };
    if bundles.is_empty() {
        return vec![Check::ok("bundles", "no code bundles installed")];
    }
    let mut checks = Vec::new();
    for bundle in bundles {
        let name = bundle["name"].as_str().unwrap_or("?");
        // The engine is listed like any other bundle, but its "enabled" is not
        // a user's choice — it is the daemon running at all — so reporting it
        // as a switchable bundle would invite a switch that cannot happen.
        if name == "ride-std" {
            let version = bundle["version"].as_str().unwrap_or("");
            checks.push(Check::ok(
                "bundles",
                format!("engine {name} {version} is installed and serving"),
            ));
            continue;
        }
        if let Some(error) = bundle["last_error"].as_str() {
            checks.push(Check::fail(
                "bundles",
                format!("{name}: {error}"),
                format!("`ride bundle disable {name}`, or install it again"),
            ));
            continue;
        }
        let pending: Vec<&str> = bundle["pending"]
            .as_array()
            .map(|list| list.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if !pending.is_empty() {
            checks.push(Check::warn(
                "bundles",
                format!(
                    "{name}: installed, waiting for approval of {}",
                    pending.join(", ")
                ),
                format!("`ride bundle install <zip> --approve {}", pending.join(",")),
            ));
            continue;
        }
        let enabled = bundle["enabled"].as_bool().unwrap_or(false);
        checks.push(Check::ok(
            "bundles",
            format!(
                "{name}: {}",
                if enabled { "running" } else { "installed, off" }
            ),
        ));
    }
    checks
}

/// Can this home's config be read, and does it name anything to talk to? Read
/// from disk on purpose: a daemon serving a broken config would answer for
/// itself, and the point of checking the file is to catch what the next boot
/// will find.
fn config_check(paths: &RidePaths) -> Check {
    let path = paths.config();
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(err) => {
            return Check::fail(
                "config",
                format!("{}: {err}", path.display()),
                "write a config.json, or start the daemon once so it creates one",
            );
        }
    };
    let parsed: Value = match serde_json::from_str(&raw) {
        Ok(parsed) => parsed,
        Err(err) => {
            return Check::fail(
                "config",
                format!("{} is not JSON: {err}", path.display()),
                "fix the JSON; the next restart will not start without it",
            );
        }
    };
    let providers = parsed["providers"].as_object().map_or(0, |map| map.len());
    if providers == 0 {
        return Check::warn(
            "config",
            "no providers are configured, so no turn can run",
            "add a provider under `providers` in config.json",
        );
    }
    Check::ok("config", format!("{providers} provider(s) configured"))
}

fn print_human(report: &Value) {
    for check in report["checks"].as_array().into_iter().flatten() {
        let level = check["level"].as_str().unwrap_or("?");
        let mark = match level {
            "ok" => "ok  ",
            "warn" => "warn",
            _ => "FAIL",
        };
        println!(
            "{mark} {}: {}",
            check["id"].as_str().unwrap_or("?"),
            check["detail"].as_str().unwrap_or_default()
        );
        if let Some(next) = check["next"].as_str() {
            println!("       next: {next}");
        }
    }
    println!("\n{}", report["next"].as_str().unwrap_or_default());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_installed_engine_that_is_not_running_is_a_failure() {
        // The whole reason this command exists: the install landed, the daemon
        // kept serving what it booted with, and nothing errored.
        let version = json!({
            "engine": { "source": "embedded", "path": "" },
            "installed": { "path": "/h/x.wasm" },
            "bundles": [],
        });
        let checks = engine_checks(&version);
        assert!(
            checks
                .iter()
                .any(|check| check.id == "engine-install" && check.level == Level::Fail),
            "a daemon serving a different engine than the one installed must fail"
        );
    }

    #[test]
    fn an_installed_engine_that_is_running_passes() {
        let version = json!({
            "engine": { "source": "installed", "path": "/h/x.wasm" },
            "installed": { "path": "/h/x.wasm" },
            "bundles": [],
        });
        let checks = engine_checks(&version);
        assert!(
            checks.iter().all(|check| check.level == Level::Ok),
            "the install took, so nothing is wrong"
        );
    }

    #[test]
    fn nothing_installed_and_the_embedded_engine_running_is_fine() {
        // A fresh machine: no bundle on disk, the binary's own copy serving.
        // Reporting that as a problem would make every new install look broken.
        let version = json!({
            "engine": { "source": "embedded", "path": "" },
            "installed": null,
            "bundles": [],
        });
        assert!(
            engine_checks(&version)
                .iter()
                .all(|check| check.level == Level::Ok)
        );
    }

    #[test]
    fn a_bundle_waiting_for_approval_warns_rather_than_fails() {
        let version = json!({
            "bundles": [{
                "name": "hello", "version": "0.1.0", "enabled": false,
                "pending": ["host_fs"], "approved": [],
            }],
        });
        let checks = bundle_checks(&version);
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].level, Level::Warn);
        assert!(
            checks[0]
                .next
                .as_deref()
                .unwrap_or("")
                .contains("--approve")
        );
    }

    #[test]
    fn a_bundle_that_failed_to_start_is_a_failure_naming_it() {
        let version = json!({
            "bundles": [{ "name": "hello", "version": "0.1.0", "enabled": false,
                          "last_error": "init failed: no such file" }],
        });
        let checks = bundle_checks(&version);
        assert_eq!(checks[0].level, Level::Fail);
        assert!(checks[0].detail.contains("init failed"));
    }

    #[test]
    fn the_engine_is_not_reported_as_a_switchable_bundle() {
        // Its "enabled" is the daemon running at all; there is no switch, and
        // a caller that read one would try to flip it.
        let version = json!({
            "bundles": [{ "name": "ride-std", "version": "0.1.0", "enabled": true }],
        });
        let checks = bundle_checks(&version);
        assert_eq!(checks[0].level, Level::Ok);
        assert!(checks[0].detail.contains("serving"));
        assert!(checks[0].next.is_none());
    }
}
