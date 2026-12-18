//! Demand-driven frames.
//!
//! Upstream's vsync thread invalidates every presentable window on every vblank, so an idle
//! window still wakes the vsync thread and the UI thread 60 to 240 times a second for nothing.
//! The core already supports platforms that deliver a frame only when asked (`frame_waker`,
//! `schedule_frame`), so here:
//! - a window asking for a frame, or the core asking on its behalf, sets "frame wanted" and wakes
//!   the vsync thread,
//! - the vsync thread invalidates windows only for a vblank that follows such a request,
//! - after [`LINGER`] without a request it stops following the vblank and parks, waking only for
//!   a request or for [`IDLE_TICK`] (to look for a lost GPU device and for windows that became
//!   presentable, neither of which sends a message).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};
use windows::Win32::Foundation::HWND;

use crate::window::is_window_presentable;

/// How long the vsync thread keeps following the vblank after the last request. A request that
/// comes right after another finds the thread already in step with the display, and an animation
/// (one request per frame) never parks it.
const LINGER: Duration = Duration::from_millis(1000);

/// How often a parked vsync thread looks around.
pub(crate) const IDLE_TICK: Duration = Duration::from_millis(250);

pub(crate) struct Demand {
    wanted: AtomicBool,
    /// Set by whoever wants the parked thread to wake.
    woken: Mutex<bool>,
    wake: Condvar,
    last_request: Mutex<Instant>,
    linger: Duration,
    /// Upstream's behaviour, for comparing: every vblank is a request.
    continuous: bool,
}

impl Demand {
    pub(crate) fn new() -> Self {
        Self::with(
            LINGER,
            std::env::var_os("RUSTYFILES_CONTINUOUS_FRAMES").is_some(),
        )
    }

    fn with(linger: Duration, continuous: bool) -> Self {
        Self {
            // The first vblank after the platform starts is a request, so a window opened at once
            // is drawn without waiting for anything.
            wanted: AtomicBool::new(true),
            woken: Mutex::new(false),
            wake: Condvar::new(),
            last_request: Mutex::new(Instant::now()),
            linger,
            continuous,
        }
    }

    /// A frame is wanted. Cheap, and callable from any thread.
    pub(crate) fn request(&self) {
        if !self.wanted.swap(true, Ordering::AcqRel) {
            self.wake_parked();
        }
    }

    /// A frame is wanted by this window. A window that is not being presented (hidden, minimized,
    /// on another desktop) is not sent `WM_PAINT`, so a frame it asks for can never be drawn and
    /// it stays dirty; the core asks again for every dirty window at the end of every effect
    /// cycle, and if each of those asks woke the vsync thread, the UI thread and the vsync thread
    /// would turn at the display's rate for as long as such a window existed (a dock with one
    /// hidden pop-up window: about 530 wake-ups a second of the UI thread on an idle desktop). Such
    /// a window therefore asks for nothing; when it is shown, restored or uncloaked it is drawn
    /// (`WM_SHOWWINDOW` and `WM_SIZE` ask for a frame themselves, and the vsync thread asks when
    /// it sees a window become presentable).
    pub(crate) fn request_for(&self, hwnd: HWND) {
        if self.wanted.load(Ordering::Acquire) {
            return;
        }
        if is_window_presentable(hwnd) {
            self.request();
        }
    }

    /// Wakes the parked vsync thread without asking for a frame (the platform is stopping).
    pub(crate) fn wake(&self) {
        self.wake_parked();
    }

    fn wake_parked(&self) {
        let mut woken = self.woken.lock();
        *woken = true;
        self.wake.notify_all();
    }

    /// Called by the vsync thread at each vblank: whether windows are to be invalidated for it.
    pub(crate) fn take(&self) -> bool {
        if self.continuous {
            return true;
        }
        let wanted = self.wanted.swap(false, Ordering::AcqRel);
        if wanted {
            *self.last_request.lock() = Instant::now();
        }
        wanted
    }

    /// Whether a frame is wanted now.
    pub(crate) fn wanted(&self) -> bool {
        self.continuous || self.wanted.load(Ordering::Acquire)
    }

    /// Whether the vsync thread may stop following the vblank and park.
    pub(crate) fn idle(&self) -> bool {
        !self.continuous
            && !self.wanted.load(Ordering::Acquire)
            && self.last_request.lock().elapsed() > self.linger
    }

    /// Parks until something asks for a frame or wakes the thread, or until `timeout`.
    pub(crate) fn park(&self, timeout: Duration) {
        let mut woken = self.woken.lock();
        if !*woken && !self.wanted.load(Ordering::Acquire) {
            self.wake
                .wait_while_for(&mut woken, |woken| !*woken, timeout);
        }
        *woken = false;
    }
}

/// What the windows did, counted for the tests that open a real window (`demand_live_test`).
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn quiet(linger: Duration) -> Demand {
        let demand = Demand::with(linger, false);
        assert!(demand.take(), "the first vblank is a request");
        demand
    }

    #[test]
    fn a_request_is_one_frame_not_a_standing_order() {
        let demand = quiet(Duration::ZERO);
        assert!(!demand.take(), "nothing asked since the last vblank");
        demand.request();
        demand.request();
        assert!(demand.take(), "asked twice, one frame");
        assert!(!demand.take());
    }

    #[test]
    fn the_thread_follows_the_vblank_for_a_while_after_a_request_and_then_parks() {
        let demand = quiet(Duration::from_millis(60));
        assert!(!demand.idle(), "just asked: stay in step with the display");
        std::thread::sleep(Duration::from_millis(100));
        assert!(demand.idle(), "nothing asked for longer than the linger");
        demand.request();
        assert!(!demand.idle(), "a pending request is never idle");
    }

    #[test]
    fn a_parked_thread_wakes_for_a_request_and_sleeps_the_whole_tick_without_one() {
        let demand = Arc::new(quiet(Duration::ZERO));

        let started = Instant::now();
        demand.park(Duration::from_millis(80));
        assert!(
            started.elapsed() >= Duration::from_millis(70),
            "nothing asked: the park lasts its tick"
        );

        let asker = {
            let demand = demand.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(40));
                demand.request();
            })
        };
        let started = Instant::now();
        demand.park(Duration::from_secs(10));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "a request ends the park at once"
        );
        asker.join().unwrap();
        assert!(demand.wanted());
    }

    #[test]
    fn a_request_made_before_the_park_is_not_lost() {
        let demand = quiet(Duration::ZERO);
        demand.request();
        let started = Instant::now();
        demand.park(Duration::from_secs(10));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn waking_for_a_stop_does_not_ask_for_a_frame() {
        let demand = Arc::new(quiet(Duration::ZERO));
        let waker = {
            let demand = demand.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(40));
                demand.wake();
            })
        };
        let started = Instant::now();
        demand.park(Duration::from_secs(10));
        assert!(started.elapsed() < Duration::from_secs(5));
        waker.join().unwrap();
        assert!(!demand.wanted());
    }

    #[test]
    fn the_comparison_mode_asks_on_every_vblank_and_never_parks() {
        let demand = Demand::with(Duration::ZERO, true);
        assert!(demand.take() && demand.take());
        assert!(!demand.idle());
    }
}
