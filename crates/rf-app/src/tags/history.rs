//! Only tag edits can be replayed. Filesystem reconciliation invalidates
//! snapshots: undoing a tag must never attach it to a reused filename.
use std::sync::Arc;
use gpui::{App, Global};
use rf_core::tags::TagStore;
use crate::{fluent_menu::{Item, MenuIcon}, t};
use rf_ui::IconName as L;

struct Entry {
    store: Arc<TagStore>,
    text: String,
}

#[derive(Default)]
struct Journal {
    undo: Vec<Entry>,
    redo: Vec<Entry>,
}
impl Global for Journal {}

impl Journal {
    fn push(&mut self, before: Arc<TagStore>, text: String) {
        self.redo.clear();
        self.undo.push(Entry { store: before, text });
        // Account for large catalogs as well as long sequences of tiny edits.
        while self.undo.len() > 1 && (self.undo.len() > 30 ||
            self.undo.iter().map(|e| e.store.items.len() + e.store.defs.len()).sum::<usize>() > 320_000) {
            self.undo.remove(0);
        }
    }

    fn step(&mut self, current: Arc<TagStore>, redo: bool) -> Option<Arc<TagStore>> {
        let (from, to) = if redo { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        let Entry { mut store, text } = from.pop()?;
        // IDs already returned to clients must never be reassigned to a new tag.
        if store.next_id < current.next_id { Arc::make_mut(&mut store).next_id = current.next_id; }
        to.push(Entry { store: current, text });
        Some(store)
    }
}

pub(super) fn record(cx: &mut App, label: Option<&str>, before: Arc<TagStore>, after: &TagStore) {
    let journal = cx.default_global::<Journal>();
    let Some(label) = label else { *journal = Journal::default(); return };
    let name = before.defs.iter().zip(&after.defs).find(|(a,b)| a != b || before.parent(a.id) != after.parent(b.id)
        || before.folders(a.id) != after.folders(b.id)).map(|(a,_)| a)
        .or_else(|| before.defs.get(after.defs.len())).or_else(|| after.defs.get(before.defs.len()));
    let detail = name.map(|d| crate::i18n::td(&d.name)).or_else(|| {
        before.items.iter().find(|(k,v)| after.items.get(*k) != Some(*v)).map(|(_,v)| v)
            .or_else(|| after.items.iter().find(|(k,_)| !before.items.contains_key(*k)).map(|(_,v)| v))
            .and_then(|v| v.path.file_name()).map(|n| n.to_string_lossy().into_owned())
    }).unwrap_or_default();
    journal.push(before, format!("{}  {label}  {detail}", chrono::Local::now().format("%H:%M:%S")));
}

pub fn step(cx: &mut App, redo: bool) {
    let current = cx.global::<super::Tags>().0.clone();
    if let Some(store) = cx.default_global::<Journal>().step(current, redo) {
        super::publish(cx, store, |_| {});
    }
}

pub fn items(cx: &App) -> Vec<Item> {
    let history = cx.try_global::<Journal>();
    let mut rows = Vec::new();
    for (redo, title, icon) in [(false, t!("Etiket işlemini geri al"), L::Undo2), (true, t!("Etiket işlemini yinele"), L::Redo2)] {
        let stack = history.map(|h| if redo { &h.redo } else { &h.undo });
        let last = stack.and_then(|s| s.last());
        let label = last.map_or_else(|| title.to_string(), |e| format!("{title}  ·  {}", e.text));
        rows.push(Item::action(label, MenuIcon::Lucide(icon), move |_, cx| step(cx, redo)).enabled(last.is_some()));
    }
    if let Some(h) = history {
        let log: Vec<_> = h.undo.iter().rev().map(|e| Item::action(e.text.clone(), MenuIcon::None, |_,_| {}).enabled(false)).collect();
        if !log.is_empty() { rows.push(Item::sub(t!("Etiket geçmişi"), MenuIcon::Lucide(L::Clock), log)); }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::{Arc, Journal, TagStore};

    #[test]
    fn undo_and_redo_cover_the_whole_edit_and_keep_ids_unique() {
        let mut log = Journal::default();
        let a = Arc::new(TagStore::default());
        let mut b = (*a).clone();
        let id = b.add("group", 0);
        b.assign(&["one".into(), "two".into()], id);
        b.set_favorite(&["two".into()], true);
        log.push(a, String::new());
        let restored = log.step(b.clone().into(), false).unwrap();
        assert!(restored.next_id > id && restored.items.is_empty() && restored.def(id).is_none());
        assert_eq!(*log.step(restored, true).unwrap(), b);
        let back = log.step(b.into(), false).unwrap();
        log.push(back, String::new());
        assert!(log.redo.is_empty());
    }
}
