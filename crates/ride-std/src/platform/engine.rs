//! Which engine this daemon is running, said in terms a client can check.
//!
//! "I installed a new engine" and "the daemon is running the engine I
//! installed" are different claims, and the difference is the whole of what can
//! go wrong: an install can land on disk while the running daemon goes on
//! serving the copy it booted with, and from the outside both look like
//! success. So the identity here is where the engine came from — embedded in
//! this binary, installed into the home, or named by an override — plus the
//! file it was read from. A client compares the source against what it meant
//! to install rather than trusting the word "installed".
//!
//! Two things travel by their own routes, because they are known in different
//! places: the kernel knows which file it handed the runtime, so it puts the
//! source and path into the workspace-open context; the guest cannot read its
//! own component, so it can only report what the kernel told it. The report
//! therefore states its own provenance — a client that needs certainty checks
//! the source against the engine it installed.

use serde::Serialize;

/// Every place an engine can come from, as the report spells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EngineSource {
    /// A `ride-std` code bundle someone installed into the home.
    Installed,
    /// The component this binary was built with.
    Embedded,
    /// `RIDE_STD_WASM`, naming one exact file.
    Override,
}

impl EngineSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::Embedded => "embedded",
            Self::Override => "override",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "installed" => Some(Self::Installed),
            "embedded" => Some(Self::Embedded),
            "override" => Some(Self::Override),
            _ => None,
        }
    }
}

/// What the kernel tells the guest about the engine it just instantiated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EngineIdentity {
    pub source: EngineSource,
    /// The file the bytes were read from. Empty for the embedded copy, which
    /// has no file: it lives inside the binary.
    pub path: String,
}

impl EngineIdentity {
    pub fn new(source: EngineSource, path: impl Into<String>) -> Self {
        Self {
            source,
            path: path.into(),
        }
    }

    /// What the kernel answered when this instance asked `sys::env`. `None`
    /// when the answer names no engine — a client, which serves no workspace,
    /// or a kernel too old to name one. Inventing an identity would be worse
    /// than having none: the whole point is to be checkable.
    pub fn from_env(env: &crate::ride::kernel::sys::SysEnv) -> Option<Self> {
        Some(Self {
            source: EngineSource::parse(&env.engine_source)?,
            path: env.engine_path.clone(),
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn env_with(source: &str, path: &str) -> crate::ride::kernel::sys::SysEnv {
        crate::ride::kernel::sys::SysEnv {
            cwd: String::new(),
            os: "linux".into(),
            arch: "x86_64".into(),
            machine_code: String::new(),
            connect_id: String::new(),
            engine_source: source.into(),
            engine_path: path.into(),
        }
    }

    #[test]
    fn the_identity_is_read_off_what_the_kernel_answered() {
        let identity = EngineIdentity::from_env(&env_with("installed", "/h/x.wasm"));
        assert_eq!(
            identity,
            Some(EngineIdentity::new(EngineSource::Installed, "/h/x.wasm"))
        );
    }

    #[test]
    fn an_answer_that_names_no_engine_is_not_an_identity() {
        // A client serves no workspace, so nothing fills these in. Inventing
        // one would defeat the point: the identity exists to be checkable.
        assert_eq!(
            EngineIdentity::from_env(&env_with("", "")),
            None,
            "no source, no identity"
        );
        assert_eq!(
            EngineIdentity::from_env(&env_with("nonsense", "")),
            None,
            "an unknown source is not an identity"
        );
    }

    #[test]
    fn the_source_names_round_trip() {
        for source in [
            EngineSource::Installed,
            EngineSource::Embedded,
            EngineSource::Override,
        ] {
            assert_eq!(EngineSource::parse(source.as_str()), Some(source));
        }
        assert_eq!(EngineSource::parse("built"), None);
    }
}
