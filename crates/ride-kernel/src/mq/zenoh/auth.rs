//! Zenoh `auth_usrpwd` credential adapter backed by [`AuthGate`] and
//! [`PeerCredential`]. Keeps Zenoh-specific password derivation and
//! `usrpwd.dict` persistence completely isolated inside the `mq-zenoh` backend.

use std::path::PathBuf;

use base64::engine::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use crate::auth::{
    AuthGate, CredentialError, PeerCredential, parse_token_bytes, sha256_tagged, write_private_file,
};
use crate::foundation::KernelError;
use crate::host::RidePaths;

const USRPWD_CONTEXT: &[u8] = b"ride-zenoh-usrpwd-v1|";

#[derive(Debug, Clone)]
pub(crate) struct RouterAuth {
    pub(crate) dict_path: PathBuf,
}

#[derive(Clone)]
pub(crate) struct PeerAuth {
    pub(crate) user: &'static str,
    pub(crate) password: String,
}

impl std::fmt::Debug for PeerAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeerAuth")
            .field("user", &self.user)
            .field("password", &"<redacted>")
            .finish()
    }
}

pub(crate) fn usrpwd_dict_path(paths: &RidePaths) -> PathBuf {
    paths.root().join("usrpwd.dict")
}

pub(crate) fn usrpwd_password_for_token(token: &str) -> Result<String, CredentialError> {
    let raw = parse_token_bytes(token)?;
    let digest = sha256_tagged(USRPWD_CONTEXT, &raw);
    Ok(URL_SAFE_NO_PAD.encode(digest))
}

fn write_usrpwd_dict(auth: &AuthGate) -> Result<(), CredentialError> {
    let local_pwd = usrpwd_password_for_token(auth.home_token())?;
    let mut dict = format!("local:{local_pwd}\n");
    if let Some(remote) = auth.remote_token() {
        let remote_pwd = usrpwd_password_for_token(&remote)?;
        dict.push_str(&format!("remote:{remote_pwd}\n"));
    }
    write_private_file(&usrpwd_dict_path(auth.paths()), dict.as_bytes())?;
    Ok(())
}

/// Ensures `usrpwd.dict` is written and kept synchronized on future
/// [`AuthGate::admit`] updates.
pub(crate) fn router_auth(auth: &AuthGate) -> Result<RouterAuth, CredentialError> {
    auth.register_admit_hook(write_usrpwd_dict)?;
    Ok(RouterAuth {
        dict_path: usrpwd_dict_path(auth.paths()),
    })
}

pub(crate) fn peer_auth(cred: &PeerCredential) -> Result<PeerAuth, KernelError> {
    let token = cred.bearer_token()?;
    let user = if cred.is_home() { "local" } else { "remote" };
    let password = usrpwd_password_for_token(&token)
        .map_err(|err| KernelError::Unauthorized(err.to_string()))?;
    Ok(PeerAuth { user, password })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn router_auth_writes_usrpwd_dict_and_updates_on_admit() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(tmp.path());
        let gate = AuthGate::open(&paths).unwrap();
        let ra = router_auth(&gate).unwrap();

        let local_auth = peer_auth(&PeerCredential::key(&paths).unwrap()).unwrap();
        assert_eq!(local_auth.user, "local");

        let dict = std::fs::read_to_string(&ra.dict_path).unwrap();
        assert!(dict.contains(&format!("local:{}\n", local_auth.password)));
        assert!(!dict.contains("remote:"));

        gate.admit(Some("my-secret".into())).unwrap();
        let remote_token = crate::auth::derive_remote_token("my-secret").unwrap();
        let remote_auth = peer_auth(&PeerCredential::Token(Arc::from(remote_token))).unwrap();
        assert_eq!(remote_auth.user, "remote");

        let updated = std::fs::read_to_string(&ra.dict_path).unwrap();
        assert!(updated.contains(&format!("remote:{}\n", remote_auth.password)));

        gate.admit(None).unwrap();
        let cleared = std::fs::read_to_string(&ra.dict_path).unwrap();
        assert!(!cleared.contains("remote:"));
    }
}
