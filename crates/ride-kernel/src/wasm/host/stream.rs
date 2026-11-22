//! The stream plumbing every typed `process`/network call rides: a guest's
//! stream read out into an `UnboundedSender`, and a boxed Rust stream written
//! back as the guest's own item type.
//!
//! Both are `wasmtime` traits rather than helpers, so they live beside
//! `HostState` rather than in it: what they need from the store is nothing but
//! the item type.

use super::*;
use futures::StreamExt;

pub(crate) fn typed_internal(message: impl Into<String>) -> TypedBusError {
    TypedBusError {
        code: "internal".into(),
        message: message.into(),
        status: None,
        detail: None,
    }
}

pub(crate) struct TypedProducer<T> {
    pub(super) stream: BoxStream<'static, Result<T, BusError>>,
    pub(super) on_error: Option<T>,
}

impl<D, T: Send + Sync + Unpin + 'static> StreamProducer<D> for TypedProducer<T> {
    type Item = T;
    type Buffer = Option<T>;

    fn poll_produce<'a>(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        _store: StoreContextMut<'a, D>,
        mut dst: Destination<'a, Self::Item, Self::Buffer>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        let this = self.get_mut();
        match this.stream.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(item))) => {
                dst.set_buffer(Some(item));
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Poll::Ready(Some(Err(_))) => match this.on_error.take() {
                Some(item) => {
                    dst.set_buffer(Some(item));
                    Poll::Ready(Ok(StreamResult::Completed))
                }
                None => Poll::Ready(Ok(StreamResult::Dropped)),
            },
            Poll::Ready(None) => Poll::Ready(Ok(StreamResult::Dropped)),
            Poll::Pending if finish => Poll::Ready(Ok(StreamResult::Cancelled)),
            Poll::Pending => Poll::Pending,
        }
    }
}

pub(crate) struct ChannelConsumer<T> {
    pub(crate) tx: UnboundedSender<T>,
}
impl<T: wasmtime::component::Lift + Send + Sync + 'static, S> StreamConsumer<S>
    for ChannelConsumer<T>
{
    type Item = T;

    fn poll_consume(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        mut store: StoreContextMut<S>,
        mut source: Source<'_, Self::Item>,
        _finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        let count = source.remaining(&mut store).max(1);
        let mut batch = Vec::with_capacity(count);
        source.read(&mut store, &mut batch)?;
        for item in batch {
            if self.tx.send(item).is_err() {
                return Poll::Ready(Ok(StreamResult::Dropped));
            }
        }
        Poll::Ready(Ok(StreamResult::Completed))
    }
}

/// Pumps a guest stream into an owned Rust stream. The kernel's own typed
/// calls and the native bindings that read a client's watch events both need
/// this, so it lives with the stream plumbing rather than with either world's
/// bindings.
pub fn pipe_stream<
    T: wasmtime::component::Lift + Send + Sync + 'static,
    S: 'static,
    D: wasmtime::component::HasData + ?Sized,
>(
    acc: &Accessor<S, D>,
    reader: StreamReader<T>,
) -> Result<BoxStream<'static, T>, TypedBusError> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    acc.with(|mut access| reader.pipe(&mut access, ChannelConsumer { tx }))
        .map_err(|err| typed_internal(err.to_string()))?;
    Ok(futures::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    })
    .boxed())
}
