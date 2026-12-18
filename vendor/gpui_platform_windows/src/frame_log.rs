//! An optional frame-time log for benchmarks. With `GPUI_FRAME_LOG=<path>` every frame a window
//! draws appends one line, `t_ms<TAB>draw_ms`: the time since the first frame and the time spent
//! building, drawing and presenting that frame on the UI thread (the whole frame callback). The
//! gaps between `t_ms` values show stutter; `draw_ms` shows what each frame cost. Off (no cost) without the variable.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

type FrameLog = Mutex<(BufWriter<File>, Instant)>;

static LOG: OnceLock<Option<FrameLog>> = OnceLock::new();

fn log() -> &'static Option<FrameLog> {
    LOG.get_or_init(|| {
        let path = std::env::var_os("GPUI_FRAME_LOG")?;
        let file = File::create(path).ok()?;
        Some(Mutex::new((BufWriter::new(file), Instant::now())))
    })
}

pub(crate) fn enabled() -> bool {
    log().is_some()
}

pub(crate) fn record(start: Instant, took: Duration) {
    if let Some(log) = log() {
        let Ok(mut log) = log.lock() else {
            return;
        };
        let t = start.duration_since(log.1).as_secs_f64() * 1000.0;
        let _ = writeln!(log.0, "{t:.3}\t{:.3}", took.as_secs_f64() * 1000.0);
        // the process may be killed when the benchmark ends: keep the file current
        let _ = log.0.flush();
    }
}
