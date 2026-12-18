//! A real window moved between the graphics card and WARP while it animates (`hybrid::set_mode`):
//! each move must be made within about half a second, the window must show its first frame on the
//! new devices (the old frame stays up until then, see `D3D11Renderer::switch_devices`), and frames
//! must keep coming afterwards.
//!
//! The window is small, shown without being activated, and gone when the test ends.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

use anyhow::{Context as _, ensure};
use gpui::{
    AppContext as _, Application, Bounds, Context, IntoElement, ParentElement as _, Render,
    Styled as _, Window, WindowBounds, WindowOptions, div, px, rgb, size,
};
use gpui_renderer_d3d11::hybrid::{self, RendererMode};
use windows::Win32::UI::WindowsAndMessaging::PostQuitMessage;

use crate::{WindowsPlatform, demand::probe::PAINTS};

/// Puts the mode back to `Auto` when the test ends, also when it fails half way: the mode is
/// shared by every test of this process, and a test left on `Cpu` would make the next one start on
/// WARP (the fast start needs `Auto`).
struct AutoModeAtTheEnd;

impl Drop for AutoModeAtTheEnd {
    fn drop(&mut self) {
        hybrid::set_mode(RendererMode::Auto);
    }
}

/// A colour that changes at every frame, so that every frame has something to draw.
struct Content(u32);

impl Render for Content {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        self.0 = self.0.wrapping_add(1);
        div()
            .size_full()
            .bg(rgb(0x202020 + (self.0 % 200) * 0x010101))
            .text_color(rgb(0xffffff))
            .child("a window that moves between the card and the CPU")
    }
}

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
fn a_window_moves_between_the_card_and_the_cpu_and_keeps_drawing() -> anyhow::Result<()> {
    let _desktop = WindowsPlatform::lock_desktop_for_test();
    let _mode = AutoModeAtTheEnd;
    // (the moves of every test of this process are counted: this test's are the ones after here)
    let switches_before = hybrid::switch_count();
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
                inactive_frame_interval: None,
                ..Default::default()
            };
            let window = cx.open_window(options, |_, cx| cx.new(|_| Content(0)));
            cx.spawn(async move |cx| {
                let outcome = async {
                    let _window = window.await.context("the window did not open")?;
                    until(cx, Duration::from_secs(10), || {
                        PAINTS.load(Ordering::Relaxed) > 3
                    })
                    .await
                    .context("the window drew no frames")?;
                    let first_label = hybrid::current_backend_label();
                    let hardware = first_label == "GPU";
                    println!("started on the {first_label}");
                    // Cpu, then back, then Cpu again: each is a move with a window to carry over.
                    let order = if hardware {
                        [
                            (RendererMode::Cpu, "CPU"),
                            (RendererMode::Gpu, "GPU"),
                            (RendererMode::Cpu, "CPU"),
                        ]
                    } else {
                        // (no graphics adapter here: only the move that is possible is tried)
                        [
                            (RendererMode::Cpu, "CPU"),
                            (RendererMode::Cpu, "CPU"),
                            (RendererMode::Cpu, "CPU"),
                        ]
                    };
                    let mut expected_moves = 0;
                    for (mode, label) in order {
                        let was = hybrid::current_backend_label();
                        if was == label {
                            continue;
                        }
                        let moved_before = hybrid::windows_moved();
                        let paints_before = PAINTS.load(Ordering::Relaxed);
                        hybrid::set_mode(mode);
                        let took = until(cx, Duration::from_secs(3), || {
                            hybrid::windows_moved() > moved_before
                        })
                        .await
                        .with_context(|| {
                            format!("the window did not move {was} -> {label} in 3 s")
                        })?;
                        expected_moves += 1;
                        ensure!(hybrid::current_backend_label() == label);
                        ensure!(hybrid::switch_count() == switches_before + expected_moves);
                        // Frames go on after the move.
                        until(cx, Duration::from_secs(3), || {
                            PAINTS.load(Ordering::Relaxed) > paints_before + 10
                        })
                        .await
                        .context("the window drew no frames after the move")?;
                        println!(
                            "{was} -> {label}: the first frame was shown {took:?} after the request"
                        );
                    }
                    hybrid::set_mode(RendererMode::Auto);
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

/// The fast start: the first window is made on WARP while the card's devices are being made, and
/// moves to the card by itself.
#[test]
fn the_fast_start_draws_on_warp_first_and_moves_to_the_card() -> anyhow::Result<()> {
    let _desktop = WindowsPlatform::lock_desktop_for_test();
    let _mode = AutoModeAtTheEnd;
    // (the fast start is only made in `Auto`: whatever an earlier test left, it starts from there)
    hybrid::set_mode(RendererMode::Auto);
    // SAFETY: The desktop lock keeps the other tests that start a graphics session from reading the
    // variable meanwhile; the first devices are started when the platform is created.
    unsafe { std::env::set_var("GPUI_FAST_START", "1") };
    let moved_before = hybrid::windows_moved();
    let switches_before = hybrid::switch_count();
    let platform = WindowsPlatform::new(false);
    // SAFETY: As above.
    unsafe { std::env::remove_var("GPUI_FAST_START") };
    let platform = Rc::new(platform?);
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
                inactive_frame_interval: None,
                ..Default::default()
            };
            let window = cx.open_window(options, |_, cx| cx.new(|_| Content(0)));
            cx.spawn(async move |cx| {
                let outcome = async {
                    let _window = window.await.context("the window did not open")?;
                    until(cx, Duration::from_secs(10), || {
                        PAINTS.load(Ordering::Relaxed) > 3
                    })
                    .await
                    .context("the window drew no frames")?;
                    // (a machine with no graphics adapter stays on WARP: nothing to move to)
                    if hybrid::gpu_device_ms().is_some() {
                        until(cx, Duration::from_secs(5), || {
                            hybrid::windows_moved() > moved_before
                        })
                        .await
                        .context("the window did not move to the card")?;
                        ensure!(hybrid::current_backend_label() == "GPU");
                        ensure!(hybrid::switch_count() == switches_before + 1);
                    }
                    let paints = PAINTS.load(Ordering::Relaxed);
                    until(cx, Duration::from_secs(3), || {
                        PAINTS.load(Ordering::Relaxed) > paints + 10
                    })
                    .await
                    .context("the window drew no frames after the move")?;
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
