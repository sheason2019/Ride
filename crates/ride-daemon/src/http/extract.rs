//! What the handlers take from a request beyond its path: a JSON body, read so
//! a malformed one answers in the same `{"error": ...}` shape as every other
//! error on this server rather than axum's default rejection text; and who
//! sent it, as the client declared it.

use super::ServeError;
use crate::connection::CONNECT_ID_HEADER;
use axum::extract::{FromRequest, FromRequestParts};
use axum::http::request::Parts;
use ride_runtime::{Sender, SenderInfo};
use std::convert::Infallible;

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

/// Who a prompt sent now is from: the client whose `connect_id` the request
/// declares, or nobody it can name.
pub(crate) struct SentBy(pub SenderInfo);

impl<S: Send + Sync> FromRequestParts<S> for SentBy {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let from = match parts
            .headers
            .get(CONNECT_ID_HEADER)
            .and_then(|value| value.to_str().ok())
            .filter(|id| !id.is_empty())
        {
            Some(connect_id) => Sender::Client {
                connect_id: connect_id.to_string(),
            },
            None => Sender::Anonymous,
        };
        Ok(Self(SenderInfo::now(from)))
    }
}
