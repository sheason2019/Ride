//! What the handlers take from a request beyond its path: a JSON body, read so
//! a malformed one answers in the same `{"error": ...}` shape as every other
//! error on this server rather than axum's default rejection text.

use super::ServeError;
use axum::extract::FromRequest;

pub(crate) struct BodyJson<T>(pub T);

impl<S, T> FromRequest<S> for BodyJson<T>
where
    S: Send + Sync,
    T: serde::de::DeserializeOwned,
{
    type Rejection = ServeError;

    async fn from_request(req: axum::extract::Request, state: &S) -> Result<Self, Self::Rejection> {
        let axum::Json(value) = axum::Json::<T>::from_request(req, state).await?;
        Ok(Self(value))
    }
}
