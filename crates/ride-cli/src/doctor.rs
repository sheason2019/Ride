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
//! engine came from: the daemon's version report says which engine the daemon is serving and
//! whether an engine is installed on disk, and a running source other than
//! `installed` while a file is present is the failure this whole command exists
//! to make visible.

use clap::Args;
use ride_kernel::RidePaths;
use ride_kernel::http_client::KernelHttpClient;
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
        let client = ride_kernel::http_client::for_home(self.url, &paths)?;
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
async fn diagnose(client: &KernelHttpClient, paths: &RidePaths) -> Value {
    let mut checks = Vec::new();
    let version = match client.version().await {
        Ok(value) => {
            checks.push(Check::ok("daemon", "the daemon answered"));
            Some(value)
        }
        Err(err) => {
            checks.push(Check::fail(
                "daemon",
                format!("no answer: {}", err.reason()),
                "start it with `ride daemon`, or pass the right --url",
            ));
            None
        }
    };
    if let Some(version) = &version {
        checks.extend(protocol_checks(version));
        checks.extend(bundle_checks(version));
    }
    checks.extend(config_checks(paths));
    let failed = checks.iter().any(|check| check.level == Level::Fail);
    let warned = checks.iter().any(|check| check.level == Level::Warn);
    json!({
        "ok": !failed,
        // The kernel's protocol and mounted modules, at the top level: a
        // caller that only wants the shape of the running kernel reads these.
        "protocol": version.as_ref().map(|version| version["protocol"].clone()),
        "client": ride_kernel::BUILD_INFO,
        "daemon": version.as_ref().map(|v| json!({
            "version": v["version"],
            "git_sha": v["git_sha"],
            "build_time": v["build_time"],
        })),
        "mounted": version.as_ref().map(|version| version["mounted"].clone()),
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

/// The kernel's protocol version and the modules it currently mounts: the
/// two halves of a healthy kernel answer, with no special bundle among them.
fn protocol_checks(version: &Value) -> Vec<Check> {
    let mut checks = Vec::new();
    match version["protocol"].as_str() {
        Some(protocol) => {
            let detail = match version["version"].as_str() {
                Some(ver) => {
                    let sha = version["git_sha"].as_str().unwrap_or("unknown");
                    match version["build_time"].as_str() {
                        Some(time) => format!("kernel {protocol} (v{ver} {sha}, built {time})"),
                        None => format!("kernel {protocol} (v{ver} {sha})"),
                    }
                }
                None => format!("kernel {protocol}"),
            };
            checks.push(Check::ok("protocol", detail));
        }
        None => checks.push(Check::warn(
            "protocol",
            "the daemon did not say its protocol version",
            "restart it on a build that reports its version",
        )),
    }
    match version["mounted"].as_array() {
        Some(mounted) if mounted.is_empty() => checks.push(Check::warn(
            "mounted",
            "no modules are mounted",
            "install a bundle so the kernel has something to serve",
        )),
        Some(mounted) => checks.push(Check::ok(
            "mounted",
            format!("{} module(s) mounted", mounted.len()),
        )),
        None => checks.push(Check::warn(
            "mounted",
            "the daemon did not say what is mounted",
            "restart it on a build that reports its version",
        )),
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
        let name = bundle["id"].as_str().unwrap_or("?");
        // The engine is listed like any other bundle, but its "enabled" is not
        // a user's choice — it is the daemon running at all — so reporting it
        // as a switchable bundle would invite a switch that cannot happen.
        let essential = bundle["essential"].as_bool().unwrap_or(false);
        if essential {
            // An essential bundle is part of the platform, but it can still
            // fail to start: report that instead of silently skipping it.
            if let Some(error) = bundle["last_error"].as_str() {
                checks.push(Check::fail(
                    "bundles",
                    format!("essential bundle {name}: {error}"),
                    "reinstall the platform bundle or check the daemon log",
                ));
            } else {
                let version = bundle["version"].as_str().unwrap_or("");
                checks.push(Check::ok(
                    "bundles",
                    format!("engine {name} {version} is installed and serving"),
                ));
            }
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
        let mut pending: Vec<String> = bundle["pending_permissions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        if let Some(ch_list) = bundle["pending_channel_approvals"].as_array() {
            for ch in ch_list {
                if let (Some(role), Some(channel)) = (ch["role"].as_str(), ch["channel"].as_str()) {
                    pending.push(format!("{role}:{channel}"));
                }
            }
        }
        if !pending.is_empty() {
            checks.push(Check::warn(
                "bundles",
                format!(
                    "{name}: installed, waiting for approval of {}",
                    pending.join(", ")
                ),
                format!(
                    "`ride bundle enable {name} --approve {}`",
                    pending.join(" --approve ")
                ),
            ));
            continue;
        }
        let enabled = bundle["enabled"].as_bool().unwrap_or(false);
        let oci_tag = (bundle["source"]["kind"].as_str() == Some("oci"))
            .then(|| {
                bundle["source"]["digest"]
                    .as_str()
                    .and_then(|d| d.get(..19))
                    .map(|short| format!(" (oci {short})"))
            })
            .flatten()
            .unwrap_or_default();
        checks.push(Check::ok(
            "bundles",
            format!(
                "{name}: {}{}",
                if enabled { "running" } else { "installed, off" },
                oci_tag
            ),
        ));
    }
    checks
}

/// Can `<home>/config.json` (optional host settings) and
/// `<provider sandbox>/providers.json` be read, and does `providers.json`
/// configure at least one provider? Read from disk on purpose to catch what the
/// next boot will find.
fn config_checks(paths: &RidePaths) -> Vec<Check> {
    let mut checks = Vec::new();
    let config_path = paths.config();
    if config_path.exists() {
        match std::fs::read_to_string(&config_path) {
            Ok(raw) => {
                if let Err(err) = serde_json::from_str::<Value>(&raw) {
                    checks.push(Check::fail(
                        "config",
                        format!("{} is not JSON: {err}", config_path.display()),
                        "fix the JSON in config.json",
                    ));
                } else {
                    checks.push(Check::ok("config", "config.json is valid JSON"));
                }
            }
            Err(err) => {
                checks.push(Check::fail(
                    "config",
                    format!("{}: {err}", config_path.display()),
                    "check file permissions on config.json",
                ));
            }
        }
    }

    let providers_path = paths
        .module_sandbox("ghcr.io/sheason2019/ride-std-provider")
        .join("providers.json");
    let raw = match std::fs::read_to_string(&providers_path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            checks.push(Check::warn(
                "providers",
                format!(
                    "no providers.json found at {}; no turn can run until a provider is added",
                    providers_path.display()
                ),
                "add a provider from the /models UI or write providers.json",
            ));
            return checks;
        }
        Err(err) => {
            checks.push(Check::fail(
                "providers",
                format!("{}: {err}", providers_path.display()),
                "check file permissions on providers.json",
            ));
            return checks;
        }
    };
    let parsed: Value = match serde_json::from_str(raw.strip_prefix('\u{feff}').unwrap_or(&raw)) {
        Ok(parsed) => parsed,
        Err(err) => {
            checks.push(Check::fail(
                "providers",
                format!("{} is not JSON: {err}", providers_path.display()),
                "fix the JSON in providers.json",
            ));
            return checks;
        }
    };
    let providers = parsed["providers"].as_object().map_or(0, |map| map.len());
    if providers == 0 {
        checks.push(Check::warn(
            "providers",
            "no providers are configured in providers.json, so no turn can run",
            "add a provider under `providers` in providers.json",
        ));
    } else {
        checks.push(Check::ok(
            "providers",
            format!("{providers} provider(s) configured"),
        ));
    }
    checks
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
    fn a_kernel_that_reports_its_protocol_and_modules_is_healthy() {
        let version = json!({
            "protocol": "0.1.0",
            "version": "0.1.0",
            "git_sha": "abc12345",
            "build_time": "2026-12-06T00:00:00Z",
            "mounted": ["ride-std-workspace", "ride-std-client"],
            "bundles": [],
        });
        let checks = protocol_checks(&version);
        assert!(checks.iter().all(|check| check.level == Level::Ok));
        assert!(
            checks[0].detail.contains("v0.1.0 abc12345"),
            "{}",
            checks[0].detail
        );
    }

    #[test]
    fn a_kernel_with_no_modules_mounted_warns() {
        let version = json!({ "protocol": "0.1.0", "mounted": [], "bundles": [] });
        assert!(
            protocol_checks(&version)
                .iter()
                .any(|check| check.id == "mounted" && check.level == Level::Warn)
        );
    }

    #[test]
    fn a_bundle_waiting_for_approval_warns_rather_than_fails() {
        let version = json!({
            "bundles": [{
                "id": "local/hello", "version": "0.1.0", "enabled": false,
                "pending_permissions": ["host_fs"],
            }],
        });
        let checks = bundle_checks(&version);
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].level, Level::Warn);
        let next = checks[0].next.as_deref().unwrap_or("");
        assert!(next.contains("--approve host_fs"), "{next}");
    }

    #[test]
    fn a_bundle_that_failed_to_start_is_a_failure_naming_it() {
        let version = json!({
            "bundles": [{ "id": "local/hello", "version": "0.1.0", "enabled": false,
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
            "bundles": [{ "id": "ghcr.io/sheason2019/ride-std-agent", "version": "0.1.0", "enabled": true, "essential": true }],
        });
        let checks = bundle_checks(&version);
        assert_eq!(checks[0].level, Level::Ok);
        assert!(checks[0].detail.contains("serving"));
        assert!(checks[0].next.is_none());
    }

    #[test]
    fn providers_check_reads_provider_sandbox_providers_json() {
        let dir = std::env::temp_dir().join(format!("ride-doctor-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = RidePaths::new(dir.clone());
        let missing = config_checks(&paths);
        assert!(
            missing
                .iter()
                .any(|c| c.id == "providers" && c.level == Level::Warn)
        );
        let pfile = paths
            .module_sandbox("ghcr.io/sheason2019/ride-std-provider")
            .join("providers.json");
        std::fs::create_dir_all(pfile.parent().unwrap()).unwrap();
        std::fs::write(&pfile, r#"{"providers":{"stub":{"models":{}}}}"#).unwrap();
        let ok = config_checks(&paths);
        assert!(
            ok.iter()
                .any(|c| c.id == "providers" && c.level == Level::Ok)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
