//! Host-to-guest and guest-to-host WASIp3 stream plumbing.

use super::*;
use futures::StreamExt;
use std::sync::atomic::AtomicUsize;
use tokio::sync::mpsc::UnboundedReceiver;
use wasmtime::component::Resource;

pub(crate) struct TypedProducer<T> {
    pub(super) stream: BoxStream<'static, Result<T, KernelError>>,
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

pub struct PendingDelivery {
    pub(super) chain_id: u64,
    pub(super) frame_id: u64,
    pub(super) next_index: usize,
    pub(super) allow_next: bool,
    pub(super) reply: tokio::sync::oneshot::Sender<Result<(), String>>,
}

/// Pushes incoming channel deliveries into a guest's `stream<context>`,
/// allocating each `HostContextEntry` in `HostState::table` only when the
/// guest issues a non-zero-length read.
pub(super) struct ContextStreamProducer {
    pub(super) rx: UnboundedReceiver<PendingDelivery>,
    pub(super) peeked: Option<PendingDelivery>,
    pub(super) active: Arc<AtomicUsize>,
    pub(super) retired: Arc<tokio::sync::Notify>,
    pub(super) draining: Arc<AtomicBool>,
}

impl StreamProducer<HostState> for ContextStreamProducer {
    type Item = Resource<HostContextEntry>;
    type Buffer = Option<Resource<HostContextEntry>>;

    fn poll_produce<'a>(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut store: StoreContextMut<'a, HostState>,
        mut dst: Destination<'a, Self::Item, Self::Buffer>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        let this = self.get_mut();
        let remaining = dst.remaining(&mut store)?;
        let delivery = if let Some(pending) = this.peeked.take() {
            pending
        } else {
            match this.rx.poll_recv(cx) {
                Poll::Ready(Some(item)) => item,
                Poll::Ready(None) => return Poll::Ready(Ok(StreamResult::Dropped)),
                Poll::Pending if finish => return Poll::Ready(Ok(StreamResult::Cancelled)),
                Poll::Pending => return Poll::Pending,
            }
        };
        // Zero-length readiness probe: hold without allocating a store resource.
        if remaining == Some(0) {
            this.peeked = Some(delivery);
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        let guard = ActiveDeliveryGuard::enter(&this.active, &this.retired, &this.draining);
        let entry = HostContextEntry::Delivery {
            chain_id: delivery.chain_id,
            frame_id: delivery.frame_id,
            next_index: delivery.next_index,
            allow_next: delivery.allow_next,
            _active: Some(guard),
            reply: Some(delivery.reply),
        };
        let resource = store.data_mut().table.push(entry)?;
        dst.set_buffer(Some(resource));
        Poll::Ready(Ok(StreamResult::Completed))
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
        let count = source.remaining(&mut store)?.max(1);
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

/// Pumps a guest stream into an owned Rust stream.
pub fn pipe_stream<
    T: wasmtime::component::Lift + Send + Sync + 'static,
    S: 'static,
    D: wasmtime::component::HasData + ?Sized,
>(
    acc: &Accessor<S, D>,
    reader: StreamReader<T>,
) -> Result<BoxStream<'static, T>, KernelError> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    acc.with(|mut access| reader.pipe(&mut access, ChannelConsumer { tx }))
        .map_err(|err| KernelError::internal(err.to_string()))?;
    Ok(futures::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    })
    .boxed())
}
