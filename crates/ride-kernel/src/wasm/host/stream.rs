//! Host-to-guest and guest-to-host WASIp3 stream plumbing.

use super::*;
use futures::StreamExt;
use std::sync::atomic::AtomicUsize;
use tokio::sync::mpsc::UnboundedReceiver;
use wasmtime::component::Resource;

pub(crate) struct TypedProducer<T> {
    pub(crate) stream: BoxStream<'static, Result<T, KernelError>>,
    pub(crate) on_error: Option<T>,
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

    fn try_into(
        me: Pin<Box<Self>>,
        buffer: Self::Buffer,
        ty: TypeId,
    ) -> Result<Box<dyn Any>, (Pin<Box<Self>>, Self::Buffer)> {
        if ty != TypeId::of::<BoxStream<'static, Result<T, KernelError>>>() {
            return Err((me, buffer));
        }
        let inner = Pin::into_inner(me);
        let stream = match buffer {
            Some(item) => futures::stream::once(std::future::ready(Ok(item)))
                .chain(inner.stream)
                .boxed(),
            None => inner.stream,
        };
        Ok(Box::new(stream))
    }
}

pub(super) enum DeliveryResponder {
    Unary(tokio::sync::oneshot::Sender<Result<Vec<u8>, String>>),
    Stream(tokio::sync::mpsc::UnboundedSender<Result<Vec<u8>, String>>),
}

pub struct PendingDelivery {
    pub(super) meta: DeliveryMeta,
    pub(super) payload: Vec<u8>,
    pub(super) responder: DeliveryResponder,
}

/// Removes a dynamic subscription from `active_subs` (or `staged_subs`) when
/// the guest drops its `stream<delivery>` handle.
pub(super) struct SubCleanupGuard {
    pub(super) sub_id: u64,
    pub(super) pattern: String,
    pub(super) channels: Arc<ActorChannels>,
    pub(super) bus: Bus,
    pub(super) caller: ModuleKey,
}

impl Drop for SubCleanupGuard {
    fn drop(&mut self) {
        let (removed_active, became_empty) = {
            let mut active = self
                .channels
                .active_subs
                .write()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(list) = active.get_mut(&self.pattern) {
                let before = list.len();
                list.retain(|(id, tx)| *id != self.sub_id && !tx.is_closed());
                let removed = list.len() < before;
                let empty = list.is_empty();
                if empty {
                    active.remove(&self.pattern);
                }
                (removed, empty)
            } else {
                (false, false)
            }
        };
        if removed_active {
            if became_empty && self.channels.ready_done.load(Ordering::Acquire) {
                self.bus.sync_module_subscriptions(&self.caller);
            }
            return;
        }
        let mut staged = self
            .channels
            .staged_subs
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(list) = staged.get_mut(&self.pattern) {
            list.retain(|(id, tx)| *id != self.sub_id && !tx.is_closed());
            if list.is_empty() {
                staged.remove(&self.pattern);
            }
        }
    }
}

/// Pushes incoming channel deliveries into a guest's `stream<delivery>`,
/// allocating each `HostDelivery` in `HostState::table` only when the
/// guest issues a non-zero-length read.
pub(super) struct DeliveryStreamProducer {
    pub(super) rx: UnboundedReceiver<PendingDelivery>,
    pub(super) peeked: Option<PendingDelivery>,
    pub(super) active: Arc<AtomicUsize>,
    pub(super) retired: Arc<tokio::sync::Notify>,
    pub(super) draining: Arc<AtomicBool>,
    pub(super) _cleanup: SubCleanupGuard,
}

impl StreamProducer<HostState> for DeliveryStreamProducer {
    type Item = Resource<HostDelivery>;
    type Buffer = Option<Resource<HostDelivery>>;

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
        let guard = matches!(delivery.responder, DeliveryResponder::Unary(_))
            .then(|| ActiveDeliveryGuard::enter(&this.active, &this.retired, &this.draining));
        let trace_id = NEXT_TRACE_ID.fetch_add(1, Ordering::Relaxed);
        let state = store.data_mut();
        state
            .active_traces
            .insert(trace_id, delivery.meta.call_chain.clone());
        let entry = HostDelivery {
            trace_id,
            meta: delivery.meta,
            payload: delivery.payload,
            responder: Some(delivery.responder),
            _active: guard,
        };
        let resource = state.table.push(entry)?;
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

/// Pumps a guest stream into an owned Rust stream, taking the zero-copy
/// `try_into` fast path when the underlying stream is a direct host-to-host
/// [`TypedProducer`] handoff so drops propagate immediately.
pub fn pipe_stream<
    T: wasmtime::component::Lift + Send + Sync + Unpin + 'static,
    S: 'static,
    D: wasmtime::component::HasData + ?Sized,
>(
    acc: &Accessor<S, D>,
    reader: StreamReader<T>,
) -> Result<BoxStream<'static, T>, KernelError> {
    let reader = match acc.with(|mut access| {
        reader.try_into::<BoxStream<'static, Result<T, KernelError>>>(&mut access)
    }) {
        Ok(inner) => {
            return Ok(inner
                .filter_map(|item| std::future::ready(item.ok()))
                .boxed());
        }
        Err(reader) => reader,
    };
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    acc.with(|mut access| reader.pipe(&mut access, ChannelConsumer { tx }))
        .map_err(|err| KernelError::internal(err.to_string()))?;
    Ok(futures::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    })
    .boxed())
}
