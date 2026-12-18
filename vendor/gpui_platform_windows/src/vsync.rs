use std::{
    sync::{
        LazyLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use gpui::FrameRequestSource;
use gpui_util::ResultExt;
use windows::Win32::{
    Foundation::HWND,
    Graphics::Dwm::{DWM_TIMING_INFO, DwmFlush, DwmGetCompositionTimingInfo},
    System::Performance::QueryPerformanceFrequency,
};

static QPC_TICKS_PER_SECOND: LazyLock<u64> = LazyLock::new(|| {
    let mut frequency = 0;
    // On systems that run Windows XP or later, the function will always succeed and
    // will thus never return zero.
    unsafe { QueryPerformanceFrequency(&mut frequency).unwrap() };
    frequency as u64
});

const VSYNC_INTERVAL_THRESHOLD: Duration = Duration::from_millis(1);
const DEFAULT_VSYNC_INTERVAL: Duration = Duration::from_micros(16_666); // ~60Hz

/// The display's refresh period in microseconds (0 until a vsync provider has measured it).
static INTERVAL_US: AtomicU64 = AtomicU64::new(0);
/// When the vsync thread last woke for a vblank, in nanoseconds after `ORIGIN` (0: never).
static LAST_VSYNC_NS: AtomicU64 = AtomicU64::new(0);
static ORIGIN: LazyLock<Instant> = LazyLock::new(Instant::now);

/// The refresh period the vsync thread follows (60 Hz until it has measured one).
pub(crate) fn interval() -> Duration {
    match INTERVAL_US.load(Ordering::Relaxed) {
        0 => DEFAULT_VSYNC_INTERVAL,
        us => Duration::from_micros(us),
    }
}

/// The last vblank the vsync thread woke for, if it was within the last two refresh periods.
/// Frames drawn for that vblank are shown at evenly spaced times, so motion stepped by this clock
/// (smooth scrolling) moves evenly on screen, unlike motion stepped by the time `WM_PAINT`
/// happened to arrive.
pub(crate) fn last_vsync() -> Option<Instant> {
    recent_vblank(
        *ORIGIN,
        LAST_VSYNC_NS.load(Ordering::Acquire),
        Instant::now(),
        interval(),
    )
}

fn recent_vblank(
    origin: Instant,
    stamp_ns: u64,
    now: Instant,
    interval: Duration,
) -> Option<Instant> {
    if stamp_ns == 0 {
        return None;
    }
    let at = origin + Duration::from_nanos(stamp_ns);
    (now.saturating_duration_since(at) < interval * 2).then_some(at)
}

pub(crate) struct VSyncProvider {
    interval: Duration,
    f: Box<dyn Fn() -> bool>,
}

impl VSyncProvider {
    pub(crate) fn new() -> Self {
        let interval = get_dwm_interval()
            .context("Failed to get DWM interval")
            .log_err()
            .unwrap_or(DEFAULT_VSYNC_INTERVAL);
        let f = Box::new(|| unsafe { DwmFlush().is_ok() });
        INTERVAL_US.store(interval.as_micros().max(1) as u64, Ordering::Relaxed);
        #[cfg(feature = "d3d11")]
        gpui_renderer_d3d11::set_refresh_period(interval);
        Self { interval, f }
    }

    pub(crate) fn wait_for_vsync(&self) -> FrameRequestSource {
        let vsync_start = Instant::now();
        let wait_succeeded = (self.f)();
        let elapsed = vsync_start.elapsed();
        // DwmFlush and DCompositionWaitForCompositorClock returns very early
        // instead of waiting until vblank when the monitor goes to sleep or is
        // unplugged (nothing to present due to desktop occlusion). We use 1ms as
        // a threshold for the duration of the wait functions and fallback to
        // Sleep() if it returns before that. This could happen during normal
        // operation for the first call after the vsync thread becomes non-idle,
        // but it shouldn't happen often.
        if !wait_succeeded || elapsed < VSYNC_INTERVAL_THRESHOLD {
            log::trace!("VSyncProvider::wait_for_vsync() took less time than expected");
            std::thread::sleep(self.interval);
            FrameRequestSource::LocalSchedule
        } else {
            LAST_VSYNC_NS.store(ORIGIN.elapsed().as_nanos().max(1) as u64, Ordering::Release);
            FrameRequestSource::NativeCallback
        }
    }
}

fn get_dwm_interval() -> Result<Duration> {
    let mut timing_info = DWM_TIMING_INFO {
        cbSize: std::mem::size_of::<DWM_TIMING_INFO>() as u32,
        ..Default::default()
    };
    unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut timing_info) }?;
    let interval = retrieve_duration(timing_info.qpcRefreshPeriod, *QPC_TICKS_PER_SECOND);
    // Check for interval values that are impossibly low. A 29 microsecond
    // interval was seen (from a qpcRefreshPeriod of 60).
    if interval < VSYNC_INTERVAL_THRESHOLD {
        Ok(retrieve_duration(
            timing_info.rateRefresh.uiDenominator as u64,
            timing_info.rateRefresh.uiNumerator as u64,
        ))
    } else {
        Ok(interval)
    }
}

#[inline]
fn retrieve_duration(counts: u64, ticks_per_second: u64) -> Duration {
    let ticks_per_microsecond = ticks_per_second / 1_000_000;
    Duration::from_micros(counts / ticks_per_microsecond)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn successful_compositor_wait_reports_native_callback() {
        let provider = VSyncProvider {
            interval: Duration::ZERO,
            f: Box::new(|| {
                std::thread::sleep(VSYNC_INTERVAL_THRESHOLD * 2);
                true
            }),
        };

        assert_eq!(
            provider.wait_for_vsync(),
            FrameRequestSource::NativeCallback
        );
    }

    #[test]
    fn failed_compositor_wait_reports_local_schedule_even_after_threshold() {
        let provider = VSyncProvider {
            interval: Duration::ZERO,
            f: Box::new(|| {
                std::thread::sleep(VSYNC_INTERVAL_THRESHOLD * 2);
                false
            }),
        };

        assert_eq!(provider.wait_for_vsync(), FrameRequestSource::LocalSchedule);
    }

    #[test]
    fn a_vblank_is_recent_for_two_refresh_periods_and_never_before_one_was_seen() {
        let origin = Instant::now();
        let period = Duration::from_millis(10);
        let at = |ms| origin + Duration::from_millis(ms);

        assert_eq!(recent_vblank(origin, 0, at(5), period), None);
        assert_eq!(recent_vblank(origin, 4_000_000, at(5), period), Some(at(4)));
        assert_eq!(
            recent_vblank(origin, 4_000_000, at(23), period),
            Some(at(4))
        );
        assert_eq!(recent_vblank(origin, 4_000_000, at(24), period), None);
        // A stamp a hair after the clock read (another thread stamped in between) is still recent.
        assert_eq!(recent_vblank(origin, 6_000_000, at(5), period), Some(at(6)));
    }
}
