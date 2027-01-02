//! Tag combinations and the star filter belong to one pane. A tag's ID
//! (not its editable name) identifies each term, including in nested groups.
use std::collections::HashSet;
use std::path::PathBuf;
use gpui::{prelude::FluentBuilder, *};
use rf_core::Location;
use super::{FolderView, Palette};
use crate::tags::{Join, Tags};
use rf_core::tags::{SmartFolder, TagStore};

#[derive(Default)]
pub(super) struct TagView {
    terms: Vec<(Join, u32)>,
    favorites: Option<HashSet<String>>,
    saved: Option<(u32, SmartFolder)>,
    since: Option<i64>,
}

impl TagView {
    pub(super) fn saved_matches(&self, folder: &SmartFolder) -> bool {
        self.saved.as_ref().is_some_and(|(_, f)| f == folder)
    }

    pub(super) fn enter(&mut self, tag: Option<u32>, store: &TagStore) {
        if let Some((anchor, folder)) = &self.saved {
            if Some(*anchor) == tag && store.smart.contains(folder) {
                if self.favorites.is_some() { self.refresh_stars(store); }
                return;
            }
            *self = Self::default();
        }
        if self.terms.first().map(|t| t.1) != tag {
            self.terms = tag.into_iter().map(|id| (Join::Or, id)).collect();
            self.favorites = None;
        }
        self.terms.retain(|&(_, id)| store.def(id).is_some());
        if self.favorites.is_some() { self.refresh_stars(store); }
    }

    fn refresh_stars(&mut self, store: &TagStore) {
        self.favorites = Some(store.items.iter().filter(|(_, item)| item.favorite).map(|(k, _)| k.clone()).collect());
    }

    fn select(&mut self, id: u32, join: Join) {
        if let Some(index) = self.terms.iter().position(|t| t.1 == id) {
            if self.terms.len() > 1 {
                self.terms.remove(index);
                self.terms[0].0 = Join::Or;
            }
        } else {
            self.terms.push((join, id));
        }
    }

    // Match the existing search syntax: apply each join to the result so far.
    // Each path is visited once, even when two selected groups overlap.
    pub(super) fn paths(&self, store: &TagStore) -> Vec<PathBuf> {
        if self.terms.is_empty() && self.saved.is_some() {
            // A global favorites shortcut must not open every tagged path.
            return store.items.iter().filter(|(key,_)| self.includes(key)).map(|(_,item)| item.path.clone()).collect();
        }
        if let &[(_, id)] = self.terms.as_slice() { return store.paths_in_group(id); }
        let groups: Vec<_> = self.terms.iter().map(|&(join, id)| (join, store.group_ids(id))).collect();
        store.items.values().filter(|item| {
            groups.iter().fold(false, |included, (join, ids)| {
                let has = || item.tags.iter().any(|id| ids.contains(id));
                match join {
                    Join::Or => included || has(),
                    Join::And => included && has(),
                    Join::Not => included && !has(),
                }
            })
        }).map(|item| item.path.clone()).collect()
    }

    pub(super) fn title(&self, store: &TagStore) -> String {
        let mut title = String::new();
        let mut previous = None;
        for &(join, id) in &self.terms {
            let Some(d) = store.def(id) else { continue };
            if !title.is_empty() {
                if previous.is_some_and(|op| op != join) { title = format!("({title})"); }
                title.push_str(match join { Join::Or => " OR ", Join::And => " AND ", Join::Not => " NOT " });
                previous = Some(join);
            }
            title.push_str(&crate::i18n::td(&d.name));
        }
        title
    }

    pub(super) fn includes(&self, key: &str) -> bool {
        self.favorites.as_ref().is_none_or(|paths| paths.contains(key))
    }

    pub(super) fn recent(&self, modified: i64) -> bool {
        self.since.is_none_or(|cutoff| modified >= cutoff)
    }

    pub(super) fn refresh_date(&mut self) {
        self.since = self.saved.as_ref().and_then(|s| s.1.days).map(|days| {
            chrono::Utc::now().timestamp_millis().saturating_sub(i64::from(days) * 86_400_000)
        });
    }
}

impl FolderView {
    pub(crate) fn saved_tag_name(&self) -> Option<&str> {
        self.tag_view.saved.as_ref().map(|s| s.1.name.as_str())
    }

    pub(crate) fn tag_query(&self) -> Option<SmartFolder> {
        if !matches!(self.location(), Location::Tag(_)) { return None; }
        Some(SmartFolder { name: String::new(), terms: self.tag_view.terms.clone(), favorites: self.favorites_only(), days: None })
    }

    pub(crate) fn open_smart(&mut self, folder: SmartFolder, cx: &mut Context<Self>) {
        self.show_smart(folder, false, cx);
    }

    pub(super) fn show_smart(&mut self, folder: SmartFolder, replace: bool, cx: &mut Context<Self>) {
        let store = &cx.global::<Tags>().0;
        let Some(id) = folder.terms.first().map(|t| t.1).or_else(|| store.defs.first().map(|d| d.id)) else { return };
        if !store.smart.contains(&folder) { return; }
        let mut view = TagView { terms: folder.terms.clone(), ..Default::default() };
        if folder.favorites { view.refresh_stars(store); }
        view.saved = Some((id, folder));
        self.remember_scroll();
        if replace {
            self.history.replace_current(Location::Tag(id));
        } else {
            self.col_start.opened();
            self.history.navigate(Location::Tag(id));
            self.filter.query.clear();
        }
        self.tag_view = view;
        self.load(cx);
    }

    pub(super) fn needs_tag_filter(&self) -> bool {
        self.favorites_only() || self.tag_view.since.is_some()
    }

    pub(crate) fn tag_selected(&self, id: u32) -> bool {
        matches!(self.location(), Location::Tag(_)) && self.tag_view.terms.iter().any(|t| t.1 == id)
    }

    pub(crate) fn multiple_tags(&self) -> bool {
        self.tag_view.terms.len() > 1
    }

    pub(crate) fn selected_tag_ids(&self, id: u32) -> Vec<u32> {
        if !self.tag_selected(id) { return vec![id]; }
        let mut ids = Vec::new();
        for &(_, term) in &self.tag_view.terms {
            if !ids.contains(&term) { ids.push(term); }
        }
        ids
    }

    pub(crate) fn combine_tag(&mut self, id: u32, join: Join, cx: &mut Context<Self>) {
        if !matches!(self.location(), Location::Tag(_)) || self.tag_view.terms.is_empty() {
            self.open_place(Location::Tag(id), cx);
            return;
        }
        if cx.global::<Tags>().0.def(id).is_none() { return; }
        self.tag_view.saved = None;
        self.tag_view.since = None;
        self.tag_view.select(id, join);
        self.history.replace_current(Location::Tag(self.tag_view.terms[0].1));
        self.load(cx);
    }

    pub(crate) fn favorites_only(&self) -> bool {
        self.tag_view.favorites.is_some()
    }

    pub(crate) fn toggle_favorites(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.location(), Location::Tag(_)) { return; }
        if self.tag_view.favorites.take().is_none() {
            self.tag_view.refresh_stars(&cx.global::<Tags>().0);
        }
        if self.tag_view.terms.is_empty() && self.tag_view.saved.is_some() {
            self.load(cx);
            return;
        }
        self.rebuild_visible();
        cx.notify();
    }

    pub(super) fn favorite_width(&self) -> f32 {
        if matches!(self.location(), Location::Tag(_)) { 30. } else { 0. }
    }

    pub(super) fn favorite_button(&self, ei: u32, p: &Palette, overlay: bool, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let path = self.path_of(ei)?;
        let (label, add) = crate::tags::favorite_action(std::slice::from_ref(&path), cx);
        Some(div().id(("file-star", ei as usize)).role(Role::Button).aria_label(label)
            .size(px(20.)).flex_shrink_0().flex().items_center().justify_center()
            .rounded(px(4.)).cursor_pointer().when(overlay, |d| d.bg(p.card_bg))
            .hover(|s| s.bg(p.hover)).text_color(if add { p.text_secondary } else { crate::tags::color(0xDC9200) })
            .text_size(px(16.)).line_height(px(20.)).child(if add { "☆" } else { "★" })
            .tooltip(move |_, cx| rf_ui::tooltip::label(label, cx))
            // The star owns the press and release, including in single-click
            // mode. A click cannot open, drag or select the underlying file.
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.drag_origin = None;
                this.first_click = None;
            }))
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                crate::tags::set_favorite(std::slice::from_ref(&path), add, cx);
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::{Join, TagStore, TagView};
    use std::path::PathBuf;

    #[test]
    fn saved_query_excludes_subtrees_and_respects_time_and_star_filters() {
        use rf_core::tags::SmartFolder;
        let mut store = TagStore::default();
        let a = PathBuf::from(r"C:\first.png");
        let b = PathBuf::from(r"C:\second.png");
        store.assign(&[a.clone(),b.clone()],1);
        store.set_parent(3,Some(2));
        store.assign(std::slice::from_ref(&b),3);
        store.set_favorite(std::slice::from_ref(&b),true);
        let mut view = TagView::default();
        view.enter(Some(1),&store);
        view.select(2, Join::Not);
        assert_eq!(view.paths(&store),[a]);
        let folder = SmartFolder { name:"recent".into(), terms: vec![], favorites:true, days:Some(30) };
        store.smart.push(folder.clone());
        view.terms.clear();
        view.saved = Some((1,folder));
        view.refresh_stars(&store);
        view.refresh_date();
        let cutoff = view.since.unwrap();
        assert!(view.recent(cutoff) && !view.recent(cutoff-1));
        assert_eq!(view.paths(&store),[b]);
        store.smart.clear();
        view.enter(Some(1), &store);
        assert!(view.saved.is_none() && view.favorites.is_none() && view.since.is_none());
    }

    #[test]
    fn tag_modifiers_match_groups_without_duplicates_and_stars_are_independent() {
        let mut store = TagStore::default();
        let a = PathBuf::from(r"C:\same.txt");
        let b = PathBuf::from(r"D:\same.txt");
        let c = PathBuf::from(r"D:\c.txt");
        store.set_parent(3, Some(1));
        store.assign(&[a.clone(), b.clone()], 3);
        store.assign(&[b.clone(), c.clone()], 2);
        store.assign(std::slice::from_ref(&a), 4);
        store.set_favorite(std::slice::from_ref(&b), true);
        let mut view = TagView::default();
        view.enter(Some(1), &store);
        view.select(2, Join::Or);
        assert_eq!(view.paths(&store), [a.clone(), c, b.clone()]);
        view.refresh_stars(&store);
        let shown = |v: &TagView| v.paths(&store).into_iter().filter(|p| v.includes(&rf_core::navtree::norm(p))).collect::<Vec<_>>();
        assert_eq!(shown(&view), [b.clone()]);
        view.select(4, Join::And);
        assert_eq!(view.paths(&store), [a.clone()]);
        assert!(shown(&view).is_empty());
        view.select(4, Join::And);
        view.select(2, Join::Or);
        view.select(2, Join::And);
        assert_eq!(shown(&view), [b.clone()]);
        assert_eq!(view.paths(&store), [b.clone()]);
        view.select(1, Join::And);
        assert_eq!(view.terms, [(Join::Or, 2)]);
        view.enter(None, &store);
        assert!(view.terms.is_empty() && view.favorites.is_none());
    }
}
