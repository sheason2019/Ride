//! The guest-local clock and task pump. Process execution belongs to
//! `ride-mod-coding`, so this module keeps only the shared runtime shape.

ride_std_core::impl_guest_rt_with_tasks!(crate::wasi::clocks::monotonic_clock::wait_for);
