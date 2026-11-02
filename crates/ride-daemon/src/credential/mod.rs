//! Who may talk to this daemon: whoever presents an access token its signing
//! key signed and that has not expired. The token says nothing else. Where a
//! request comes from earns it nothing, loopback included: a tunnel or a VPN
//! can deliver anyone's request from 127.0.0.1.
//!
//! The signing key lives in the daemon's home ([`TokenIssuer`]). A client
//! that shares the home signs its own tokens with it; any other proves it
//! knows the `remote_secret` in the daemon's `config.json` and is issued one
//! ([`challenge`]). A daemon whose config has none issues no token that way.

mod auth_state;
pub mod challenge;
mod error;
mod secret;
mod store;
mod token_issuer;

pub use auth_state::{AuthState, SESSION_COOKIE, auth_middleware};
pub use error::CredentialError;
pub use secret::{Stretch, proof};
pub use store::{remember_token, stored_token};
pub use token_issuer::{ACCESS_TTL, TokenIssuer};
