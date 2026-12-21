#![cfg(target_os = "windows")]
#![doc = include_str!("../README.md")]

mod autohint;
mod clipboard;
mod demand;
#[cfg(test)]
mod demand_live_test;
mod destination_list;
#[cfg(test)]
mod device_lost_live_test;
mod dialog;
mod direct_write;
mod dispatcher;
mod display;
pub mod dnd_hint;
mod frame_log;
mod graphics;
mod keyboard;
mod messages;
mod platform;
mod reentry;
#[cfg(all(test, feature = "d3d11"))]
mod renderer_switch_live_test;
mod system_notifications;
mod system_settings;
mod touch_pan;
mod util;
mod vsync;
mod vsync_worker;
mod wic;
mod window;
mod wrapper;

pub use platform::WindowsPlatform;
pub use window::{KEEP_ACTIVE_LOOK, SMOOTH_SCROLL};

/// The app's own light / dark for every window's frame and system backdrop (`None`: follow
/// Windows). Windows made afterwards get it before they are first shown, and a change of Windows'
/// appearance no longer overrides it; the app sets it again on windows that are already open.
/// `Window::appearance` keeps reporting the system's appearance.
pub fn set_frame_dark(dark: Option<bool>) {
    let choice = match dark {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    };
    util::FRAME_DARK.store(choice, std::sync::atomic::Ordering::Relaxed);
}

/// Moving the interface between the graphics card and the CPU (WARP) while the program runs,
/// and the fast start. See `gpui_renderer_d3d11::hybrid`.
#[cfg(feature = "d3d11")]
pub use gpui_renderer_d3d11::hybrid;

/// Asks for software rendering: the interface is drawn by Microsoft's software rasterizer (WARP)
/// in place of the graphics card. Call it before the platform is created, and the first devices
/// are WARP ("the CPU from the start"); called later, the interface moves (see [`hybrid`]).
pub fn set_software_rendering(on: bool) {
    #[cfg(feature = "d3d11")]
    gpui_renderer_d3d11::hybrid::set_software_rendering(on);
    #[cfg(not(feature = "d3d11"))]
    let _ = on;
}

/// Whether the interface is drawn in software now: asked for with [`set_software_rendering`], or
/// because no graphics adapter could make a Direct3D 11 device. Before the devices exist, what was
/// asked for.
pub fn software_rendering() -> bool {
    #[cfg(feature = "d3d11")]
    {
        gpui_renderer_d3d11::software_rendering()
    }
    #[cfg(not(feature = "d3d11"))]
    {
        false
    }
}

/// How long the graphics card's device took to make at this start, in milliseconds, for an
/// application that wants to remember it. `None` until one was made, and where none can be.
pub fn gpu_device_ms() -> Option<u32> {
    #[cfg(feature = "d3d11")]
    {
        gpui_renderer_d3d11::gpu_device_ms()
    }
    #[cfg(not(feature = "d3d11"))]
    {
        None
    }
}

// `cfg(test)` here doesn't build `gpui_renderer_d3d11`'s headless renderer; only its features do.
#[cfg(all(feature = "d3d11", feature = "headless-renderer"))]
pub use gpui_renderer_d3d11::D3D11HeadlessRenderer;

/// Returns a new DirectWrite text system, without a [`WindowsPlatform`].
///
/// A headless [`WindowsPlatform`] shapes no text, so code that needs real text shaping without a
/// window, such as tests and benchmarks, builds the text system directly.
pub fn text_system() -> anyhow::Result<std::sync::Arc<dyn gpui::PlatformTextSystem>> {
    Ok(std::sync::Arc::new(
        direct_write::DirectWriteTextSystem::new()?,
    ))
}
