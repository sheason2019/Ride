//! Host/WIT primitives this module needs: the monotonic clock it waits on.
//!
//! Nothing else: `config.json` belongs to the workspace, and the home this
//! module serves is the bundle sandbox, `/bundle`, opened in `init`.

/// Wait on this component's monotonic clock, without yielding for a zero wait.
pub(crate) async fn sleep(dur: std::time::Duration) {
    let nanos = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    if nanos == 0 {
        return;
    }
    crate::wasi::clocks::monotonic_clock::wait_for(nanos).await;
}
