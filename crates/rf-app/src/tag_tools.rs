use super::*;
use crate::fluent_menu::{self, Item, MenuIcon, Menu};
use crate::{tags, prompt};
use rf_core::tags::SmartFolder;

fn save(mut query: SmartFolder, window: &mut Window, cx: &mut App) {
    let initial = std::mem::take(&mut query.name);
    prompt::show(t!("Akıllı klasör olarak kaydet"), None, Some((initial, t!("Ad").into())), vec![
        prompt::Button::new(t!("Kaydet"), prompt::Kind::Primary, move |value, _, cx| {
            let name = value.unwrap_or_default().trim().to_string();
            let store = &cx.global::<tags::Tags>().0;
            if name.is_empty() || name.len() > 512 || name.chars().any(char::is_control)
                || store.smart.iter().any(|s| s.name.to_lowercase() == name.to_lowercase()) {
                return Err(t!("Başka bir ad girin.").into());
            }
            if query.terms.iter().any(|t| store.def(t.1).is_none()) { return Err(t!("Etiketler değişti. Yeniden deneyin.").into()); }
            let mut folder = query.clone();
            folder.name = name;
            tags::edit(cx, t!("Akıllı klasörler"), |s| s.smart.push(folder));
            Ok(())
        }), prompt::Button::cancel()
    ], window, cx);
}

impl Workspace {
    pub(super) fn tag_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut items = tags::history::items(cx);
        items.push(Item::Separator);
        let mut choices = Vec::new();
        let query = self.active_tab().read(cx).tag_query();
        if let Some(query) = &query {
            for (days, label) in [(None, t!("Tüm tarihler")), (Some(7), t!("Son 7 gün")), (Some(30), t!("Son 30 gün"))] {
                let mut folder = query.clone();
                folder.days = days;
                choices.push(Item::action(label, MenuIcon::Lucide(L::Clock), move |w, cx| save(folder.clone(), w, cx)));
            }
        }
        choices.push(Item::action(t!("Son 30 gündeki favoriler"), MenuIcon::Lucide(L::Star), |w, cx| {
            save(SmartFolder { name: t!("Son 30 gündeki favoriler").into(), terms: vec![], favorites: true, days: Some(30) }, w, cx);
        }));
        items.push(Item::sub(t!("Akıllı klasör olarak kaydet"), MenuIcon::Lucide(L::FolderSearch), choices));
        items.push(Item::action(t!("Etiket bakımı"), MenuIcon::Lucide(L::ListChecks), tags::maintenance::show));
        items.push(Item::action(t!("Etiket kısayolları"), MenuIcon::Lucide(L::Tag), |w,cx| {
            prompt::notice(t!("Etiket kısayolları"), t!("Shift: OR · Ctrl: AND · Ctrl+Shift: NOT. Toplu düzenlemek için seçime sağ tıklayın.").into(), w,cx);
        }));
        fluent_menu::show_context(Menu { quick: Vec::new(), items }, window.mouse_position(), window, cx);
    }

    pub(super) fn smart_rows(&self, p: &Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let store = &cx.global::<tags::Tags>().0;
        let active = self.active_tab().read(cx).saved_tag_name();
        let search = self.tag_search.read(cx).value().trim().to_lowercase();
        let mut rows = Vec::new();
        for (i, folder) in store.smart.iter().enumerate() {
            if !folder.name.to_lowercase().contains(&search) { continue; }
            let open = folder.clone();
            let delete = folder.clone();
            rows.push(h_flex().id(("smart-tag", i)).px_2().h(px(28.)).gap_2().flex_shrink_0().items_center()
                .rounded(theme::RADIUS_SM).cursor_pointer().hover(|s| s.bg(p.hover))
                .when(active == Some(folder.name.as_str()), |d| d.bg(p.hover))
                .child(Icon::new(L::FolderSearch).size(icon::SM).text_color(p.accent))
                .child(div().flex_1().min_w_0().text_sm().whitespace_nowrap().overflow_hidden().text_ellipsis().child(folder.name.clone()))
                .on_click(cx.listener(move |ws, _, window, cx| {
                    ws.with_tab(cx, |v,cx| v.open_smart(open.clone(),cx));
                    ws.focus_active(window,cx);
                    cx.notify();
                }))
                .on_mouse_down(MouseButton::Right, move |ev, w, cx| {
                    cx.stop_propagation();
                    let remove = delete.clone();
                    let item = Item::action(t!("Akıllı klasörü kaldır"), MenuIcon::Lucide(L::Trash), move |_,cx| {
                        tags::edit(cx, t!("Akıllı klasörü kaldır"), |s| s.smart.retain(|f| f != &remove));
                    });
                    fluent_menu::show_context(Menu { quick: Vec::new(), items: vec![item] }, ev.position, w, cx);
                }).into_any_element());
        }
        rows
    }
}
