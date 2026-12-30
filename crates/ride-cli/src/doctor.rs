//! `ride doctor`: is this central well, said in a shape an agent can act on.
//!
//! The caller of this is often a program that just changed something — installed
//! a module, replaced the engine, edited config.json — and now has to decide
//! whether to go on or back out. A paragraph of prose would leave it guessing,
//! so every check answers with a level out of three (`ok`, `warn`, `fail`), one
//! sentence naming what it saw, and the JSON keeps the same shape as the printed
//! lines. The exit code carries the same verdict for a caller that only reads
//! that: 0 when nothing failed, 1 when something did.
//!
//! What it does *not* do is decide anything. It reports; the caller chooses. The
//! one thing it knows that a caller cannot easily see is where the running
//! engine came from: the central's version report says which engine the central is serving and
//! whether an engine is installed on disk, and a running source other than
//! `installed` while a file is present is the failure this whole command exists
//! to make visible.

use clap::Args;
use ride_kernel::{ModuleRpcExt, RidePaths, ZenohRpc};
use serde_json::{Value, json};

#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// Central to check [default: this machine's, or 127.0.0.1:17433]
    #[arg(long, global = true, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    url: Option<String>,

    /// That central's workspace home, when it is not `~/.ride`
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
        let peer = ride_kernel::ZenohRpc::for_home(self.url, &paths)?;
        let report = diagnose(&peer, &paths).await;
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
/// learns more from "the central did not answer, and here is what the disk says"
/// than from one error.
async fn diagnose(peer: &ZenohRpc, paths: &RidePaths) -> Value {
    let mut checks = Vec::new();
    let version = match peer.version().await {
        Ok(value) => {
            checks.push(Check::ok("central", "the central answered"));
            Some(value)
        }
        Err(err) => {
            checks.push(Check::fail(
                "central",
                format!("no answer: {}", err.reason()),
                "start it with `ride central`, or pass the right --url",
            ));
            None
        }
    };
    if let Some(version) = &version {
        checks.extend(protocol_checks(version));
        checks.extend(module_checks(version));
    }
    checks.extend(config_checks(paths));
    let failed = checks.iter().any(|check| check.level == Level::Fail);
    let warned = checks.iter().any(|check| check.level == Level::Warn);
    json!({
        "ok": !failed,
        // The kernel's protocol and mounted modules, at the top level: a
        // caller that only wants the shape of the running kernel reads these.
        "protocol": version.as_ref().map(|version| version["protocol"].clone()),
        "peer": ride_kernel::BUILD_INFO,
        "central": version.as_ref().map(|v| json!({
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
/// two halves of a healthy kernel answer, with no special module among them.
fn protocol_checks(version: &Value) -> Vec<Check> {
    protocol_checks_for(version, ride_kernel::PROTOCOL_VERSION)
}

fn protocol_checks_for(version: &Value, local_protocol: &str) -> Vec<Check> {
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
            match ride_kernel::kernel_protocol_mismatch_warning(protocol, local_protocol) {
                None => checks.push(Check::ok("protocol", detail)),
                Some(mismatch) => checks.push(Check::warn(
                    "protocol",
                    format!("{detail}; {mismatch}"),
                    "upgrade local CLI or Central so both speak the same kernel protocol",
                )),
            }
        }
        None => checks.push(Check::warn(
            "protocol",
            "the central did not say its protocol version",
            "restart it on a build that reports its version",
        )),
    }
    match version["mounted"].as_array() {
        Some(mounted) if mounted.is_empty() => checks.push(Check::warn(
            "mounted",
            "no modules are mounted",
            "install a module so the kernel has something to serve",
        )),
        Some(mounted) => checks.push(Check::ok(
            "mounted",
            format!("{} module(s) mounted", mounted.len()),
        )),
        None => checks.push(Check::warn(
            "mounted",
            "the central did not say what is mounted",
            "restart it on a build that reports its version",
        )),
    }
    checks
}

/// What each installed module's record says, and whether that matches what the
/// kernel says is mounted. The kernel corrects `enabled` to what is really on
/// the table before it answers, so a record that says one thing and a listing
/// that says another is the sign of a module that never mounted.
fn module_checks(version: &Value) -> Vec<Check> {
    module_checks_for(
        version,
        ride_kernel::PROTOCOL_VERSION,
        ride_kernel::BUILD_INFO.version,
    )
}

fn module_checks_for(version: &Value, local_protocol: &str, local_version: &str) -> Vec<Check> {
    let Some(modules) = version["modules"].as_array() else {
        return vec![Check::warn(
            "modules",
            "the central did not list its modules",
            "the install surface answered with something other than a list",
        )];
    };
    if modules.is_empty() {
        return vec![Check::ok("modules", "no code modules installed")];
    }
    let mut checks = Vec::new();
    for module in modules {
        let name = module["id"].as_str().unwrap_or("?");
        // The engine is listed like any other module, but its "enabled" is not
        // a user's choice — it is the central running at all — so reporting it
        // as a switchable module would invite a switch that cannot happen.
        let essential = module["essential"].as_bool().unwrap_or(false);
        let enabled = module["enabled"].as_bool().unwrap_or(false);
        let contract_warnings: Vec<String> = module["warnings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        let compat_warnings = if essential || enabled {
            let shells = module["shells"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(k, v)| v.as_str().map(|req| (k.as_str(), req)));
            ride_kernel::module_compatibility_warnings(
                module["protocol"].as_str(),
                shells,
                local_protocol,
                &["cli", "ratatui"],
                local_version,
            )
        } else {
            Vec::new()
        };
        if essential {
            // An essential module is part of the platform, but it can still
            // fail to start or drift in contract: report that instead of skipping.
            if let Some(error) = module["last_error"].as_str() {
                checks.push(Check::fail(
                    "modules",
                    format!("essential module {name}: {error}"),
                    "reinstall the platform module or check the central log",
                ));
            } else if let Some(warn_check) =
                module_warning_check(name, true, &contract_warnings, &compat_warnings)
            {
                checks.push(warn_check);
            } else {
                let version = module["version"].as_str().unwrap_or("");
                checks.push(Check::ok(
                    "modules",
                    format!("engine {name} {version} is installed and serving"),
                ));
            }
            continue;
        }
        if let Some(error) = module["last_error"].as_str() {
            checks.push(Check::fail(
                "modules",
                format!("{name}: {error}"),
                format!("`ride module disable {name}`, or install it again"),
            ));
            continue;
        }
        let pending: Vec<String> = module["pending_permissions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        if !pending.is_empty() {
            checks.push(Check::warn(
                "modules",
                format!(
                    "{name}: installed, waiting for approval of {}",
                    pending.join(", ")
                ),
                format!(
                    "`ride module enable {name} --approve {}`",
                    pending.join(" --approve ")
                ),
            ));
            continue;
        }
        if let Some(warn_check) =
            module_warning_check(name, enabled, &contract_warnings, &compat_warnings)
        {
            checks.push(warn_check);
            continue;
        }
        let oci_tag = (module["source"]["kind"].as_str() == Some("oci"))
            .then(|| {
                module["source"]["digest"]
                    .as_str()
                    .and_then(|d| d.get(..19))
                    .map(|short| format!(" (oci {short})"))
            })
            .flatten()
            .unwrap_or_default();
        checks.push(Check::ok(
            "modules",
            format!(
                "{name}: {}{}",
                if enabled { "running" } else { "installed, off" },
                oci_tag
            ),
        ));
    }
    checks
}

fn module_warning_check(
    name: &str,
    running: bool,
    contract_warnings: &[String],
    compat_warnings: &[String],
) -> Option<Check> {
    if contract_warnings.is_empty() && compat_warnings.is_empty() {
        return None;
    }
    let state = if running { "running" } else { "installed, off" };
    match (contract_warnings.is_empty(), compat_warnings.is_empty()) {
        (false, true) => Some(Check::warn(
            "modules",
            format!(
                "{name}: {state} with contract warning(s): {}",
                contract_warnings.join("; ")
            ),
            format!("upgrade `{name}` or its channel authority so their AsyncAPI schemas match"),
        )),
        (true, false) => Some(Check::warn(
            "modules",
            format!(
                "{name}: {state} with compatibility warning(s): {}",
                compat_warnings.join("; ")
            ),
            format!("upgrade local CLI/TUI or align `{name}` with your shell/kernel version"),
        )),
        (false, false) => {
            let combined: Vec<&str> = contract_warnings
                .iter()
                .chain(compat_warnings.iter())
                .map(String::as_str)
                .collect();
            Some(Check::warn(
                "modules",
                format!(
                    "{name}: {state} with contract and compatibility warning(s): {}",
                    combined.join("; ")
                ),
                format!(
                    "upgrade `{name}`, its channel authority, or local CLI/TUI so schemas and versions align"
                ),
            ))
        }
        (true, true) => None,
    }
}

/// Can `<home>/config.json` be read as JSON, and does its `providers` section
/// configure at least one provider? Read from disk on purpose to catch what the
/// next boot will find.
fn config_checks(paths: &RidePaths) -> Vec<Check> {
    let mut checks = Vec::new();
    let config_path = paths.config();
    let raw = match std::fs::read_to_string(&config_path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            checks.push(Check::warn(
                "providers",
                format!(
                    "no config.json found at {}; no turn can run until a provider is added",
                    config_path.display()
                ),
                "add a provider from the /models UI or write config.json",
            ));
            return checks;
        }
        Err(err) => {
            checks.push(Check::fail(
                "config",
                format!("{}: {err}", config_path.display()),
                "check file permissions on config.json",
            ));
            return checks;
        }
    };
    let parsed: Value = match serde_json::from_str(raw.strip_prefix('\u{feff}').unwrap_or(&raw)) {
        Ok(parsed) => {
            checks.push(Check::ok("config", "config.json is valid JSON"));
            parsed
        }
        Err(err) => {
            checks.push(Check::fail(
                "config",
                format!("{} is not JSON: {err}", config_path.display()),
                "fix the JSON in config.json",
            ));
            return checks;
        }
    };
    let providers = parsed["providers"].as_object().map_or(0, |map| map.len());
    if providers == 0 {
        checks.push(Check::warn(
            "providers",
            "no providers are configured in config.json, so no turn can run",
            "add a provider under `providers` in config.json",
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
            "protocol": ride_kernel::PROTOCOL_VERSION,
            "version": "0.1.2",
            "git_sha": "abc12345",
            "build_time": "2026-12-06T00:00:00Z",
            "mounted": ["ride-std-workspace", "ride-std-peer"],
            "modules": [],
        });
        let checks = protocol_checks(&version);
        assert!(checks.iter().all(|check| check.level == Level::Ok));
        assert!(
            checks[0].detail.contains("v0.1.2 abc12345"),
            "{}",
            checks[0].detail
        );
    }

    #[test]
    fn a_protocol_mismatch_between_central_and_local_warns() {
        let version = json!({
            "protocol": "0.2.0",
            "version": "0.2.0",
            "git_sha": "deadbeef",
            "mounted": ["ride-std-agent"],
            "modules": [],
        });
        let checks = protocol_checks_for(&version, "0.1.2");
        let proto = checks.iter().find(|c| c.id == "protocol").unwrap();
        assert_eq!(proto.level, Level::Warn);
        assert!(proto.detail.contains("0.2.0") && proto.detail.contains("0.1.2"));
    }

    #[test]
    fn a_module_with_unsatisfied_shell_requirement_warns_without_failing() {
        let version = json!({
            "modules": [{
                "id": "ghcr.io/sheason2019/ride-std-chat",
                "version": "0.2.0",
                "protocol": "0.1.2",
                "shells": { "ratatui": "^0.2.0" },
                "enabled": true
            }],
        });
        let checks = module_checks_for(&version, "0.1.2", "0.1.2-rc.2");
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].level, Level::Warn);
        assert!(
            checks[0].detail.contains("compatibility warning")
                && !checks[0].detail.contains("contract warning")
                && checks[0].detail.contains("ratatui")
                && checks[0].detail.contains("^0.2.0"),
            "{}",
            checks[0].detail
        );
        let next = checks[0].next.as_deref().unwrap_or("");
        assert!(
            !next.contains("AsyncAPI") && next.contains("shell/kernel version"),
            "{next}"
        );
    }

    #[test]
    fn a_disabled_module_with_unsatisfied_shell_requirement_is_not_reported_as_running() {
        let version = json!({
            "modules": [{
                "id": "ghcr.io/acme/optional-ui",
                "version": "0.2.0",
                "protocol": "0.1.2",
                "shells": { "ratatui": "^0.2.0" },
                "enabled": false
            }],
        });
        let checks = module_checks_for(&version, "0.1.2", "0.1.2-rc.2");
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].level, Level::Ok);
        assert!(
            checks[0].detail.contains("installed, off") && !checks[0].detail.contains("running"),
            "{}",
            checks[0].detail
        );
    }

    #[test]
    fn a_kernel_with_no_modules_mounted_warns() {
        let version = json!({ "protocol": "0.1.0", "mounted": [], "modules": [] });
        assert!(
            protocol_checks(&version)
                .iter()
                .any(|check| check.id == "mounted" && check.level == Level::Warn)
        );
    }

    #[test]
    fn a_module_waiting_for_approval_warns_rather_than_fails() {
        let version = json!({
            "modules": [{
                "id": "local/hello", "version": "0.1.0", "enabled": false,
                "pending_permissions": ["kernel/host/fs"],
            }],
        });
        let checks = module_checks(&version);
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].level, Level::Warn);
        let next = checks[0].next.as_deref().unwrap_or("");
        assert!(next.contains("--approve kernel/host/fs"), "{next}");
    }

    #[test]
    fn a_module_that_failed_to_start_is_a_failure_naming_it() {
        let version = json!({
            "modules": [{ "id": "local/hello", "version": "0.1.0", "enabled": false,
                          "last_error": "init failed: no such file" }],
        });
        let checks = module_checks(&version);
        assert_eq!(checks[0].level, Level::Fail);
        assert!(checks[0].detail.contains("init failed"));
    }

    #[test]
    fn the_engine_is_not_reported_as_a_switchable_module() {
        // Its "enabled" is the central running at all; there is no switch, and
        // a caller that read one would try to flip it.
        let version = json!({
            "modules": [{ "id": "ghcr.io/sheason2019/ride-std-agent", "version": "0.1.0", "enabled": true, "essential": true }],
        });
        let checks = module_checks(&version);
        assert_eq!(checks[0].level, Level::Ok);
        assert!(checks[0].detail.contains("serving"));
        assert!(checks[0].next.is_none());
    }

    #[test]
    fn a_module_with_contract_warnings_warns_without_failing() {
        let version = json!({
            "modules": [{
                "id": "local/drift",
                "version": "0.1.0",
                "enabled": true,
                "warnings": ["incompatible event schema on `agent/events/bus` with `ghcr.io/sheason2019/ride-std-agent`: missing required property `foo`"]
            }],
        });
        let checks = module_checks(&version);
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].level, Level::Warn);
        assert!(
            checks[0].detail.contains("contract warning"),
            "{}",
            checks[0].detail
        );
        assert!(
            checks[0].detail.contains("missing required property"),
            "{}",
            checks[0].detail
        );
    }

    #[test]
    fn providers_check_reads_shared_config_json() {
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
        let cfg_file = paths.config();
        std::fs::write(&cfg_file, r#"{"providers":{"stub":{"models":{}}}}"#).unwrap();
        let ok = config_checks(&paths);
        assert!(
            ok.iter()
                .any(|c| c.id == "providers" && c.level == Level::Ok)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
