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
    // SAFETY: The output pointer is valid for the duration of the call.
    if unsafe { QueryPerformanceFrequency(&mut frequency) }.is_err() {
        return 0;
    }
    frequency.try_into().unwrap_or_default()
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
    interval: std::cell::Cell<Duration>,
    /// When the refresh period was last asked of DWM.
    asked: std::cell::Cell<Instant>,
    f: Box<dyn Fn() -> bool>,
}

/// How often the refresh period is asked again. With Windows' Dynamic Refresh Rate the display
/// changes its rate on its own (60 Hz at rest, 120 or more while something moves); a period
/// measured once at start was kept for good, and the frame waits that follow it (the vblank
/// fallback here, the renderer's present wait) ran on a rate the display no longer had
/// (rustyfiles issue 4594).
const REASK_EVERY: Duration = Duration::from_millis(500);

impl VSyncProvider {
    pub(crate) fn new() -> Self {
        let interval = get_dwm_interval()
            .context("Failed to get DWM interval")
            .log_err()
            .unwrap_or(DEFAULT_VSYNC_INTERVAL);
        let f = Box::new(|| unsafe { DwmFlush().is_ok() });
        publish(interval);
        Self {
            interval: std::cell::Cell::new(interval),
            asked: std::cell::Cell::new(Instant::now()),
            f,
        }
    }

    /// Asks DWM for the refresh period again when [`REASK_EVERY`] has passed, and publishes it
    /// when it changed.
    fn refresh_period(&self) {
        if self.asked.get().elapsed() < REASK_EVERY {
            return;
        }
        self.asked.set(Instant::now());
        if let Ok(now) = get_dwm_interval()
            && now != self.interval.get()
        {
            self.interval.set(now);
            publish(now);
        }
    }

    pub(crate) fn wait_for_vsync(&self) -> FrameRequestSource {
        self.refresh_period();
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
            std::thread::sleep(self.interval.get());
            FrameRequestSource::LocalSchedule
        } else {
            LAST_VSYNC_NS.store(ORIGIN.elapsed().as_nanos().max(1) as u64, Ordering::Release);
            FrameRequestSource::NativeCallback
        }
    }
}

/// Makes `interval` the period the vsync clock and the renderer follow.
fn publish(interval: Duration) {
    INTERVAL_US.store(interval.as_micros().max(1) as u64, Ordering::Relaxed);
    #[cfg(feature = "d3d11")]
    gpui_renderer_d3d11::set_refresh_period(interval);
}

fn get_dwm_interval() -> Result<Duration> {
    let mut timing_info = DWM_TIMING_INFO {
        cbSize: std::mem::size_of::<DWM_TIMING_INFO>() as u32,
        ..Default::default()
    };
    unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut timing_info) }?;
    Ok(refresh_interval(&timing_info, *QPC_TICKS_PER_SECOND))
}

fn refresh_interval(timing: &DWM_TIMING_INFO, frequency: u64) -> Duration {
    // DWM has reported a qpcRefreshPeriod of 60 ticks. In that case use the
    // refresh rate in frames per second, inverted to seconds per frame.
    retrieve_duration(timing.qpcRefreshPeriod, frequency)
        .or_else(|| {
            retrieve_duration(
                timing.rateRefresh.uiDenominator.into(),
                timing.rateRefresh.uiNumerator.into(),
            )
        })
        .unwrap_or(DEFAULT_VSYNC_INTERVAL)
}

fn retrieve_duration(counts: u64, ticks_per_second: u64) -> Option<Duration> {
    if counts > ticks_per_second {
        return None;
    }

    // Scale before dividing. The frequency may be below one MHz or fractional
    // in MHz. Reject implausible intervals before narrowing or sleeping.
    let micros = (u128::from(counts) * 1_000_000).checked_div(ticks_per_second.into())?;
    (micros >= VSYNC_INTERVAL_THRESHOLD.as_micros()).then(|| Duration::from_micros(micros as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timing(period: u64, numerator: u32, denominator: u32) -> DWM_TIMING_INFO {
        let mut timing = DWM_TIMING_INFO {
            qpcRefreshPeriod: period,
            ..Default::default()
        };
        timing.rateRefresh.uiNumerator = numerator;
        timing.rateRefresh.uiDenominator = denominator;
        timing
    }

    #[test]
    fn qpc_frequency_need_not_be_a_whole_number_of_mhz() {
        assert_eq!(
            refresh_interval(&timing(240_000, 120, 1), 14_400_000),
            Duration::from_micros(16_666)
        );
    }

    #[test]
    fn implausible_qpc_period_uses_the_fractional_refresh_rate() {
        for period in [60, 10_000_001] {
            assert_eq!(
                refresh_interval(&timing(period, 60_000, 1001), 10_000_000),
                Duration::from_micros(16_683)
            );
        }
    }

    #[test]
    fn one_second_is_valid_but_missing_timing_uses_the_default() {
        assert_eq!(
            refresh_interval(&timing(10_000_000, 0, 0), 10_000_000),
            Duration::from_secs(1)
        );
        assert_eq!(
            refresh_interval(&timing(0, 0, 0), 0),
            DEFAULT_VSYNC_INTERVAL
        );
    }

    #[test]
    fn successful_compositor_wait_reports_native_callback() {
        let provider = VSyncProvider {
            interval: std::cell::Cell::new(Duration::ZERO),
            asked: std::cell::Cell::new(Instant::now()),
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
            interval: std::cell::Cell::new(Duration::ZERO),
            asked: std::cell::Cell::new(Instant::now()),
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
