//! The badges programs put on their taskbar buttons (a chat's unread count): the dock shows them on the app's icon (issue 705).
//!
//! HOW THEY COME. A program calls `ITaskbarList3::SetOverlayIcon`. That interface runs in the program's own process: its `HrInit`
//! finds the first window of class `Shell_TrayWnd`, reads that window's `TaskbandHWND` property, and from then on sends its calls to
//! the window the property names, as plain messages: [`MSG_OVERLAY`] with the program's window in `wParam` and the badge in `lParam`
//! (none takes the badge away), `WM_USER+85` the badge's text, `WM_USER+64` / `+65` the progress bar, and more. Explorer's taskbar
//! buttons are that window. While the tray host runs, the first `Shell_TrayWnd` is ours; with the setting on, its `TaskbandHWND`
//! names a window of the tray host ([`taskband`]), which keeps the badge here and passes EVERY message on to Explorer's window, so
//! Explorer's taskbar shows what it always did. (Tried on Windows 10 22H2 with a test window's badge, text and progress, and with
//! Telegram's unread count. Cairo shell's `TasksService.cs` reads the same numbers.)
//!
//! NOT SEEN. The interface reads the property at `HrInit` and keeps the window while that window lives; it looks again only when the
//! window is gone (tried: a test program's badge, set while one dock ran, reached the next dock after a restart). So a program that
//! was running before the setting went on keeps sending to Explorer's window, which never goes away, and its badge shows here only
//! after the program is restarted. The other way round costs nothing: when the tray host stops, its window goes, and programs that
//! used it find Explorer's again with their next call.
//!
//! The badge is kept as a picture read at once (the icon handle belongs to the sender and is gone when its call returns), for the
//! window it was set on. Nothing of it is logged.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::trayhost::IconBitmap;

/// `ITaskbarList3::SetOverlayIcon`'s message to the taskbar buttons' window: `WM_USER + 79`.
pub const MSG_OVERLAY: u32 = 0x0400 + 79;

/// One window's badge. `generation` is new for every picture set, so a reader knows a changed one without comparing pixels.
#[derive(Clone, Debug)]
pub struct Badge {
    pub picture: Arc<IconBitmap>,
    pub generation: u64,
}

static ON: AtomicBool = AtomicBool::new(false);
static NEXT: AtomicU64 = AtomicU64::new(1);
static BADGES: Mutex<Option<HashMap<isize, Badge>>> = Mutex::new(None);
static NOTIFY: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// The window the tray host's `Shell_TrayWnd` names in its `TaskbandHWND` property: its own (`ours`) while badges are wanted and it
/// has one, Explorer's otherwise.
pub fn taskband(wanted: bool, ours: isize, explorers: isize) -> isize {
    if wanted && ours != 0 { ours } else { explorers }
}

/// What one overlay message does to the badges; `true` when something the dock shows changed. `picture` is `None` when the badge is
/// taken away. Windows that are gone (`alive` says no) lose theirs on the way, so a closed program's badge does not stay.
pub fn apply(badges: &mut HashMap<isize, Badge>, hwnd: isize, picture: Option<IconBitmap>, generation: u64, alive: impl Fn(isize) -> bool) -> bool {
    let before = badges.len();
    badges.retain(|h, _| alive(*h));
    let mut changed = badges.len() != before;
    if hwnd == 0 {
        return changed;
    }
    match picture {
        Some(p) => {
            badges.insert(hwnd, Badge { picture: Arc::new(p), generation });
            changed = true;
        }
        None => changed |= badges.remove(&hwnd).is_some(),
    }
    changed
}

/// Turns the badges on or off (the setting). Turning them off forgets every badge.
pub fn set_enabled(on: bool) {
    if ON.swap(on, Ordering::SeqCst) && !on {
        clear();
    }
}

/// Whether the setting asks for badges.
pub fn enabled() -> bool {
    ON.load(Ordering::SeqCst)
}

/// `changed` is called (on the tray host's thread) whenever a badge comes, changes or goes. Only the first call counts.
pub fn on_change(changed: impl Fn() + Send + Sync + 'static) {
    let _ = NOTIFY.set(Box::new(changed));
}

/// A badge was set on window `hwnd` (`None`: taken away). Called by the tray host.
pub fn overlay(hwnd: isize, picture: Option<IconBitmap>, alive: impl Fn(isize) -> bool) {
    if !enabled() {
        return;
    }
    let generation = NEXT.fetch_add(1, Ordering::Relaxed);
    let set = picture.is_some();
    let changed = {
        let mut guard = BADGES.lock().unwrap_or_else(|e| e.into_inner());
        apply(guard.get_or_insert_with(HashMap::new), hwnd, picture, generation, alive)
    };
    if changed {
        log::debug!("dock: window {hwnd:#x} {} a badge", if set { "has" } else { "no longer has" });
        notify();
    }
}

/// Forgets every badge (the setting went off, the tray host stopped: nothing would take them away any more).
pub fn clear() {
    let had = BADGES.lock().unwrap_or_else(|e| e.into_inner()).take().is_some_and(|b| !b.is_empty());
    if had {
        notify();
    }
}

/// The badge of the first of `windows` that has one.
pub fn of(windows: &[isize]) -> Option<Badge> {
    let guard = BADGES.lock().unwrap_or_else(|e| e.into_inner());
    let badges = guard.as_ref()?;
    windows.iter().find_map(|h| badges.get(h).cloned())
}

fn notify() {
    if let Some(f) = NOTIFY.get() {
        f();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pic() -> IconBitmap {
        IconBitmap::new(1, 1, vec![0, 0, 255, 255]).unwrap()
    }

    #[test]
    fn the_taskband_is_ours_only_while_badges_are_wanted_and_we_have_a_window() {
        assert_eq!(taskband(true, 7, 9), 7);
        assert_eq!(taskband(false, 7, 9), 9, "off: Explorer's, as before");
        assert_eq!(taskband(true, 0, 9), 9, "no window of ours: Explorer's");
    }

    #[test]
    fn a_badge_comes_changes_and_goes_with_its_window() {
        let mut b = HashMap::new();
        let all = |_: isize| true;
        assert!(apply(&mut b, 10, Some(pic()), 1, all), "a badge comes");
        assert!(apply(&mut b, 10, Some(pic()), 2, all), "a new picture is news");
        assert_eq!(b[&10].generation, 2);
        assert!(apply(&mut b, 10, None, 3, all), "taken away");
        assert!(!apply(&mut b, 10, None, 4, all), "taken away again: nothing new");
        assert!(!apply(&mut b, 0, Some(pic()), 5, all), "no window, no badge");
        assert!(b.is_empty());
    }

    #[test]
    fn a_closed_windows_badge_goes_with_the_next_message() {
        let mut b = HashMap::new();
        apply(&mut b, 10, Some(pic()), 1, |_| true);
        assert!(apply(&mut b, 20, None, 2, |h| h != 10), "10 is gone: its badge too, though 20 had none");
        assert!(b.is_empty());
    }
}
