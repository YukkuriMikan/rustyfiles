//! Search uses the normal IME-aware input. Results and their ancestors are
//! temporary: the sidebar and menu expansion choices are never rewritten.
use std::{path::PathBuf, rc::Rc, collections::BTreeSet};
use gpui::{prelude::FluentBuilder, *};
use rf_ui::{h_flex, v_flex, Icon, IconName as L, tokens::icon, input::{InputEvent, InputState}};
use rf_core::tags::TagStore;
use crate::{prompt, t, theme::Palette};
use super::Tags;

// A mixed selection reveals every assigned tag, but only common tags are
// checked: clicking a partial assignment still adds it to the remaining files.
#[derive(Default, Clone)]
pub(super) struct Selection {
    pub checked: BTreeSet<u32>,
    expanded: BTreeSet<u32>,
}

impl Selection {
    fn reveal(&mut self, store: &TagStore, id: u32) {
        let mut parent = store.parent(id);
        while let Some(p) = parent {
            if !self.expanded.insert(p) { break; }
            parent = store.parent(p);
        }
    }

    pub fn files(store: &TagStore, paths: &[PathBuf]) -> Self {
        let mut s = Self::default();
        for (i, path) in paths.iter().enumerate() {
            let tags = store.tags_of(path);
            for &id in tags { s.reveal(store, id); }
            if i == 0 { s.checked.extend(tags); }
            else { s.checked.retain(|id| tags.contains(id)); }
        }
        s
    }

    pub fn parents(store: &TagStore, ids: &[u32]) -> Self {
        let mut s = Self::default();
        for &id in ids {
            if let Some(p) = store.parent(id) {
                s.reveal(store, p);
                if ids.len() == 1 { s.checked.insert(p); }
            }
        }
        s
    }

    pub fn node(&self, id: u32, depth: usize, branch: bool) -> super::tree::Node {
        super::tree::Node { id, depth, branch, reveal: self.expanded.contains(&id) }
    }
}

pub fn matches(store: &TagStore, text: &str) -> Option<BTreeSet<u32>> {
    let text = text.trim().to_lowercase();
    if text.is_empty() { return None; }
    let mut ids = BTreeSet::new();
    for d in &store.defs {
        if !crate::i18n::td(&d.name).to_lowercase().contains(&text) { continue; }
        let mut tag = Some(d.id);
        while let Some(id) = tag {
            if !ids.insert(id) { break; }
            tag = store.parent(id);
        }
    }
    Some(ids)
}

type Pick = Rc<dyn Fn(u32, &mut Window, &mut App)>;
struct Picker {
    input: Entity<InputState>,
    exclude: BTreeSet<u32>,
    selection: Selection,
    pick: Pick,
    folds: super::tree::Folds,
    scroll: ScrollHandle,
    _sub: Subscription,
}

pub(super) fn show(exclude: BTreeSet<u32>, selection: Selection, pick: impl Fn(u32, &mut Window, &mut App) + 'static,
    window: &mut Window, cx: &mut App) {
    let owner = window.window_handle();
    let pick = Rc::new(pick);
    let body: prompt::MakeBody = Box::new(move |_, w, cx| {
        let input = cx.new(|cx| InputState::new(w, cx).placeholder(t!("Etiket ara")));
        let focus = input.read(cx).focus_handle(cx);
        w.focus(&focus, cx);
        let keys = focus.clone();
        let view = cx.new(|cx| {
            let sub = cx.subscribe(&input, |this: &mut Picker, _, ev: &InputEvent, cx| {
                if let InputEvent::Change = ev {
                    this.scroll.set_offset(point(px(0.), px(0.)));
                    cx.notify();
                }
            });
            Picker { input, exclude, selection, folds: Default::default(), scroll: Default::default(), _sub: sub,
                pick: Rc::new(move |id, window, cx| {
                    prompt::close(window, cx);
                    let pick = pick.clone();
                    cx.defer(move |cx| { let _ = owner.update(cx, |_, w, cx| pick(id, w, cx)); });
                }) }
        });
        prompt::Body { view: view.into(), has_keys: Rc::new(move |w, _| keys.is_focused(w)),
            enter: Rc::new(move |_, w, cx| w.focus(&focus, cx)) }
    });
    prompt::show_form(t!("Etiket ara"), None, body, vec![prompt::Button::cancel()], window, cx);
}

pub fn preview(path: &std::path::Path, p: &Palette, cx: &App) -> Option<AnyElement> {
    if !path.is_absolute() { return None; }
    let store = &cx.try_global::<Tags>()?.0;
    let mut row = h_flex().w_full().flex_wrap().flex_shrink_0().gap_1().items_center().text_sm();
    for &id in store.tags_of(path) {
        let Some(d) = store.def(id) else { continue };
        let target = path.to_path_buf();
        row = row.child(h_flex().max_w_full().min_w_0().gap_1().px_1().rounded(px(5.)).bg(p.hover)
            .child(div().size(px(9.)).rounded_full().flex_shrink_0().bg(super::color(d.color)))
            .child(div().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(crate::i18n::td(&d.name)))
            .child(div().id(("preview-remove-tag", id as usize)).flex_shrink_0().p_1().cursor_pointer()
                .role(Role::Button).aria_label(t!("Etiketi kaldır")).hover(|s| s.text_color(p.accent))
                .child(Icon::new(L::X).size(icon::XS))
                .on_click(move |_, _,cx| {
                    cx.stop_propagation();
                    if cx.global::<Tags>().0.has(&target,id) {
                        super::edit(cx,t!("Etiketi kaldır"), |t| t.toggle(std::slice::from_ref(&target),id));
                    }
                })));
    }
    let target = path.to_path_buf();
    Some(row.child(h_flex().id("preview-add-tag").gap_1().p_1().rounded(px(4.)).cursor_pointer()
        .role(Role::Button).aria_label(t!("Etiket ekle")).hover(|s| s.bg(p.hover))
        .child(Icon::new(L::Plus).size(icon::XS)).child(t!("Etiket ekle"))
        .on_click(move |_, w,cx| {
            cx.stop_propagation();
            files(vec![target.clone()], w,cx);
        })).into_any_element())
}

pub fn files(paths: Vec<PathBuf>, window: &mut Window, cx: &mut App) {
    let store = &cx.global::<Tags>().0;
    let selection = Selection::files(store, &paths);
    show(Default::default(), selection, move |id, _, cx| {
        if cx.global::<Tags>().0.def(id).is_some() {
            super::update(cx, |t| t.toggle(&paths, id));
        }
    }, window, cx);
}

impl Render for Picker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let store = &cx.global::<Tags>().0;
        let hits = matches(store, &self.input.read(cx).value());
        let limit = super::tree::depth(cx);
        let mut visible = self.folds.visible(limit);
        let mut tree = store.tree();
        tree.retain(|(d,_,_)| !self.exclude.contains(&d.id) && hits.as_ref().is_none_or(|ids| ids.contains(&d.id)));
        let mut list = v_flex().id("tag-results").h(px(272.)).overflow_y_scroll().track_scroll(&self.scroll);
        if tree.is_empty() { list = list.child(t!("Eşleşen öğe yok")); }
        for (i, &(d, depth, _)) in tree.iter().enumerate() {
            let id = d.id;
            let branch = tree.get(i+1).is_some_and(|(_,next,_)| *next > depth);
            let node = self.selection.node(id, depth, branch);
            if hits.is_none() && !visible(node) { continue; }
            let open = hits.is_some() || self.folds.open(node, limit);
            let pick = self.pick.clone();
            list = list.child(h_flex().h(px(29.)).flex_shrink_0().pl(px(depth.min(8) as f32 * 14.)).items_center()
                .child(div().id(("expand-result", id as usize)).size(px(22.)).flex_shrink_0()
                    .when(branch, |b| b.child(Icon::new(if open { L::ChevronDown } else { L::ChevronRight }).size(icon::SM)))
                    .when(branch && hits.is_none(), |b| b.cursor_pointer().on_click(cx.listener(move |me, _, _, cx| {
                        me.folds.set(id, !open); cx.notify();
                    }))))
                .child(h_flex().id(("pick-tag", id as usize)).flex_1().min_w_0().h_full().gap_2().items_center()
                    .cursor_pointer().rounded(px(4.)).hover(|s| s.bg(p.hover))
                    .child(div().size(px(9.)).rounded_full().flex_shrink_0().bg(super::color(d.color)))
                    .child(div().flex_1().overflow_hidden().text_ellipsis().whitespace_nowrap().child(crate::i18n::td(&d.name)))
                    .when(self.selection.checked.contains(&id), |b| b.child(Icon::new(L::Check).size(icon::SM)))
                    .on_click(move |_, w, cx| pick(id, w, cx))));
        }
        v_flex().w_full().gap_2().text_sm().text_color(p.text)
            .child(crate::text_menu::input(&self.input).form(p.hover).clear_button(t!("Temizle"))).child(list)
    }
}

#[cfg(test)]
mod tests {
    use super::{matches, TagStore};
    #[test]
    fn common_tags_are_direct_and_require_every_path() {
        let mut store = TagStore::default();
        let paths: Vec<std::path::PathBuf> = vec!["left".into(), "right".into()];
        store.set_parent(2, Some(1));
        store.assign(&paths, 2);
        store.assign(&paths[..1], 3);
        assert!(super::Selection::files(&store, &[]).checked.is_empty());
        assert_eq!(super::Selection::files(&store, &paths).checked, std::collections::BTreeSet::from([2]));
        assert_eq!(super::Selection::files(&store, &paths[..1]).checked, std::collections::BTreeSet::from([2,3]));
    }

    #[test]
    fn menu_expands_only_paths_to_assignments_and_allows_manual_closing() {
        use super::super::tree::Folds;
        use super::Selection;
        let mut store = TagStore::default();
        store.defs.clear();
        let root = store.add("root", 0);
        let a = store.add("a", 0);
        let b = store.add("b", 0);
        let c = store.add("c", 0);
        let x = store.add("x", 0);
        let y = store.add("y", 0);
        let z = store.add("z", 0);
        for (child, parent) in [(a, root), (b, root), (c, root), (x, a), (y, b), (z, c)] {
            store.set_parent(child, Some(parent));
        }
        let paths = ["one".into(), "two".into()];
        store.assign(&paths[..1], x);
        store.assign(&paths[1..], y);
        let mut folds = Folds::default();
        let shown = |s: &Selection, folds: &Folds| {
            let mut visible = folds.visible(0);
            store.tree().into_iter().filter_map(|(d, depth, branch)| {
                visible(s.node(d.id, depth, branch)).then_some(d.id)
            }).collect::<Vec<_>>()
        };
        let files = Selection::files(&store, &paths);
        assert!(files.checked.is_empty());
        assert_eq!(shown(&files, &folds), [root, a, x, b, y, c]);
        assert_eq!(shown(&Selection::files(&store, &paths[..1]), &folds), [root, a, x, b, c]);
        assert_eq!(shown(&Selection::parents(&store, &[x]), &folds), [root, a, b, c]);
        assert_eq!(shown(&Selection::default(), &folds), [root]);
        folds.set(a, false);
        assert_eq!(shown(&files, &folds), [root, a, b, y, c]);
    }

    #[test]
    fn search_includes_only_the_matching_branch_and_clears_without_changing_it() {
        let mut s = TagStore::default();
        let a = s.add("Folder", 0);
        let b = s.add("日本語ABC", 1);
        s.set_parent(b, Some(a));
        assert_eq!(matches(&s, " 語ab ").unwrap().into_iter().collect::<Vec<_>>(), [a,b]);
        assert!(matches(&s," ").is_none());
        assert_eq!(s.parent(b), Some(a));
    }
}
