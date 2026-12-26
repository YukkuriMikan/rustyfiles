//! The dock keeps a badge count and, when temporary tray icons are enabled, sender
//! identities. The panel and the directory watcher share a feed. Notification text
//! is never retained here. Changing the mode invalidates queued worker results.

use futures::StreamExt;
use gpui::*;
use rf_win::toasts::hint::{Dot, DotCount};
use rf_win::toasts::{self, Access};

use super::right::RightIsland;

pub struct NotifState {
    pub access: Access,
    pub count: usize,
    dot: Option<Dot>,
    tracking: bool,
    epoch: u64,
    /// The bell's panel is open (it reads the list itself, so the worker's hint reads are paused).
    panel_open: bool,
    right: Entity<RightIsland>,
    /// The channel the worker's thread tells through (kept so that a worker started later uses the same task).
    tx: futures::channel::mpsc::UnboundedSender<(u64, DotCount)>,
}

impl Global for NotifState {}

/// Sets the state up (nothing runs yet): called once, when the right island exists.
pub fn init(right: Entity<RightIsland>, cx: &mut App) {
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<(u64, DotCount)>();
    cx.set_global(NotifState { access: Access::NotAsked, count: 0, dot: None, tracking: false, epoch: 0, panel_open: false, right, tx });
    cx.spawn(async move |cx| {
        while let Some((epoch, c)) = rx.next().await {
            cx.update(|cx| {
                if cx.try_global::<NotifState>().is_some_and(|s| s.epoch == epoch && !s.panel_open) {
                    apply(c, cx);
                }
            });
        }
    })
    .detach();
    sync(cx);
}

fn apply(c: DotCount, cx: &mut App) {
    let Some(state) = cx.try_global::<NotifState>() else { return };
    if state.tracking {
        super::tray_strip::set_sources(c.sources, cx);
    }
    let right = {
        let s = cx.global_mut::<NotifState>();
        // (a count that arrives after the setting went off is not shown)
        if s.dot.is_none() || (s.access == c.access && s.count == c.count) {
            return;
        }
        s.access = c.access;
        s.count = c.count;
        s.right.clone()
    };
    redraw_bells(right, cx);
}

/// Every dock's bell draws again (the badge is read from here by the right island of each monitor's dock, not only by the home one's).
fn redraw_bells(home: Entity<RightIsland>, cx: &mut App) {
    let id = home.entity_id();
    home.update(cx, |_, cx| cx.notify());
    for other in super::host::right_islands(cx) {
        if other.entity_id() != id {
            other.update(cx, |_, cx| cx.notify());
        }
    }
}

/// Starts or stops the worker to match the setting.
pub fn sync(cx: &mut App) {
    if !cx.has_global::<NotifState>() {
        return;
    }
    let settings = cx.try_global::<crate::settings::Settings>();
    let tracking = settings.is_some_and(|s| s.dock_tray_alerts);
    let on = tracking || settings.is_none_or(|s| s.dock_own_notifications);
    let state = cx.global_mut::<NotifState>();
    if on == state.dot.is_some() && tracking == state.tracking {
        return;
    }
    state.dot = None;
    state.tracking = tracking;
    state.epoch += 1;
    if on {
        let epoch = state.epoch;
        let tx = state.tx.clone();
        let dot = toasts::hint::start_tracking(tracking, move |c| {
            let _ = tx.unbounded_send((epoch, c));
        });
        log::debug!("notifications: the badge's count is followed (the folder is watched: {})", dot.hinted());
        let s = cx.global_mut::<NotifState>();
        // (switched on while the panel is open: the worker starts paused)
        dot.pause(s.panel_open);
        s.dot = Some(dot);
    } else {
        let right = {
            let s = cx.global_mut::<NotifState>();
            s.dot = None;
            s.count = 0;
            s.right.clone()
        };
        redraw_bells(right, cx);
    }
}

/// The bell's panel opened or went away. While it is open the worker reads nothing for the folder's changes (the panel polls the list
/// every 2 s); when it goes away the worker makes one read for what changed meanwhile.
pub fn panel_open(open: bool, cx: &mut App) {
    if !cx.has_global::<NotifState>() {
        return;
    }
    let s = cx.global_mut::<NotifState>();
    s.panel_open = open;
    if let Some(dot) = s.dot.as_ref() {
        dot.pause(open);
    }
}

/// The number on the bell's badge (issue 1953): the count of notifications, while the badge is worn.
pub fn badge(cx: &App) -> Option<usize> {
    if cx.try_global::<crate::settings::Settings>().is_some_and(|s| !s.dock_own_notifications) { return None; }
    cx.try_global::<NotifState>().filter(|s| s.dot.is_some() && toasts::dot_visible(s.access, s.count)).map(|s| s.count)
}

/// The open panel found this: the badge follows at once, and the worker takes it as the count.
pub fn told_by_panel(snapshot: &toasts::Snapshot, cx: &mut App) {
    let Some(s) = cx.try_global::<NotifState>() else { return };
    let c = DotCount::from_panel(snapshot, s.tracking);
    if let Some(dot) = s.dot.as_ref() {
        dot.set(c.clone());
    }
    apply(c, cx);
}

/// The last count (for the panel's first guess at its height before the list has been read).
pub fn last_count(cx: &App) -> usize {
    cx.try_global::<NotifState>().map_or(0, |s| s.count)
}
