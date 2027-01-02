//! Read-only catalog audit. A missing share must never offer mass cleanup.
use std::collections::BTreeMap;
use gpui::*;
use rf_core::tags::TagStore;
use serde_json::{Value, json};
use crate::{fluent_menu::{self, Item, Menu, MenuIcon}, t};
use super::{Tags, Disk};

pub(super) fn report(store: &TagStore, check_paths: bool) -> Vec<Value> {
    let counts = super::tree::counts(store);
    let mut results = Vec::new();
    let mut exact = BTreeMap::new();
    let mut similar = BTreeMap::new();
    // Parents precede their children, so a proposal cannot target a descendant.
    for (d, _, branch) in store.tree() {
        let name = crate::i18n::td(&d.name);
        let key = name.trim().to_lowercase();
        let compact: String = key.chars().filter(|c| c.is_alphanumeric()).collect();
        let duplicate = *exact.entry(key).or_insert(d.id);
        let candidate = *similar.entry(compact.clone()).or_insert(d.id);
        if !branch && !counts.contains_key(&d.id) {
            results.push(json!({"kind":"empty","id":d.id,"name":name}));
        }
        if duplicate != d.id || (!compact.is_empty() && candidate != d.id) {
            let (kind, target) = if duplicate != d.id { ("duplicate", duplicate) } else { ("similar", candidate) };
            results.push(json!({"kind":kind,"id":d.id,"name":name,"suggested_target":target}));
        }
    }
    if check_paths {
        let clouds = super::cloud_folders();
        let mut disks = BTreeMap::new();
        for item in store.items.values() {
            let p = &item.path;
            let disk = *disks.entry(super::root_of(p)).or_insert_with(|| super::disk_of(p));
            let kind = if disk == Disk::Other { "unverified" }
                else if super::look(p).is_ok() { continue }
                else if super::is_gone(p, &clouds, |_| disk) { "missing" }
                else { "unverified" };
            results.push(json!({"kind":kind,"path":p,"ids":item.tags}));
        }
    }
    results
}

fn show_results(store: &TagStore, report: &[Value], paths: bool, window: &mut Window, cx: &mut App) {
    let mut items = Vec::new();
    for (kind, label) in [("empty", t!("Kullanılmayan etiketler")), ("duplicate", t!("Aynı adlı etiketler")),
        ("similar", t!("Benzer etiketler")), ("missing", t!("Bulunamayan yollar")), ("unverified", t!("Doğrulanamayan yollar"))] {
        if !paths && matches!(kind, "missing" | "unverified") { continue; }
        let mut entries = Vec::new();
        for row in report.iter().filter(|r| r["kind"] == kind) {
            if let Some(path) = row["path"].as_str() {
                let path = path.to_string();
                entries.push(Item::action(path.clone(), MenuIcon::None, move |_,cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
                }));
            } else if let Some(id) = row["id"].as_u64() {
                let id = id as u32;
                let target = row["suggested_target"].as_u64().map(|v| v as u32);
                let mut title = format!("{}  #{}", row["name"].as_str().unwrap_or_default(), id);
                if let Some(d) = target.and_then(|i| store.def(i)) {
                    title.push_str(&format!(" → {}  #{}", crate::i18n::td(&d.name),d.id));
                }
                entries.push(Item::action(title, MenuIcon::None, move |w,cx| super::bulk::confirm(vec![id], target, w,cx)));
            }
        }
        let title = format!("{}  ({})",label,entries.len());
        if entries.is_empty() {
            items.push(Item::action(title, MenuIcon::None, |_,_| {}).enabled(false));
        } else if entries.len() > 100 {
            let mut pages = Vec::new();
            while !entries.is_empty() {
                let start = pages.len()*100;
                let end = entries.len().min(100);
                pages.push(Item::sub(format!("{}–{}",start+1,start+end), MenuIcon::None, entries.drain(..end).collect()));
            }
            items.push(Item::sub(title, MenuIcon::None, pages));
        } else {
            items.push(Item::sub(title, MenuIcon::None, entries));
        }
    }
    if !paths {
        items.push(Item::action(t!("Dosya yollarını denetle"), MenuIcon::None, |w,cx| scan(true,w,cx)));
    }
    fluent_menu::show_context(Menu { quick: Vec::new(), items }, window.mouse_position(), window, cx);
}

fn scan(paths: bool, window: &mut Window, cx: &mut App) {
    let handle = window.window_handle();
    let snapshot = cx.global::<Tags>().0.clone();
    let job = cx.background_spawn(async move {
        let rows = report(&snapshot,paths);
        (snapshot, rows)
    });
    cx.spawn(async move |cx| {
        let (snapshot, rows) = job.await;
        let _ = handle.update(cx, |_, w, cx| {
            if !std::sync::Arc::ptr_eq(&snapshot, &cx.global::<Tags>().0) {
                crate::prompt::notice(t!("Etiket bakımı"), t!("Etiketler değişti. Yeniden deneyin.").into(),w,cx);
                return;
            }
            show_results(&snapshot, &rows, paths,w,cx);
        });
    }).detach();
}

pub fn show(window: &mut Window, cx: &mut App) { scan(false,window,cx); }

#[cfg(test)]
mod tests {
    use super::{TagStore, report};
    #[test]
    fn audit_does_not_offer_parent_cleanup_or_modify_data() {
        let mut t = TagStore::default();
        let a = t.add("My clips", 1);
        let b = t.add("My-Clips", 2);
        let c = t.add("MY CLIPS", 3);
        t.set_parent(b, Some(a));
        let before = t.clone();
        let rows = report(&t, false);
        assert!(rows.iter().any(|r| r["id"]==b && r["kind"]=="similar" && r["suggested_target"]==a));
        assert!(rows.iter().any(|r| r["id"]==c && r["kind"]=="duplicate" && r["suggested_target"]==a));
        assert!(!rows.iter().any(|r| r["id"]==a));
        assert!(before==t);
    }
}
