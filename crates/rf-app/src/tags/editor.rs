//! Shared tag actions for the sidebar, file menus and Settings.
use std::path::PathBuf;

use gpui::*;
use rf_ui::IconName as L;

use super::{Tags, color, update};
use crate::fluent_menu::{self, Item, Menu, MenuIcon};
use crate::{prompt, t};

const PRESETS: [(&str, u32); 8] = [
    ("Kırmızı", 0xFF453A),
    ("Turuncu", 0xFF9F0A),
    ("Sarı", 0xFFD60A),
    ("Yeşil", 0x30D158),
    ("Turkuaz", 0x40C8E0),
    ("Mavi", 0x0A84FF),
    ("Mor", 0xBF5AF2),
    ("Gri", 0x8E8E93),
];

pub fn fold_key(id: u32) -> String {
    format!("tag-{id}")
}

// Make the new row reachable even when the target group was folded.
fn reveal(parent: Option<u32>, cx: &mut App) {
    let store = &cx.global::<Tags>().0;
    let mut keys = vec!["tags".to_string()];
    let mut ancestor = parent;
    while let Some(id) = ancestor {
        keys.push(fold_key(id));
        ancestor = store.parent(id);
    }
    if cx.global::<crate::settings::Settings>().sidebar_folded.iter().any(|k| keys.contains(k)) {
        crate::settings::update(cx, |s| s.sidebar_folded.retain(|k| !keys.contains(k)));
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
                let key = fold_key(id);
                if cx.global::<crate::settings::Settings>().sidebar_section_folded(&key) {
                    crate::settings::update(cx, |s| s.toggle_sidebar_section(&key));
                }
                Ok(())
            }),
            prompt::Button::cancel(),
        ],
        window, cx,
    );
}

fn pick(id: u32, window: &mut Window, cx: &mut App) {
    let store = &cx.global::<Tags>().0;
    let Some(current) = store.def(id).map(|d| d.color) else { return };
    let palette: Vec<_> = store.defs.iter().filter(|d| d.id != id).map(|d| d.color).take(16).collect();
    let owner = crate::look::window::hwnd_of(window);
    cx.spawn(async move |cx| {
        let chosen = cx.background_executor().spawn(async move { rf_win::accent::choose_color(owner, current, &palette) }).await;
        if let Some(c) = chosen {
            let _ = cx.update(|cx| update(cx, |store| store.recolor(id, c)));
        }
    }).detach();
}

fn hex(id: u32, window: &mut Window, cx: &mut App) {
    let Some(d) = cx.global::<Tags>().0.def(id) else { return };
    prompt::show(
        t!("Renk kodunu gir…"),
        Some(t!("Rengi #RRGGBB biçiminde yazın, örneğin #F7630C.").to_string()),
        Some((rf_win::accent::to_hex(d.color), "#RRGGBB".into())),
        vec![
            prompt::Button::new(t!("Kaydet"), prompt::Kind::Primary, move |value, _, cx| {
                let c = rf_win::accent::parse_hex(&value.unwrap_or_default())
                    .ok_or_else(|| t!("Rengi #RRGGBB biçiminde yazın, örneğin #F7630C.").to_string())?;
                update(cx, |store| store.recolor(id, c));
                Ok(())
            }),
            prompt::Button::cancel(),
        ],
        window, cx,
    );
}

pub fn colors(id: u32, current: u32) -> Vec<Item> {
    let mut items = vec![
        Item::action(t!("Özel renk seç…"), MenuIcon::Lucide(L::Palette), move |w, cx| pick(id, w, cx)),
        Item::action(t!("Renk kodunu gir…"), MenuIcon::Dot(color(current)), move |w, cx| hex(id, w, cx))
            .hint(rf_win::accent::to_hex(current)),
        Item::action(t!("Otomatik renk seç"), MenuIcon::Lucide(L::Paintbrush), move |_, cx| {
            update(cx, |store| store.recolor(id, store.suggested_color(Some(id))));
        }),
        Item::Separator,
    ];
    items.extend(PRESETS.iter().map(|&(name, c)| {
        Item::action(crate::i18n::t(name), MenuIcon::Dot(color(c)), move |_, cx| update(cx, |store| store.recolor(id, c)))
            .checked(c == current)
    }));
    items
}

pub fn parents(id: u32, cx: &App) -> Vec<Item> {
    let store = &cx.global::<Tags>().0;
    let current = store.parent(id);
    let excluded = store.group_ids(id);
    let mut items = vec![Item::action(t!("Üst etiket yok"), MenuIcon::None, move |_, cx| {
        update(cx, |store| { store.set_parent(id, None); });
    }).checked(current.is_none())];
    for (d, depth, _) in store.tree() {
        let parent = d.id;
        if excluded.contains(&parent) { continue; }
        items.push(Item::action(super::row_label(d, depth), MenuIcon::Dot(color(d.color)), move |_, cx| {
            update(cx, |store| { store.set_parent(id, Some(parent)); });
            reveal(Some(parent), cx);
        }).checked(current == Some(parent)));
    }
    items
}

pub fn menu(id: u32, pos: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let Some(d) = cx.global::<Tags>().0.def(id) else { return };
    let items = vec![
        Item::action(t!("Alt etiket ekle…"), MenuIcon::Lucide(L::Plus), move |w, cx| create(Some(id), &[], w, cx)),
        Item::action(t!("Yeniden adlandır"), MenuIcon::Lucide(L::TextCursorInput), move |w, cx| rename(id, w, cx)),
        Item::sub(t!("Etiket rengi"), MenuIcon::Dot(color(d.color)), colors(id, d.color)),
        Item::sub(t!("Üst etiket"), MenuIcon::Lucide(L::FolderTree), parents(id, cx)),
        Item::Separator,
        Item::action(t!("Etiketi sil…"), MenuIcon::Lucide(L::Trash), move |w, cx| delete(id, w, cx)),
    ];
    fluent_menu::show(Menu { quick: Vec::new(), items }, pos, window, cx);
}
