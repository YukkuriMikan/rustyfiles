//! DirectLook owns its last normal frame. Keep it separate from directlook.toml,
//! which the file manager can rewrite while a preview is being moved.
use std::path::Path;

use gpui::{App, AppContext, Bounds, DisplayId, Global, Pixels, Task, Window, WindowBounds, WindowId, point, px, size};
use serde::{Deserialize, Serialize};

use super::config::LookSettings;

/// Logical pixels relative to the display, as for the file manager (issue 1380).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Placement {
    display: String,
    offset: [f32; 2],
    size: [f32; 2],
}

impl Placement {
    fn fit(&self, origin: Option<gpui::Point<Pixels>>, area: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
        let [w, h] = self.size;
        if !w.is_finite() || !h.is_finite() || w < 320. || h < 180. || area.size.width < px(320.) || area.size.height < px(180.) {
            return None;
        }
        let [x, y] = self.offset;
        let start = origin.filter(|_| x.is_finite() && y.is_finite()).map(|p| p + point(px(x), px(y)));
        let mut b = crate::fit_window_bounds(size(px(w), px(h)), start, area);
        b.origin.x = b.origin.x.min(area.right() - b.size.width).max(area.left());
        b.origin.y = b.origin.y.min(area.bottom() - b.size.height).max(area.top());
        Some(b)
    }

    fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        let bytes = serde_json::to_vec(self)?;
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, path).inspect_err(|_| { let _ = std::fs::remove_file(tmp); })
    }
}

#[derive(Default)]
pub(super) struct Memory {
    saved: Option<Placement>,
    open: Vec<(WindowId, Placement)>,
    writing: Option<Task<()>>,
}

impl Global for Memory {}

fn path() -> Option<std::path::PathBuf> {
    crate::settings::app_dir().map(|dir| dir.join("directlook-window.json"))
}

impl Memory {
    /// Read once before the UI starts. Reopening during a save uses the in-memory value.
    pub(super) fn load() -> Self {
        let saved = path().and_then(|p| rf_core::read_config(&p).ok()).and_then(|text| serde_json::from_str(&text).ok());
        Self { saved, ..Self::default() }
    }

    pub(super) fn install(self, cx: &mut App) {
        cx.set_global(self);
        cx.on_window_closed(|cx, id| {
            let memory = cx.global_mut::<Self>();
            if let Some(i) = memory.open.iter().position(|(key, _)| *key == id) {
                let (_, placement) = memory.open.remove(i);
                Self::save(placement, cx);
            }
        }).detach();
        cx.on_app_quit(|cx| {
            if let Some((_, latest)) = cx.global_mut::<Self>().open.pop() {
                Self::save(latest, cx);
            }
            let writing = cx.global_mut::<Self>().writing.take();
            async move {
                if let Some(task) = writing { task.await; }
            }
        }).detach();
    }

    fn save(placement: Placement, cx: &mut App) {
        if !cx.global::<LookSettings>().look_remember_window || cx.global::<Self>().saved.as_ref() == Some(&placement) {
            return;
        }
        let memory = cx.global_mut::<Self>();
        memory.saved = Some(placement.clone());
        let previous = memory.writing.take();
        let task = cx.background_spawn(async move {
            // Two previews can close in one frame. Commit in the same order.
            if let Some(task) = previous { task.await; }
            if let Some(p) = path() && let Err(e) = placement.save(&p) {
                log::warn!("DirectLook: cannot save window placement: {e}");
            }
        });
        cx.global_mut::<Self>().writing = Some(task);
    }
}

/// Keep the last valid normal frame while the HWND still exists. The final
/// bounds notification can arrive after destruction (issue 1380).
pub(super) fn capture(hwnd: isize, window: &Window, cx: &mut App) {
    if !cx.global::<LookSettings>().look_remember_window || rf_win::window::is_minimized(hwnd) {
        return;
    }
    #[cfg(windows)]
    if !matches!(rf_win::window::rect(hwnd), Some((_, false))) {
        return;
    }
    let WindowBounds::Windowed(b) = window.window_bounds() else { return };
    if b.size.width < px(320.) || b.size.height < px(180.) { return; }
    // WM_MOVE can precede GPUI's display change. Prefer the actual monitor
    // when a preview crosses displays with different scale factors.
    let current = window.display(cx);
    let display = rf_win::dock::monitors::monitor_of_window(hwnd).and_then(|h| {
        let matches = |id| u64::from(id) == h as u64;
        current.as_ref().filter(|d| matches(d.id())).cloned()
            .or_else(|| cx.displays().into_iter().find(|d| matches(d.id())))
    }).or(current);
    let Some(d) = display else { return };
    let Ok(uuid) = d.uuid() else { return };
    let offset = b.origin - d.bounds().origin;
    let frame = Placement {
        display: uuid.to_string(),
        offset: [offset.x.into(), offset.y.into()],
        size: [b.size.width.into(), b.size.height.into()],
    };
    let id = window.window_handle().window_id();
    let memory = cx.global_mut::<Memory>();
    memory.open.retain(|(key, _)| *key != id);
    memory.open.push((id, frame));
}

pub(super) fn restore(cx: &App) -> Option<(Bounds<Pixels>, DisplayId)> {
    if !cx.global::<LookSettings>().look_remember_window { return None; }
    let saved = cx.try_global::<Memory>()?.saved.as_ref()?;
    let screen = cx.displays().into_iter().find(|d| d.uuid().is_ok_and(|id| id.to_string() == saved.display));
    let origin = screen.as_ref().map(|d| d.bounds().origin);
    let d = screen.or_else(|| cx.primary_display())?;
    Some((saved.fit(origin, d.visible_bounds())?, d.id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> Placement {
        Placement { display: "second".into(), offset: [100., 80.], size: [840., 520.] }
    }

    #[test]
    fn a_moved_monitor_keeps_the_offset_and_size() {
        let origin = point(px(-1920.), px(-600.));
        let area = Bounds::new(origin, size(px(1920.), px(1040.)));
        let b = frame().fit(Some(origin), area).unwrap();
        assert_eq!(b, Bounds::new(point(px(-1820.), px(-520.)), size(px(840.), px(520.))));
    }

    #[test]
    fn a_missing_or_smaller_screen_keeps_the_preview_reachable() {
        let area = Bounds::new(point(px(0.), px(40.)), size(px(1200.), px(800.)));
        let centered = frame().fit(None, area).unwrap();
        assert_eq!(centered.center(), area.center());
        let shifted = Placement { offset: [430., -10.], ..frame() }.fit(Some(area.origin), area).unwrap();
        assert_eq!(shifted.right(), area.right());
        assert_eq!(shifted.top(), area.top());
        let large = Placement { size: [3200., 1800.], ..frame() };
        assert_eq!(large.fit(None, area), Some(area));
        for size in [[0., 0.], [f32::NAN, 750.], [640., 1.]] {
            assert!(Placement { size, ..frame() }.fit(None, area).is_none());
        }
    }

    #[test]
    fn placement_round_trips_without_preview_paths() {
        let p = std::env::temp_dir().join(format!("rf-look-frame-{}.json", std::process::id()));
        frame().save(&p).unwrap();
        let text = rf_core::read_config(&p).unwrap();
        assert_eq!(serde_json::from_str::<Placement>(&text).unwrap(), frame());
        std::fs::remove_file(p).unwrap();
    }
}
