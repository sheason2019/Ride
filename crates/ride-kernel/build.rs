//! Emits build provenance (`RIDE_GIT_SHA`, `RIDE_BUILD_TIME`, `RIDE_REPO_URL`)
//! for `ride-kernel`. Pure Rust stdlib only; no codegen and zero embedded artifacts.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    println!("cargo:rerun-if-env-changed=RIDE_APP_VERSION");
    println!("cargo:rerun-if-env-changed=RIDE_BUILD_FLAVOR");
    println!("cargo:rerun-if-env-changed=RIDE_BUILD_TIME");
    println!("cargo:rerun-if-env-changed=RIDE_GIT_SHA");
    println!("cargo:rerun-if-env-changed=RIDE_REPO_URL");
    println!("cargo:rerun-if-env-changed=GITHUB_SERVER_URL");
    println!("cargo:rerun-if-env-changed=GITHUB_REPOSITORY");

    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    watch_git_head(&manifest_dir);

    let app_version =
        non_empty_env("RIDE_APP_VERSION").unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    let build_flavor = resolve_build_flavor();
    let git_sha = non_empty_env("RIDE_GIT_SHA").unwrap_or_else(|| git_short_sha(&manifest_dir));
    let build_time = non_empty_env("RIDE_BUILD_TIME").unwrap_or_else(current_utc_rfc3339);
    let repo_url = resolve_repo_url();

    println!("cargo:rustc-env=RIDE_APP_VERSION={app_version}");
    println!("cargo:rustc-env=RIDE_BUILD_FLAVOR={build_flavor}");
    println!("cargo:rustc-env=RIDE_GIT_SHA={git_sha}");
    println!("cargo:rustc-env=RIDE_BUILD_TIME={build_time}");
    println!("cargo:rustc-env=RIDE_REPO_URL={repo_url}");
}

fn resolve_build_flavor() -> &'static str {
    if let Some(raw) = non_empty_env("RIDE_BUILD_FLAVOR") {
        return match raw.to_ascii_lowercase().as_str() {
            "prod" => "prod",
            "dev" => "dev",
            "debug" => "debug",
            other => {
                panic!("invalid RIDE_BUILD_FLAVOR `{other}` (expected `prod`, `dev`, or `debug`)")
            }
        };
    }
    if std::env::var("PROFILE").as_deref() == Ok("debug") {
        "debug"
    } else {
        "prod"
    }
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|val| val.trim().to_string())
        .filter(|val| !val.is_empty())
}

fn resolve_repo_url() -> String {
    let raw = non_empty_env("RIDE_REPO_URL")
        .or_else(|| {
            let repo = non_empty_env("GITHUB_REPOSITORY")?;
            let server = non_empty_env("GITHUB_SERVER_URL")
                .unwrap_or_else(|| "https://github.com".to_string());
            Some(format!(
                "{}/{}",
                server.trim_end_matches('/'),
                repo.trim_start_matches('/')
            ))
        })
        .or_else(|| non_empty_env("CARGO_PKG_REPOSITORY"))
        .unwrap_or_default();
    raw.trim_end_matches('/').to_string()
}

fn git_short_sha(dir: &Path) -> String {
    Command::new("git")
        .args(["rev-parse", "--short=8", "HEAD"])
        .current_dir(dir)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

fn watch_git_head(start: &Path) {
    let Some(dot_git) = find_git_entry(start) else {
        return;
    };
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else if let Ok(raw) = std::fs::read_to_string(&dot_git)
        && let Some(target) = raw.trim().strip_prefix("gitdir:")
    {
        let target = PathBuf::from(target.trim());
        if target.is_absolute() {
            target
        } else {
            dot_git.parent().unwrap_or(start).join(target)
        }
    } else {
        return;
    };

    let head = git_dir.join("HEAD");
    if head.is_file() {
        println!("cargo:rerun-if-changed={}", head.display());
    }
    let Ok(head_raw) = std::fs::read_to_string(&head) else {
        return;
    };
    let Some(rel_ref) = head_raw.trim().strip_prefix("ref:") else {
        return;
    };
    let rel_ref = rel_ref.trim();
    let common_dir = std::fs::read_to_string(git_dir.join("commondir"))
        .ok()
        .map(|s| {
            let p = PathBuf::from(s.trim());
            if p.is_absolute() { p } else { git_dir.join(p) }
        })
        .unwrap_or_else(|| git_dir.clone());
    let ref_file = common_dir.join(rel_ref);
    if ref_file.is_file() {
        println!("cargo:rerun-if-changed={}", ref_file.display());
    }
}

fn find_git_entry(start: &Path) -> Option<PathBuf> {
    let mut dir = Some(start);
    while let Some(cur) = dir {
        let candidate = cur.join(".git");
        if candidate.exists() {
            return Some(candidate);
        }
        dir = cur.parent();
    }
    None
}

fn current_utc_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_utc_rfc3339(secs)
}

fn format_utc_rfc3339(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    // Howard Hinnant's civil-from-days algorithm in pure integer arithmetic.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);

    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}
