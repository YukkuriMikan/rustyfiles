//! A real window on the real renderer while the devices are replaced again and again
//! (`GPUI_TEST_DEVICE_LOST_MS`): windows opened and closed meanwhile must neither hang the program
//! nor be left on the devices that were replaced.
//!
//! The windows are hidden and gone when the test ends.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context as _, ensure};
use gpui::{AppContext as _, Application, Bounds, Empty, WindowBounds, WindowOptions, px, size};
use windows::Win32::UI::WindowsAndMessaging::PostQuitMessage;

use crate::{WindowsPlatform, demand::probe::RECOVERIES};

fn hidden_options(cx: &gpui::App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(120.), px(80.)),
            cx,
        ))),
        show: false,
        focus: false,
        ..Default::default()
    }
}

#[test]
fn windows_open_and_close_while_the_devices_are_replaced() -> anyhow::Result<()> {
    let _desktop = WindowsPlatform::lock_desktop_for_test();
    // SAFETY: The desktop lock keeps the other tests that start a graphics session from reading the
    // variable meanwhile; the session reads it once, when it starts.
    unsafe { std::env::set_var("GPUI_TEST_DEVICE_LOST_MS", "40") };
    let platform = Rc::new(WindowsPlatform::new(false)?);
    let report = Rc::new(RefCell::new(None));

    // A hang is what this test is for: it ends the process instead of waiting for ever.
    let finished = Arc::new(AtomicBool::new(false));
    std::thread::spawn({
        let finished = finished.clone();
        move || {
            let started = Instant::now();
            while started.elapsed() < Duration::from_secs(120) {
                if finished.load(Ordering::Acquire) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            eprintln!("the program hung while windows opened and closed during a recovery");
            std::process::exit(1);
        }
    });

    Application::with_platform(platform).run({
        let report = report.clone();
        move |cx| {
            cx.set_quit_mode(gpui::QuitMode::Explicit);
            let first = cx.open_window(hidden_options(cx), |_, cx| cx.new(|_| Empty));
            cx.spawn(async move |cx| {
                let outcome = async {
                    let _first = first.await.context("the first window did not open")?;
                    let started = Instant::now();
                    let mut rounds = 0;
                    while RECOVERIES.load(Ordering::Relaxed) < 5 {
                        ensure!(
                            started.elapsed() < Duration::from_secs(60),
                            "only {} recoveries in a minute",
                            RECOVERIES.load(Ordering::Relaxed)
                        );
                        let window = cx
                            .update(|cx| {
                                cx.open_window(hidden_options(cx), |_, cx| cx.new(|_| Empty))
                            })
                            .await
                            .context("a window did not open during the recoveries")?;
                        cx.background_executor()
                            .timer(Duration::from_millis(20))
                            .await;
                        window.update(cx, |_, window, _| window.remove_window())?;
                        cx.background_executor()
                            .timer(Duration::from_millis(5))
                            .await;
                        rounds += 1;
                    }
                    println!(
                        "{} recoveries, {rounds} windows opened and closed meanwhile",
                        RECOVERIES.load(Ordering::Relaxed)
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
    finished.store(true, Ordering::Release);
    // SAFETY: As above.
    unsafe { std::env::remove_var("GPUI_TEST_DEVICE_LOST_MS") };
    report.take().context("the test did not finish")?
}
