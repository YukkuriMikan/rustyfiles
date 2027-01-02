//! Validate the complete selection before publishing any bulk edit.
use std::{collections::BTreeSet, path::Path};
use gpui::{App, Window, Point, Pixels};
use rf_ui::IconName as L;
use rf_core::tags::{TagStore, TagDrop};
use crate::{fluent_menu::{self, Menu, MenuIcon, Item}, prompt, t};
use super::{Tags, picker, editor};

fn excluded(store: &TagStore, ids: &[u32]) -> BTreeSet<u32> {
    let mut blocked: BTreeSet<_> = ids.iter().copied().collect();
    for (d,_,_) in store.tree() {
        if store.parent(d.id).is_some_and(|p| blocked.contains(&p)) {
            blocked.insert(d.id);
        }
    }
    blocked
}

pub fn merge(store: &mut TagStore, id: u32, into: u32) -> Result<(usize, usize, usize), String> {
    if store.def(id).is_none() || store.def(into).is_none() {
        return Err(t!("Geçersiz üst etiket").into());
    }
    let mut ancestor = Some(into);
    while let Some(p) = ancestor {
        if p == id { return Err(t!("Geçersiz üst etiket").into()); }
        ancestor = store.parent(p);
    }
    let children: Vec<_> = store.defs.iter().filter(|d| store.parent(d.id)==Some(id)).map(|d| d.id).collect();
    for &child in &children { store.set_parent(child, Some(into)); }
    let (mut affected, mut duplicates) = (0, 0);
    for item in store.items.values_mut() {
        if let Some(i) = item.tags.iter().position(|&v| v == id) {
            affected += 1;
            if item.tags.contains(&into) {
                item.tags.remove(i);
                duplicates += 1;
            } else { item.tags[i] = into; }
        }
    }
    for folder in &mut store.smart {
        for (_, term) in &mut folder.terms {
            if *term == id { *term = into; }
        }
    }
    store.remove(id);
    Ok((affected, duplicates, children.len()))
}

fn move_all(store: &mut TagStore, ids: &[u32], target: TagDrop) -> bool {
    let mut roots = Vec::new();
    for (d, _, _) in store.tree() {
        if !ids.contains(&d.id) { continue; }
        let mut parent = store.parent(d.id);
        while parent.is_some_and(|p| !ids.contains(&p)) { parent = store.parent(parent.unwrap()); }
        if parent.is_none() { roots.push(d.id); }
    }
    // Moving a selected parent carries its selected children exactly once.
    if matches!(target, TagDrop::After(_)) { roots.reverse(); }
    !roots.is_empty() && roots.into_iter().all(|id| store.move_tag(id, target))
}

pub fn move_group(ids: &[u32], target: TagDrop, cx: &mut App) {
    if let &[id] = ids { return editor::move_tag(id, target, cx); }
    let mut store = (*cx.global::<Tags>().0).clone();
    if move_all(&mut store, ids, target) {
        let parent = store.parent(ids[0]);
        super::commit(cx, store, Some(t!("Etiketleri taşı")), |_| {});
        editor::reveal(parent, cx);
    }
}

fn parent(ids: &[u32], to: Option<u32>, cx: &mut App) {
    let mut store = (*cx.global::<Tags>().0).clone();
    if ids.iter().all(|&id| store.set_parent(id, to)) {
        for &id in ids { super::tree::List::Sidebar.remember_group(id, cx); }
        super::commit(cx, store, Some(t!("Üst etiket")), |_| {});
    }
}

pub fn confirm(ids: Vec<u32>, into: Option<u32>, window: &mut Window, cx: &mut App) {
    let snapshot = cx.global::<Tags>().0.clone();
    let names = ids.iter().filter_map(|id| snapshot.def(*id)).map(|d| format!("{}  #{}", crate::i18n::td(&d.name), d.id)).collect::<Vec<_>>();
    if names.len()!=ids.len() || names.is_empty() { return; }
    let affected = snapshot.items.values().filter(|f| f.tags.iter().any(|id| ids.contains(id))).count();
    let folders: usize = ids.iter().map(|id| snapshot.folders(*id).len()).sum();
    let queries = snapshot.smart.iter().filter(|s| s.terms.iter().any(|t| ids.contains(&t.1))).count();
    let mut message = format!("{}\n\n{}  {}\n{}  {}\n{}  {}", names.join("\n"), t!("Öğeler"), affected, t!("Gösterileceği klasörler"), folders, t!("Akıllı klasörler"), queries);
    let title = if let Some(target) = into {
        let Some(d) = snapshot.def(target) else { return };
        message.push_str(&format!("\n→ {}  #{}\n{}", d.name, target, t!("Hedefin klasör ayarları korunur.")));
        t!("Etiketleri birleştir")
    } else {
        message.push_str(&format!("\n{}", t!("Bağlı akıllı klasörler de silinir. Dosyalar silinmez.")));
        t!("Etiketleri sil")
    };
    prompt::show(title, Some(message), None, vec![
        prompt::Button::new(title, prompt::Kind::Danger, move |_, _, cx| {
            if !std::sync::Arc::ptr_eq(&snapshot, &cx.global::<Tags>().0) {
                return Err(t!("Etiketler değişti. Yeniden deneyin.").into());
            }
            let mut store = (*snapshot).clone();
            for &id in &ids {
                if let Some(target) = into { merge(&mut store, id, target)?; } else { store.remove(id); }
            }
            super::commit(cx, store, Some(title), |_| {});
            Ok(())
        }), prompt::Button::cancel(),
    ], window, cx);
}

pub fn menu(ids: &[u32], here: Option<&Path>, pos: Point<Pixels>, window: &mut Window, cx: &mut App) {
    if let &[id] = ids { return editor::menu(id, here, pos, window, cx); }
    let store = &cx.global::<Tags>().0;
    let blocked = excluded(store, ids);
    let root = ids.to_vec();
    let children = ids.to_vec();
    let skip = blocked.clone();
    let colors = ids.to_vec();
    let all = ids.to_vec();
    let remove = ids.to_vec();
    let mut rows = vec![
        Item::action(format!("{}  ({})", t!("Etiketler"), ids.len()), MenuIcon::None, |_,_| {}).enabled(false),
        Item::action(t!("Üst etiket"), MenuIcon::Lucide(L::FolderTree), move |w, cx| {
            let ids = children.clone();
            let selection = picker::Selection::parents(&cx.global::<Tags>().0, &ids);
            picker::show(skip.clone(), selection, move |to, _, cx| parent(&ids, Some(to), cx), w, cx);
        }),
        Item::action(t!("Üst etiket yok"), MenuIcon::None, move |_, cx| parent(&root, None, cx)),
        Item::action(t!("Renk"), MenuIcon::Lucide(L::Palette), move |w, cx| editor::pick_many(colors.clone(), w, cx)),
    ];
    let selection: std::rc::Rc<[u32]> = ids.into();
    for &into in ids {
        if store.parent(into).is_some_and(|p| blocked.contains(&p)) { continue; }
        let Some(d) = store.def(into) else { continue };
        let selection = selection.clone();
        rows.push(Item::action(format!("{} → {}  #{}", t!("Etiketleri birleştir"), d.name, into),
            MenuIcon::Dot(super::color(d.color)), move |w,cx| {
                let sources = selection.iter().copied().filter(|&id| id != into).collect();
                confirm(sources, Some(into), w,cx);
            }));
    }
    rows.push(Item::action(t!("Başka etikete birleştir…"), MenuIcon::Lucide(L::Tag), move |w,cx| {
        let ids = all.clone();
        picker::show(blocked.clone(), Default::default(), move |into, w, cx| confirm(ids.clone(), Some(into), w, cx), w,cx);
    }));
    let label = t!("{n} etiketi sil ({names})…").replace("{n}", &ids.len().to_string())
        .replace("{names}", &super::menu_names(store, ids));
    rows.push(Item::action(label, MenuIcon::Lucide(L::Trash), move |w,cx| confirm(remove.clone(), None, w,cx)));
    fluent_menu::show_context(Menu { quick: Vec::new(), items: rows }, pos, window, cx);
}

#[cfg(test)]
mod tests {
    use super::{TagStore, TagDrop, move_all, merge};
    #[test]
    fn moving_multiple_branches_preserves_tree_and_sibling_order() {
        let mut s = TagStore::default();
        s.set_parent(2,Some(1));
        assert!(move_all(&mut s, &[3,2,1],TagDrop::After(5)));
        assert_eq!(s.parent(2),Some(1));
        let ids: Vec<_> = s.tree().iter().map(|(d,_,_)| d.id).collect();
        assert!(ids.windows(4).any(|w| w==[5,1,2,3]));
        assert!(merge(&mut s,1,2).is_err());
        assert!(merge(&mut s,1,3).is_ok());
        assert_eq!(s.parent(2),Some(3));
    }
}
