//! A real window on the real renderer, to see that frames come when they are asked for and only
//! then (see `demand`): the first frame and every later frame its content asks for come without
//! input from anyone, an idle window costs no paints, a hidden or minimized one draws nothing and
//! is drawn when it is back, and an animation runs at the display's rate.
//!
//! The window is small, shown without being activated, and gone when the test ends.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use anyhow::{Context as _, ensure};
use gpui::{
    AppContext as _, Application, Bounds, Context, IntoElement, Render, Styled as _, Window,
    WindowBounds, WindowOptions, div, px, rgb, size,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    Graphics::Gdi::{RDW_INVALIDATE, RedrawWindow},
    UI::WindowsAndMessaging::{
        IsIconic, PostMessageW, PostQuitMessage, SW_HIDE, SW_RESTORE, SW_SHOWMINNOACTIVE,
        SW_SHOWNOACTIVATE, ShowWindow, WM_MOUSEWHEEL,
    },
};

use crate::{
    WindowsPlatform,
    demand::probe::{PAINTS, PRESENTS},
};

/// What the window shows: a colour that changes with `step`, and whether it asks for a frame
/// after each frame it draws (an animation).
struct Content {
    step: u32,
    animate: bool,
    /// Invalidates the window from inside the next frame, as the vsync thread does when it asks
    /// for a frame while one is still being drawn.
    invalidate_during_draw: bool,
}

impl Render for Content {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if self.animate {
            window.request_animation_frame();
        }
        if std::mem::take(&mut self.invalidate_during_draw) {
            // SAFETY: This window, on its own UI thread, inside its own draw.
            unsafe { _ = RedrawWindow(Some(hwnd_of(window)), None, None, RDW_INVALIDATE) };
        }
        div()
            .size_full()
            .bg(rgb(0x202020 + (self.step % 200) * 0x010101))
    }
}

fn count(counter: &AtomicU64) -> u64 {
    counter.load(Ordering::Relaxed)
}

fn hwnd_of(window: &Window) -> HWND {
    let RawWindowHandle::Win32(raw) = HasWindowHandle::window_handle(window).unwrap().as_raw()
    else {
        unreachable!()
    };
    HWND(raw.hwnd.get() as _)
}

/// Waits until `done`, at most `limit`; how long it took.
async fn until(
    cx: &mut gpui::AsyncApp,
    limit: Duration,
    mut done: impl FnMut() -> bool,
) -> Option<Duration> {
    let started = Instant::now();
    while !done() {
        if started.elapsed() > limit {
            return None;
        }
        cx.background_executor()
            .timer(Duration::from_millis(2))
            .await;
    }
    Some(started.elapsed())
}

#[test]
fn frames_come_when_asked_for_and_not_otherwise() -> anyhow::Result<()> {
    let _desktop = WindowsPlatform::lock_desktop_for_test();
    let platform = Rc::new(WindowsPlatform::new(false)?);
    let report = Rc::new(RefCell::new(None));

    Application::with_platform(platform).run({
        let report = report.clone();
        move |cx| {
            cx.set_quit_mode(gpui::QuitMode::Explicit);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(240.), px(160.)),
                    cx,
                ))),
                focus: false,
                // A window that is not the active one is held to 30 frames a second otherwise.
                inactive_frame_interval: None,
                ..Default::default()
            };
            let window = cx.open_window(options, |_, cx| {
                cx.new(|_| Content {
                    step: 0,
                    animate: false,
                    invalidate_during_draw: false,
                })
            });
            cx.spawn(async move |cx| {
                let outcome = async {
                    let handle = window.await.context("the window did not open")?;
                    let hwnd = handle.update(cx, |_, window, _| hwnd_of(window))?;
                    let update = |cx: &mut gpui::AsyncApp, animate: Option<bool>| {
                        handle.update(cx, |view, _, cx| {
                            view.step += 1;
                            if let Some(animate) = animate {
                                view.animate = animate;
                            }
                            cx.notify();
                        })
                    };

                    // (a) The first frame comes by itself.
                    until(cx, Duration::from_secs(3), || count(&PRESENTS) > 0)
                        .await
                        .context("the window drew no first frame")?;

                    // (a) Content that arrives half a second after the window opened (a background
                    // task, not an input) is drawn, and soon.
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                    let before = count(&PRESENTS);
                    update(cx, None)?;
                    let late = until(cx, Duration::from_secs(1), || count(&PRESENTS) > before)
                        .await
                        .context("content that arrived after half a second was never drawn")?;
                    println!("content that arrived after half a second: drawn {late:?} later");
                    ensure!(
                        late < Duration::from_millis(250),
                        "content that arrived late took {late:?} to be drawn"
                    );

                    // ... and again, after the thread has had time to park.
                    cx.background_executor()
                        .timer(Duration::from_millis(1600))
                        .await;
                    let before = count(&PRESENTS);
                    update(cx, None)?;
                    let after_idle = until(cx, Duration::from_secs(1), || count(&PRESENTS) > before)
                        .await
                        .context("content that arrived after a long idle was never drawn")?;
                    println!("content that arrived after a long idle: drawn {after_idle:?} later");
                    ensure!(
                        after_idle < Duration::from_millis(500),
                        "content that arrived after an idle took {after_idle:?} to be drawn"
                    );

                    // (b) An idle visible window costs no paints and presents nothing.
                    cx.background_executor()
                        .timer(Duration::from_millis(1600))
                        .await;
                    let (paints, presents) = (count(&PAINTS), count(&PRESENTS));
                    cx.background_executor()
                        .timer(Duration::from_millis(1000))
                        .await;
                    let (paints, presents) =
                        (count(&PAINTS) - paints, count(&PRESENTS) - presents);
                    // A stray paint the system asks for is no periodic wake-up; a paint on every
                    // vblank would be 60 or more.
                    println!("idle window, one second: {paints} paints, {presents} presents");
                    ensure!(
                        paints <= 2 && presents <= 2,
                        "an idle window had {paints} paints and {presents} presents in a second"
                    );

                    // A frame asked for by an update is one paint (the control for the next).
                    cx.background_executor()
                        .timer(Duration::from_millis(300))
                        .await;
                    let paints = count(&PAINTS);
                    update(cx, None)?;
                    cx.background_executor()
                        .timer(Duration::from_millis(150))
                        .await;
                    let plain = count(&PAINTS) - paints;
                    println!("a plain update: {plain} paints");

                    // An invalidation that arrives while a frame is being drawn is kept: it is a paint
                    // of its own after the frame's (one that was validated at the end of the frame is
                    // lost, and so is the frame that asked for it).
                    cx.background_executor()
                        .timer(Duration::from_millis(300))
                        .await;
                    let paints = count(&PAINTS);
                    handle.update(cx, |view, _, cx| {
                        view.step += 1;
                        view.invalidate_during_draw = true;
                        cx.notify();
                    })?;
                    cx.background_executor()
                        .timer(Duration::from_millis(150))
                        .await;
                    let kept = count(&PAINTS) - paints;
                    println!("an invalidation during the draw: {kept} paints");
                    ensure!(
                        kept == plain + 1,
                        "an invalidation made during a draw: {kept} paints, a plain update {plain}"
                    );

                    // A smooth wheel scroll is played out over the next frames, which nothing but
                    // the platform knows of: frames keep coming while it runs, and stop when it is
                    // done. One notch, posted to the window itself.
                    cx.background_executor()
                        .timer(Duration::from_millis(300))
                        .await;
                    let paints = count(&PAINTS);
                    // SAFETY: A message for the test's own window, posted from its own UI thread.
                    unsafe {
                        PostMessageW(
                            Some(hwnd),
                            WM_MOUSEWHEEL,
                            WPARAM((120u32 << 16) as usize),
                            LPARAM(0),
                        )
                    }?;
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                    let scrolling = count(&PAINTS) - paints;
                    let paints = count(&PAINTS);
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                    let after = count(&PAINTS) - paints;
                    println!("a wheel notch: {scrolling} paints while it ran, {after} after");
                    ensure!(
                        scrolling >= 10,
                        "a smooth wheel scroll drew only {scrolling} frames"
                    );
                    ensure!(
                        after <= 2,
                        "frames went on after a smooth wheel scroll ended: {after}"
                    );

                    // (c) A hidden window asks for nothing, and is drawn when it is shown.
                    // SAFETY: The test's own window, on the test's own UI thread.
                    unsafe { _ = ShowWindow(hwnd, SW_HIDE) };
                    cx.background_executor()
                        .timer(Duration::from_millis(400))
                        .await;
                    let (paints, presents) = (count(&PAINTS), count(&PRESENTS));
                    update(cx, None)?;
                    cx.background_executor()
                        .timer(Duration::from_millis(800))
                        .await;
                    let (paints, presents) =
                        (count(&PAINTS) - paints, count(&PRESENTS) - presents);
                    ensure!(
                        paints <= 2 && presents == 0,
                        "a hidden window had {paints} paints and {presents} presents in 0.8 s"
                    );
                    let before = count(&PRESENTS);
                    // SAFETY: As above.
                    unsafe { _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
                    until(cx, Duration::from_secs(1), || count(&PRESENTS) > before)
                        .await
                        .context("the window was not drawn when it was shown again")?;

                    // (c) The same for a minimized window.
                    // SAFETY: As above.
                    unsafe { _ = ShowWindow(hwnd, SW_SHOWMINNOACTIVE) };
                    cx.background_executor()
                        .timer(Duration::from_millis(400))
                        .await;
                    let (paints, presents) = (count(&PAINTS), count(&PRESENTS));
                    update(cx, None)?;
                    cx.background_executor()
                        .timer(Duration::from_millis(800))
                        .await;
                    let (paints, presents) =
                        (count(&PAINTS) - paints, count(&PRESENTS) - presents);
                    ensure!(
                        paints <= 2 && presents == 0,
                        "a minimized window had {paints} paints and {presents} presents in 0.8 s"
                    );
                    let before = count(&PRESENTS);
                    // SAFETY: As above.
                    unsafe {
                        _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                        if IsIconic(hwnd).as_bool() {
                            _ = ShowWindow(hwnd, SW_RESTORE);
                        }
                    };
                    until(cx, Duration::from_secs(1), || count(&PRESENTS) > before)
                        .await
                        .context("the window was not drawn when it was restored")?;

                    // (d) An animation runs at the display's rate: one frame per vblank.
                    let period = crate::vsync::interval();
                    update(cx, Some(true))?;
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                    let started = Instant::now();
                    let before = count(&PRESENTS);
                    cx.background_executor()
                        .timer(Duration::from_millis(1000))
                        .await;
                    let frames = count(&PRESENTS) - before;
                    let seconds = started.elapsed().as_secs_f64();
                    let rate = frames as f64 / seconds;
                    let display = 1.0 / period.as_secs_f64();
                    log::info!("animation: {rate:.1} frames a second, display {display:.1} Hz");
                    println!("animation: {rate:.1} frames a second, display {display:.1} Hz");
                    ensure!(
                        rate > display * 0.7 && rate < display * 1.1,
                        "an animation drew {rate:.1} frames a second on a {display:.1} Hz display"
                    );

                    // ... and when it ends the frames end with it.
                    update(cx, Some(false))?;
                    cx.background_executor()
                        .timer(Duration::from_millis(1800))
                        .await;
                    let (paints, presents) = (count(&PAINTS), count(&PRESENTS));
                    cx.background_executor()
                        .timer(Duration::from_millis(600))
                        .await;
                    let (paints, presents) =
                        (count(&PAINTS) - paints, count(&PRESENTS) - presents);
                    ensure!(
                        paints <= 2 && presents <= 2,
                        "after the animation ended: {paints} paints and {presents} presents in 0.6 s"
                    );
                    anyhow::Ok(())
                }
                .await;
                *report.borrow_mut() = Some(outcome);
                // SAFETY: This is the test's own UI thread.
                unsafe { PostQuitMessage(0) };
            })
            .detach();
        }
    });
    report.take().context("the test did not finish")?
}
