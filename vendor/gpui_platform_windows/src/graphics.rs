use std::sync::Arc;

use anyhow::Result;
use gpui::{DevicePixels, GpuSpecs, PlatformAtlas, Scene, Size, WindowBackgroundAppearance};
use windows::Win32::Foundation::HWND;

pub(crate) const WINDOWING_REQUIRES_D3D11: &str = "Windows windowing requires the `d3d11` feature";

#[cfg(feature = "d3d11")]
pub(crate) use gpui_renderer_d3d11::D3D11Session as GraphicsSession;

/// The first devices, being made on a helper thread while the rest of the start-up runs.
#[cfg(feature = "d3d11")]
pub(crate) use gpui_renderer_d3d11::EarlyDevices as EarlyGraphics;
#[cfg(not(feature = "d3d11"))]
pub(crate) enum EarlyGraphics {}

/// A start-up trace mark (`GPUI_TRACE_START`), see `gpui_renderer_d3d11::start_mark`.
#[inline]
pub(crate) fn start_mark(_step: &'static str) {
    #[cfg(feature = "d3d11")]
    gpui_renderer_d3d11::start_mark(_step);
}

/// The same for a step that comes again and again: only the first one is printed.
#[inline]
pub(crate) fn start_mark_once(_step: &'static str) {
    #[cfg(feature = "d3d11")]
    gpui_renderer_d3d11::start_mark_once(_step);
}

/// Starts making the devices now. `None` where there is nothing to start.
pub(crate) fn start_early_graphics() -> Option<EarlyGraphics> {
    #[cfg(feature = "d3d11")]
    {
        EarlyGraphics::start()
    }
    #[cfg(not(feature = "d3d11"))]
    {
        None
    }
}

#[cfg(not(feature = "d3d11"))]
#[derive(Clone)]
pub(crate) enum GraphicsSession {}

#[cfg(not(feature = "d3d11"))]
impl GraphicsSession {
    pub(crate) fn with_early_devices(
        _early: Option<EarlyGraphics>,
        _disable_direct_composition: bool,
    ) -> Result<Self> {
        anyhow::bail!(WINDOWING_REQUIRES_D3D11)
    }

    pub(crate) fn device_monitor(
        &self,
        _on_recovered: impl Fn(&Self) + Send + 'static,
    ) -> fn() -> Result<()> {
        match *self {}
    }

    fn uses_direct_composition(&self) -> bool {
        match *self {}
    }
}

/// Hidden Win32 tests use the real window procedure without creating a swap chain.
#[derive(Clone)]
pub(crate) enum WindowGraphics {
    D3D11(GraphicsSession),
    #[cfg(test)]
    Unrendered,
}

impl WindowGraphics {
    pub(crate) fn uses_direct_composition(&self) -> bool {
        match *self {
            Self::D3D11(ref session) => session.uses_direct_composition(),
            #[cfg(test)]
            Self::Unrendered => false,
        }
    }

    pub(crate) fn create_renderer(&self, _hwnd: HWND) -> Result<GraphicsRenderer> {
        match *self {
            #[cfg(feature = "d3d11")]
            Self::D3D11(ref session) => {
                let params = crate::direct_write::system_font_rendering_params();
                Ok(GraphicsRenderer::D3D11(
                    session.create_renderer(_hwnd, params.into())?,
                ))
            }
            #[cfg(not(feature = "d3d11"))]
            Self::D3D11(ref session) => match *session {},
            #[cfg(test)]
            Self::Unrendered => Ok(GraphicsRenderer::Unrendered),
        }
    }
}

pub(crate) enum GraphicsRenderer {
    /// Not made yet: the window has been created, the devices may still be in the making. Takes
    /// the size it is given and draws nothing.
    Waiting(Option<Size<DevicePixels>>),
    #[cfg(feature = "d3d11")]
    D3D11(gpui_renderer_d3d11::D3D11Renderer),
    #[cfg(test)]
    Unrendered,
}

impl GraphicsRenderer {
    pub(crate) fn waiting() -> Self {
        Self::Waiting(None)
    }

    /// The size a renderer that is not made yet was given.
    pub(crate) fn size_while_waiting(&self) -> Option<Size<DevicePixels>> {
        match *self {
            Self::Waiting(size) => size,
            _ => None,
        }
    }

    #[cfg(feature = "d3d11")]
    pub(crate) fn recover(
        &mut self,
        session: &GraphicsSession,
        presentable: bool,
    ) -> Option<Result<()>> {
        match self {
            Self::D3D11(renderer) => Some(session.recover_renderer(renderer, presentable)),
            // (made later, on the devices of that moment)
            Self::Waiting(_) => None,
            #[cfg(test)]
            Self::Unrendered => None,
        }
    }

    /// Whether this renderer draws with `session`'s devices: false for a window that was made
    /// while the devices were being replaced.
    #[cfg(feature = "d3d11")]
    pub(crate) fn is_current(&self, session: &GraphicsSession) -> bool {
        match self {
            Self::D3D11(renderer) => session.renderer_is_current(renderer),
            Self::Waiting(_) => true,
            #[cfg(test)]
            Self::Unrendered => true,
        }
    }

    /// Whether frames are being left undrawn on purpose (the fast start): the window asks for
    /// frames meanwhile.
    pub(crate) fn is_holding_frames(&self) -> bool {
        match *self {
            #[cfg(feature = "d3d11")]
            Self::D3D11(ref renderer) => renderer.is_holding_frames(),
            _ => false,
        }
    }

    /// True once when the frames left undrawn have to be made up for with a forced frame.
    pub(crate) fn take_hold_ended(&mut self) -> bool {
        match *self {
            #[cfg(feature = "d3d11")]
            Self::D3D11(ref mut renderer) => renderer.take_hold_ended(),
            _ => false,
        }
    }

    pub(crate) fn mark_drawable(&mut self) {
        match *self {
            #[cfg(feature = "d3d11")]
            Self::D3D11(ref mut renderer) => renderer.mark_drawable(),
            Self::Waiting(_) => {}
            #[cfg(test)]
            Self::Unrendered => {}
        }
    }

    pub(crate) fn resize(&mut self, _size: Size<DevicePixels>) {
        match *self {
            #[cfg(feature = "d3d11")]
            Self::D3D11(ref mut renderer) => renderer.resize(_size),
            Self::Waiting(ref mut size) => *size = Some(_size),
            #[cfg(test)]
            Self::Unrendered => {}
        }
    }

    pub(crate) fn draw(
        &mut self,
        _scene: &Scene,
        _background: WindowBackgroundAppearance,
    ) -> Result<()> {
        match *self {
            #[cfg(feature = "d3d11")]
            Self::D3D11(ref mut renderer) => renderer.draw(_scene, _background),
            Self::Waiting(_) => Ok(()),
            #[cfg(test)]
            Self::Unrendered => Ok(()),
        }
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn render_to_image(
        &mut self,
        _scene: &Scene,
        _background: WindowBackgroundAppearance,
    ) -> Result<gpui::BgraImage> {
        match *self {
            #[cfg(feature = "d3d11")]
            Self::D3D11(ref mut renderer) => renderer.render_to_image(_scene, _background),
            Self::Waiting(_) => anyhow::bail!("The window's renderer is not made yet"),
            #[cfg(test)]
            Self::Unrendered => anyhow::bail!("Cannot capture an unrendered test window"),
        }
    }

    pub(crate) fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        match *self {
            #[cfg(feature = "d3d11")]
            Self::D3D11(ref renderer) => renderer.sprite_atlas(),
            // (`open` makes the renderer before the window is given out: not reached)
            Self::Waiting(_) => Arc::new(gpui::HeadlessAtlas::default()),
            #[cfg(test)]
            Self::Unrendered => Arc::new(gpui::HeadlessAtlas::default()),
        }
    }

    pub(crate) fn gpu_specs(&self) -> Option<GpuSpecs> {
        match *self {
            #[cfg(feature = "d3d11")]
            Self::D3D11(ref renderer) => gpui_util::ResultExt::log_err(renderer.gpu_specs()),
            Self::Waiting(_) => None,
            #[cfg(test)]
            Self::Unrendered => None,
        }
    }
}
