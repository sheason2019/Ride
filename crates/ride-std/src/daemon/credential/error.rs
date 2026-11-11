#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    #[error("jwt key file corrupt")]
    KeyFile(#[from] base64::DecodeError),

    #[error("signing key: {0}")]
    Key(#[from] ed25519_dalek::pkcs8::Error),

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error("access token: {0}")]
    Token(String),

    #[error("secret: {0}")]
    Secret(String),
}
