//! Shared tag actions for the sidebar, file menus and Settings.
use std::path::PathBuf;

use gpui::*;
use rf_core::tags::TagStore;
use rf_ui::IconName as L;

use super::{Tags, color, update};
use crate::fluent_menu::{self, Item, Menu, MenuIcon};
use crate::{prompt, t};

// Make the new row reachable even when the target group was folded.
pub(super) fn reveal(parent: Option<u32>, cx: &mut App) {
    let mut ancestor = parent;
    while let Some(id) = ancestor {
        super::tree::List::Sidebar.set(id, true, cx);
        ancestor = cx.global::<Tags>().0.parent(id);
    }
    if cx.global::<crate::settings::Settings>().sidebar_section_folded("tags") {
        crate::settings::update(cx, |s| s.toggle_sidebar_section("tags"));
    }
}

pub fn move_tag(id: u32, target: rf_core::tags::TagDrop, cx: &mut App) {
    let mut moved = false;
    update(cx, |store| moved = store.move_tag(id, target));
    if moved {
        reveal(cx.global::<Tags>().0.parent(id), cx);
    }
}

fn child_slots(store: &TagStore, parent: u32) -> Vec<usize> {
    store.defs.iter().enumerate().filter_map(|(i, d)| (store.parent(d.id) == Some(parent)).then_some(i)).collect()
}

fn apply_child_order(store: &mut TagStore, before: &TagStore, parent: u32, order: &[(usize, String)]) {
    // Definitions of other families can be interleaved. Reuse only the direct
    // children's slots and never overwrite edits made while looking up readings.
    let slots = child_slots(before, parent);
    if store.defs != before.defs || slots != child_slots(store, parent) { return; }
    for (to, &(from, _)) in slots.into_iter().zip(order) {
        store.defs[to] = before.defs[from].clone();
    }
}

pub(super) fn sort_children(id: u32, cx: &mut App) {
    let before = cx.global::<Tags>().0.clone();
    let mut order: Vec<_> = child_slots(&before, id).into_iter()
        .map(|i| (i, crate::i18n::td(&before.defs[i].name))).collect();
    if order.len() < 2 { return; }
    cx.spawn(async move |cx| {
        let order = cx.background_spawn(async move {
            #[cfg(windows)]
            rf_win::collate::sort_by_japanese_reading(&mut order);
            #[cfg(not(windows))]
            order.sort_by(|a,b| rf_core::sort::natural_cmp(&a.1, &b.1));
            order
        }).await;
        let _ = cx.update(|cx| super::edit(cx, t!("Alt etiketleri Japonca okunuşa göre sırala"), |store| {
            apply_child_order(store, &before, id, &order);
        }));
    }).detach();
}

#[cfg(test)]
mod tests {
    use super::{TagStore, apply_child_order, child_slots};

    #[test]
    fn only_direct_children_change_slots_and_pending_edits_are_respected() {
        let mut store = TagStore::default();
        let parent = store.add("group", 0);
        let b = store.add("もも", 1);
        let leaf = store.add("leaf", 2);
        let other = store.add("other", 3);
        let a = store.add("いちご", 4);
        store.set_parent(b, Some(parent));
        store.set_parent(leaf, Some(b));
        store.set_parent(a, Some(parent));
        store.assign(&["one".into()], b);
        let before = store.clone();
        let [first, last] = child_slots(&store, parent)[..] else { panic!() };
        let order = [(last, "いちご".into()), (first, "もも".into())];
        apply_child_order(&mut store, &before, parent, &order);
        let mut expected = before.clone();
        expected.defs.swap(first, last);
        assert_eq!(store, expected);
        let mut moved = before.clone();
        moved.set_parent(a, Some(other));
        let mut renamed = before.clone();
        renamed.rename(b, "new");
        for mut edited in [moved, renamed] {
            let untouched = edited.clone();
            apply_child_order(&mut edited, &before, parent, &order);
            assert_eq!(edited, untouched);
        }
    }
}

pub fn create(parent: Option<u32>, paths: &[PathBuf], window: &mut Window, cx: &mut App) {
    name_dialog(None, parent, paths.to_vec(), window, cx);
}

pub fn rename(id: u32, window: &mut Window, cx: &mut App) {
    let Some(d) = cx.global::<Tags>().0.def(id) else { return };
    // Start with the localized name of a built-in tag (issue 320).
    name_dialog(Some((id, crate::i18n::td(&d.name))), None, Vec::new(), window, cx);
}

fn name_dialog(existing: Option<(u32, String)>, parent: Option<u32>, paths: Vec<PathBuf>, window: &mut Window, cx: &mut App) {
    let title = if existing.is_some() { t!("Etiketi yeniden adlandır") } else { t!("Yeni etiket") };
    let initial = existing.as_ref().map(|e| e.1.clone()).unwrap_or_default();
    let message = parent.and_then(|p| cx.global::<Tags>().0.def(p))
        .map(|d| format!("{}  ›  {}", t!("Üst etiket"), crate::i18n::td(&d.name)));
    prompt::show(
        title,
        message,
        Some((initial, t!("Etiket adı").to_string())),
        vec![
            prompt::Button::new(t!("Kaydet"), prompt::Kind::Primary, move |value, _, cx| {
                let name = value.unwrap_or_default().trim().to_string();
                if name.is_empty() {
                    return Err(t!("Bir ad yazın").to_string());
                }
                if let Some((id, shown)) = &existing {
                    if *shown != name {
                        update(cx, |store| store.rename(*id, &name));
                    }
                } else {
                    if parent.is_some_and(|p| cx.global::<Tags>().0.def(p).is_none()) {
                        return Err(t!("Üst etiket artık yok.").to_string());
                    }
                    update(cx, |store| {
                        let id = store.add(&name, store.suggested_color(None));
                        store.set_parent(id, parent);
                        store.assign(&paths, id);
                    });
                    reveal(parent, cx);
                }
                Ok(())
            }),
            prompt::Button::cancel(),
        ],
        window,
        cx,
    );
}

pub fn delete(id: u32, window: &mut Window, cx: &mut App) {
    let store = &cx.global::<Tags>().0;
    if store.smart.iter().any(|s| s.terms.iter().any(|t| t.1 == id)) {
        return super::bulk::confirm(vec![id], None, window, cx);
    }
    let Some(d) = store.def(id) else { return };
    let mut message = format!("「{}」\n{}", crate::i18n::td(&d.name), t!("Etiket tüm öğelerden kaldırılır. Dosyalar silinmez."));
    if store.defs.iter().any(|d| store.parent(d.id) == Some(id)) {
        message.push('\n');
        message.push_str(t!("Alt etiketler bir üst düzeye taşınır."));
    }
    prompt::show(
        t!("Etiket silinsin mi?"), Some(message), None,
        vec![
            prompt::Button::new(t!("Sil"), prompt::Kind::Danger, move |_, _, cx| {
                update(cx, |store| store.remove(id));
                Ok(())
            }),
            prompt::Button::cancel(),
        ],
        window, cx,
    );
}

fn pick(id: u32, window: &mut Window, cx: &mut App) {
    pick_many(vec![id], window, cx);
}

pub(super) fn pick_many(ids: Vec<u32>, window: &mut Window, cx: &mut App) {
    let store = &cx.global::<Tags>().0;
    let Some(current) = ids.first().and_then(|id| store.def(*id)).map(|d| d.color) else { return };
    let palette: Vec<_> = store.defs.iter().filter(|d| !ids.contains(&d.id)).map(|d| d.color).take(16).collect();
    let owner = crate::look::window::hwnd_of(window);
    cx.spawn(async move |cx| {
        let chosen = cx.background_executor().spawn(async move { rf_win::accent::choose_color(owner, current, &palette) }).await;
        if let Some(c) = chosen {
            let _ = cx.update(|cx| super::edit(cx, t!("Renk"), |store| {
                for &id in &ids { store.recolor(id, c); }
            }));
        }
    }).detach();
}

pub fn colors(id: u32, current: u32) -> Vec<Item> {
    let mut items = super::color_items(id, current);
    items.push(Item::action(t!("Özel renk seç…"), MenuIcon::Lucide(L::Palette), move |w, cx| pick(id, w, cx)));
    items.push(Item::action(t!("Otomatik renk seç"), MenuIcon::Lucide(L::Paintbrush), move |_, cx| {
        update(cx, |store| store.recolor(id, store.suggested_color(Some(id))));
    }));
    items
}

pub fn parents(id: u32, cx: &App) -> Vec<Item> {
    parent_items(id, &cx.global::<Tags>().0)
}

fn choose_parent(id: u32, parent: Option<u32>, cx: &mut App) {
    if cx.global::<Tags>().0.parent(id) == parent { return; }
    super::tree::List::Sidebar.remember_group(id, cx);
    update(cx, |store| { store.set_parent(id, parent); });
}

pub(super) fn parent_items(id: u32, store: &rf_core::tags::TagStore) -> Vec<Item> {
    let current = store.parent(id);
    let selection = super::picker::Selection::parents(store, &[id]);
    let excluded = store.group_ids(id);
    let mut items = vec![Item::action(t!("Üst etiket yok"), MenuIcon::None, move |_, cx| {
        choose_parent(id, None, cx);
    }).checked(current.is_none())];
    let mut candidates = store.tree();
    candidates.retain(|(d, _, _)| !excluded.contains(&d.id));
    if !candidates.is_empty() {
        let initial = selection.clone();
        items.push(Item::action(t!("Etiket ara"), MenuIcon::Lucide(rf_ui::IconName::Search), move |w, cx| {
            super::picker::show(excluded.clone(), initial.clone(),
                move |parent, _, cx| choose_parent(id, Some(parent), cx), w, cx);
        }));
    }
    for (i, &(d, depth, _)) in candidates.iter().enumerate() {
        let parent = d.id;
        let branch = candidates.get(i + 1).is_some_and(|(_, next, _)| *next > depth);
        let node = selection.node(parent, depth, branch);
        items.push(Item::action(crate::i18n::td(&d.name), MenuIcon::Tag(color(d.color), node), move |_, cx| {
            choose_parent(id, Some(parent), cx);
        }).checked(current == Some(parent)));
    }
    items
}

pub fn folder_items(id: u32, store: &rf_core::tags::TagStore, here: Option<&std::path::Path>) -> Vec<Item> {
    let mut items = Vec::new();
    let linked = store.folders(id);
    if let Some(path) = here.filter(|p| p.is_absolute()).map(|p| p.to_path_buf()) {
        let already = linked.iter().any(|p| rf_core::navtree::norm(p) == rf_core::navtree::norm(&path));
        items.push(Item::action(t!("Geçerli klasörü ekle"), MenuIcon::Lucide(L::Plus), move |_, cx| {
            update(cx, |store| { store.link_folder(id, path.clone()); });
        }).enabled(!already));
    }
    items.push(Item::action(t!("Klasör ekle…"), MenuIcon::Lucide(L::Folder), move |_, cx| {
        let (tx, rx) = futures::channel::oneshot::channel();
        let title = t!("Klasör seç");
        rf_win::sta::run(move |owner| {
            let _ = tx.send(rf_win::dialogs::pick(owner, title, rf_win::dialogs::Pick::Folder));
        });
        cx.spawn(async move |cx| {
            if let Ok(Some(path)) = rx.await {
                let _ = cx.update(|cx| update(cx, |store| { store.link_folder(id, path); }));
            }
        }).detach();
    }));
    if !linked.is_empty() {
        items.push(Item::Separator);
        for path in linked.iter().cloned() {
            let label = format!("{}  {}", t!("Kaldır"), path.display());
            items.push(Item::action(label, MenuIcon::Lucide(L::X), move |_, cx| {
                update(cx, |store| store.unlink_folder(id, &path));
            }));
        }
    }
    let mut parent = store.parent(id);
    while let Some(p) = parent {
        if !store.folders(p).is_empty() {
            items.push(Item::Separator);
            for path in store.folders(p) {
                let label = format!("{}  {}", t!("Üst etiket"), path.display());
                items.push(Item::action(label, MenuIcon::None, |_, _| {}).enabled(false));
            }
        }
        parent = store.parent(p);
    }
    items
}

pub fn menu(id: u32, here: Option<&std::path::Path>, pos: Point<Pixels>, window: &mut Window, cx: &mut App) {
    // The padding and the tag label handle separate events. Both must offer the same menu (issue 4932).
    if let Some(items) = super::sidebar_menu_at(id, &cx.global::<Tags>().0, here) {
        fluent_menu::show_context(Menu { quick: Vec::new(), items }, pos, window, cx);
    }
}
