//! DirectLook can receive the next keystroke before the list has answered the last one.
//! Keep deliberate presses in order, only across our own acknowledged transitions.
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::look::ipc::Arrow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Key {
    Step(Arrow),
    Delete,
}

#[derive(Default)]
pub(super) struct Keys {
    pub(super) step: Option<u64>,
    pub(super) pressed: Option<bool>,
    queued: VecDeque<(Instant, Key)>,
}

impl Keys {
    pub(super) fn cancel(&mut self) {
        self.pressed = None;
        self.queued.clear();
    }

    pub(super) fn waiting(&self) -> bool {
        !self.queued.is_empty()
    }

    pub(super) fn push(&mut self, key: Key, now: Instant) {
        // A blocked owner or held navigation key must not build up a long replay.
        if self.queued.len() >= 16 {
            self.cancel();
            return;
        }
        self.queued.push_back((now, key));
    }

    pub(super) fn next(&mut self, deleting: bool, loading: bool, now: Instant) -> Option<Key> {
        if deleting || self.step.is_some() { return None; }
        let &(when, key) = self.queued.front()?;
        if now.duration_since(when) > Duration::from_secs(2) {
            self.cancel();
            return None;
        }
        if loading && key == Key::Delete { return None; }
        self.queued.pop_front().map(|(_, k)| k)
    }

    pub(super) fn acknowledge(&mut self, id: u64) -> bool {
        if self.step != Some(id) { return false; }
        self.step = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_arrow_delete_waits_for_both_results_in_order() {
        let now = Instant::now();
        let mut keys = Keys::default();
        keys.push(Key::Delete, now);
        assert_eq!(keys.next(false, false, now), Some(Key::Delete));
        keys.push(Key::Step(Arrow::Right), now);
        keys.push(Key::Delete, now);
        assert_eq!(keys.next(true, false, now), None);
        assert_eq!(keys.next(false, false, now), Some(Key::Step(Arrow::Right)));
        keys.step = Some(7);
        assert!(!keys.acknowledge(6));
        assert_eq!(keys.next(false, false, now), None);
        assert!(keys.acknowledge(7));
        assert_eq!(keys.next(false, true, now), None);
        assert_eq!(keys.next(false, false, now), Some(Key::Delete));
        assert_eq!(keys.next(false, false, now), None);
    }

    #[test]
    fn cancellation_and_timeouts_never_replay_a_delete() {
        let now = Instant::now();
        let mut keys = Keys::default();
        keys.pressed = Some(false);
        keys.push(Key::Delete, now);
        keys.cancel();
        assert_eq!(keys.pressed, None);
        assert_eq!(keys.next(false, false, now), None);
        keys.push(Key::Delete, now);
        keys.push(Key::Delete, now + Duration::from_secs(2));
        assert_eq!(keys.next(false, false, now + Duration::from_secs(3)), None);
        assert!(!keys.waiting());
    }
}
