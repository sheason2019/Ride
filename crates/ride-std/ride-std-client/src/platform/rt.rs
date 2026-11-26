//! Pure WIT-backed timers inside `ride_std_client.wasm` (zero native-mode compatibility
//! shims).

/// Wait on this component's monotonic clock; a zero wait returns at once.
pub async fn sleep(dur: std::time::Duration) {
    let nanos = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    if nanos > 0 {
        crate::wasi::clocks::monotonic_clock::wait_for(nanos).await;
    }
}
