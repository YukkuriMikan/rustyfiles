//! Notification visibility is a temporary overlay, never a change to tray-order.json.

use super::{IconKey, Layout, TraySnapshot};
use rf_win::toasts::hint::SenderInfo;
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

// Some programs never withdraw a balloon. Use its host timestamp, not the
// latest refresh, so animation or re-enabling the setting cannot revive it.
const BALLOON_MS: u64 = 15_000;
const CLICK_MS: u64 = 500;

pub(super) fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

#[derive(Default)]
pub(super) struct Alerts {
    pub enabled: bool,
    pub sources: Vec<SenderInfo>,
    acknowledged: HashSet<SenderInfo>,
    clicked: HashMap<IconKey, u64>,
    settling: HashMap<IconKey, u64>,
}

impl Alerts {
    pub fn new(enabled: bool) -> Self {
        Self { enabled, ..Self::default() }
    }

    pub fn replace(&mut self, sources: Vec<SenderInfo>) {
        self.acknowledged.retain(|s| sources.contains(s));
        self.sources = sources;
    }

    pub fn clicked(&mut self, snap: &TraySnapshot, key: IconKey, now: u64) -> bool {
        if !self.enabled { return false; }
        let mut changed = false;
        if let Some((seq, at)) = snap.icons.iter().find(|ic| ic.key == key).and_then(|ic| ic.balloon)
            && at.saturating_add(BALLOON_MS) > now
        {
            changed = self.clicked.insert(key, seq) != Some(seq);
        }
        for s in &self.sources {
            if sender_icon(snap, s) == Some(key) {
                changed |= self.acknowledged.insert(s.clone());
            }
        }
        if changed {
            // Do not move a different icon under the second click of a double-click.
            self.settling.insert(key, now + CLICK_MS);
        }
        changed
    }

    /// Apply after pins and the normal width cap. Return the next required wakeup.
    pub fn reveal(&mut self, snap: Option<&TraySnapshot>, lay: &mut Layout, now: u64) -> Option<u64> {
        if !self.enabled { return None; }
        self.clicked.retain(|&key, seq| snap.is_some_and(|s| s.icons.iter().any(|ic|
            ic.key == key && ic.balloon.is_some_and(|(n, _)| n == *seq))));
        self.settling.retain(|&key, until| *until > now && snap.is_some_and(|s| s.icons.iter().any(|ic| ic.key == key)));
        let snap = snap?;
        let mut next = self.settling.values().copied().min();
        let mut active: HashSet<_> = self.sources.iter().filter(|s| !self.acknowledged.contains(*s))
            .filter_map(|s| sender_icon(snap, s)).collect();
        active.extend(self.settling.keys().copied());
        for ic in &snap.icons {
            let Some((seq, at)) = ic.balloon else { continue };
            let until = at.saturating_add(BALLOON_MS);
            if self.clicked.get(&ic.key) != Some(&seq) && until > now {
                active.insert(ic.key);
                next = Some(next.map_or(until, |t| t.min(until)));
            }
        }
        lay.overflow.retain(|&i| {
            if active.contains(&snap.icons[i].key) {
                lay.visible.push(i);
                false
            } else {
                true
            }
        });
        lay.chevron = !lay.overflow.is_empty();
        next
    }
}

// Prefer process identity. Many classic Win32 programs have no AppUserModelID.
// Accept an exact executable or display name, never a substring of a message.
// A tie (e.g. several tray icons of one program) must not promote an unrelated icon.
fn sender_icon(snap: &TraySnapshot, s: &SenderInfo) -> Option<IconKey> {
    let mut best = 0;
    let mut key = None;
    for icon in &snap.icons {
        let exe = snap.programs.get(&icon.key).map_or("", String::as_str);
        let file = exe.rsplit(['\\', '/']).next().unwrap_or(exe);
        let name = file.rsplit_once('.').filter(|(_, ext)| ext.eq_ignore_ascii_case("exe")).map_or(file, |(stem, _)| stem);
        let tip = icon.tip.lines().next().unwrap_or("").trim();
        let exact = !s.app_id.is_empty() && icon.app_id.as_ref().is_some_and(|id| id.eq_ignore_ascii_case(&s.app_id));
        let program = !s.app_id.is_empty() && [exe, file, name].iter().any(|p| p.eq_ignore_ascii_case(&s.app_id));
        let display = !s.app.is_empty() && [file, name].iter().any(|p| p.eq_ignore_ascii_case(&s.app));
        let label = !s.app.is_empty() && tip.eq_ignore_ascii_case(&s.app);
        let score = (exact as u8) * 8 + (program as u8) * 4 + (display as u8) * 2 + label as u8;
        if score > best {
            best = score;
            key = Some(icon.key);
        } else if score == best {
            key = None;
        }
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dock::tray_source::test_snapshot;

    fn source(id: u32) -> SenderInfo {
        SenderInfo { id, created: 42, app_id: "org.test.Mail".into(), app: "Mail".into() }
    }

    fn visible(a: &mut Alerts, snap: &TraySnapshot, now: u64) -> Vec<usize> {
        let mut lay = Layout { visible: vec![1], overflow: vec![0, 2, 3, 4, 5], chevron: true };
        a.reveal(Some(snap), &mut lay, now);
        assert_eq!(lay.visible.len() + lay.overflow.len(), 6);
        assert!(lay.visible.iter().all(|i| !lay.overflow.contains(i)));
        lay.visible
    }

    #[test]
    fn only_new_balloons_reveal_after_click_expiry_or_withdrawal() {
        let mut snap = test_snapshot(0);
        snap.icons[0].balloon = Some((1, 100));
        let mut a = Alerts::default();
        assert_eq!(visible(&mut a, &snap, 100), [1]);
        a.enabled = true;
        assert_eq!(visible(&mut a, &snap, 100), [1, 0]);
        assert!(a.clicked(&snap, 101, 110));
        assert_eq!(visible(&mut a, &snap, 111), [1, 0]);
        assert_eq!(visible(&mut a, &snap, 110 + CLICK_MS), [1]);
        snap.icons[0].balloon = Some((2, 1000));
        assert_eq!(visible(&mut a, &snap, 1000), [1, 0]);
        assert_eq!(visible(&mut a, &snap, 1000 + BALLOON_MS), [1]);
        snap.icons[0].balloon = Some((3, 20000));
        assert_eq!(visible(&mut a, &snap, 20000), [1, 0]);
        snap.icons[0].balloon = None;
        assert_eq!(visible(&mut a, &snap, 20001), [1]);
    }

    #[test]
    fn center_follows_replacements_and_dismissal_without_mutating_notifications() {
        let mut snap = test_snapshot(0);
        snap.programs.insert(101, "mail.exe".into());
        let mut a = Alerts::new(true);
        a.replace(vec![source(1), source(2)]);
        assert_eq!(visible(&mut a, &snap, 0), [1, 0]);
        assert!(a.clicked(&snap, 101, 1));
        assert_eq!(a.sources.len(), 2);
        a.replace(vec![source(2)]);
        assert_eq!(visible(&mut a, &snap, 1000), [1]);
        a.replace(vec![source(3)]);
        assert_eq!(visible(&mut a, &snap, 1001), [1, 0]);
        snap.icons[0].balloon = Some((1, 1010));
        assert_eq!(visible(&mut a, &snap, 1010 + BALLOON_MS), [1, 0]);
        a.replace(vec![]);
        assert_eq!(visible(&mut a, &snap, 1011 + BALLOON_MS), [1]);
    }

    #[test]
    fn match_by_identity_first_and_skip_ambiguous_or_partial_names() {
        let mut snap = test_snapshot(0);
        snap.programs.insert(101, "MailHelper.exe".into());
        assert_eq!(sender_icon(&snap, &source(1)), None);
        snap.programs.insert(102, "Mail.exe".into());
        snap.programs.insert(103, "MAIL.exe".into());
        assert_eq!(sender_icon(&snap, &source(1)), None);
        snap.icons[0].app_id = Some("org.test.mail".into());
        assert_eq!(sender_icon(&snap, &source(1)), Some(101));
    }
}
