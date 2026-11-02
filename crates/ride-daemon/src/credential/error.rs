/// Why the signing key could not be read or written, or a token not issued or
/// verified.
#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    #[error("jwt key file corrupt")]
    KeyFile(#[from] base64::DecodeError),

    #[error("signing key: {0}")]
    Key(#[from] ed25519_dalek::pkcs8::Error),

    #[error(transparent)]
    Io(#[from] std::io::Error),

    /// Signing or verifying an access token failed: a bad signature, an
    /// expired token, a malformed one.
    #[error("access token: {0}")]
    Token(#[from] jsonwebtoken::errors::Error),

    /// The secret could not be set, stretched or read back.
    #[error("secret: {0}")]
    Secret(String),
}
