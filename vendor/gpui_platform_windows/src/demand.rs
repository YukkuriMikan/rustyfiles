//! Counters for the tests that open a real window (`demand_live_test`, `device_lost_live_test`,
//! `renderer_switch_live_test`).
//!
//! Frames are demand-driven in upstream's vsync worker (`vsync_worker`): a window asking for a
//! frame (`request_vsync_frame`) wakes the worker, which invalidates the window at the next
//! vblank and parks when nothing asks for one.

/// What the windows did, counted for the tests that open a real window.
#[cfg(test)]
pub(crate) mod probe {
    use std::sync::atomic::AtomicU64;

    /// `WM_PAINT`s that went into a draw: the UI thread's wake-ups for frames.
    pub(crate) static PAINTS: AtomicU64 = AtomicU64::new(0);
    /// Frames handed to the renderer to present.
    pub(crate) static PRESENTS: AtomicU64 = AtomicU64::new(0);
    /// Times the platform installed replacement devices after a lost one.
    pub(crate) static RECOVERIES: AtomicU64 = AtomicU64::new(0);
}
