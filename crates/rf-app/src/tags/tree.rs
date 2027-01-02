//! The menu owns its own overrides. Browsing a candidate parent must never
//! expand the sidebar, or even change another picker opened afterwards.
use std::collections::{BTreeMap, BTreeSet};
use gpui::{prelude::FluentBuilder, *};
use rf_core::tags::{TagDef, TagStore};
use rf_ui::{Icon, IconName as L, tokens::icon};
use crate::theme::Palette;

#[derive(Clone, Copy, Debug)]
pub struct Node {
    pub id: u32,
    pub depth: usize,
    pub branch: bool,
    pub(super) reveal: bool,
}

impl Node {
    pub(super) fn new(id: u32, depth: usize, branch: bool) -> Self {
        Self { id, depth, branch, reveal: false }
    }
}

#[derive(Default, Clone, PartialEq)]
pub(crate) struct Folds(BTreeMap<u32, bool>);

impl Folds {
    pub fn open(&self, node: Node, limit: usize) -> bool {
        node.branch && self.0.get(&node.id).copied().unwrap_or(node.reveal || node.depth < limit)
    }

    pub fn set(&mut self, id: u32, open: bool) {
        self.0.insert(id, open);
    }

    // Moving a branch across the default expansion boundary should not
    // change its state or that of its descendants. Keep manual choices.
    fn remember_group(&mut self, store: &TagStore, id: u32, limit: usize) {
        let mut rows = store.tree().into_iter().skip_while(|(d, _, _)| d.id != id);
        let Some((_, start, true)) = rows.next() else { return };
        self.0.entry(id).or_insert(start < limit);
        for (d, level, branch) in rows.take_while(|(_, depth, _)| *depth > start) {
            if branch { self.0.entry(d.id).or_insert(level < limit); }
        }
    }

    // Preorder traversal. Skip a closed branch until its next sibling or
    // ancestor, without losing manual choices deeper in that branch.
    pub fn visible(&self, limit: usize) -> impl FnMut(Node) -> bool + '_ {
        let mut hidden_below = None;
        move |node| {
            if hidden_below.is_some_and(|depth| node.depth > depth) { return false; }
            hidden_below = (node.branch && !self.open(node, limit)).then_some(node.depth);
            true
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum List { Sidebar, Settings, Home, Filter, Strip }

#[derive(Default)]
struct Lists(BTreeMap<List, Folds>);
impl Global for Lists {}

type Rows = std::rc::Rc<Vec<(TagDef, Node, bool)>>;
struct CachedRows {
    store: std::sync::Weak<TagStore>,
    folder: Option<std::path::PathBuf>,
    search: String,
    language: crate::i18n::Lang,
    depth: usize,
    folds: Folds,
    rows: Rows,
}

// Redrawing a window while moving the pointer must not rebuild the tag
// hierarchy or normalize every linked folder. Do not pin old catalogs.
#[derive(Default)]
pub(crate) struct SidebarCache(std::cell::RefCell<Option<CachedRows>>);

impl SidebarCache {
    pub fn rows(&self, store: &std::sync::Arc<TagStore>, folder: Option<&std::path::Path>, search: &str, cx: &App) -> Rows {
        let weak = std::sync::Arc::downgrade(store);
        let blank = Folds::default();
        let folds = cx.try_global::<Lists>().and_then(|s| s.0.get(&List::Sidebar)).unwrap_or(&blank);
        let language = crate::i18n::active();
        let depth = depth(cx);
        let mut cache = self.0.borrow_mut();
        if let Some(saved) = cache.as_ref()
            && saved.store.ptr_eq(&weak) && saved.folder.as_deref() == folder && saved.search == search
            && saved.language == language && saved.depth == depth && &saved.folds == folds {
            return saved.rows.clone();
        }
        let tree = store.sidebar_tree(folder);
        let rows: Rows = std::rc::Rc::new(if let Some(hits) = super::picker::matches(store, search) {
            tree.into_iter().filter(|(d,_,_)| hits.contains(&d.id)).map(|(d, depth, _)| {
                (d.clone(), Node::new(d.id, depth, false), true)
            }).collect()
        } else {
            List::Sidebar.rows(tree, cx).into_iter().map(|(d, node, open)| (d.clone(), node, open)).collect()
        });
        *cache = Some(CachedRows { store: weak, folder: folder.map(Into::into), search: search.into(), language, depth,
            folds: folds.clone(), rows: rows.clone() });
        rows
    }
}

pub fn reset(cx: &mut App) {
    cx.set_global(Lists::default());
}

pub fn depth(cx: &App) -> usize {
    cx.global::<crate::settings::Settings>().tag_expand_depth
}

impl List {
    pub fn reset(self, cx: &mut App) {
        cx.default_global::<Lists>().0.remove(&self);
    }

    pub fn remember_group(self, id: u32, cx: &mut App) {
        cx.default_global::<Lists>();
        cx.update_global::<Lists, _>(|lists, cx| {
            lists.0.entry(self).or_default().remember_group(&cx.global::<super::Tags>().0, id, depth(cx));
        });
    }

    pub fn rows<'a>(self, tree: Vec<(&'a TagDef, usize, bool)>, cx: &App) -> Vec<(&'a TagDef, Node, bool)> {
        let empty = Folds::default();
        let folds = cx.try_global::<Lists>().and_then(|s| s.0.get(&self)).unwrap_or(&empty);
        let limit = depth(cx);
        let mut visible = folds.visible(limit);
        tree.into_iter().filter_map(|(d, depth, branch)| {
            let node = Node::new(d.id, depth, branch);
            visible(node).then(|| (d, node, folds.open(node, limit)))
        }).collect()
    }

    pub fn set(self, id: u32, open: bool, cx: &mut App) {
        cx.default_global::<Lists>().0.entry(self).or_default().set(id, open);
    }

    pub fn arrow(self, node: Node, open: bool, label: String, p: &Palette) -> impl IntoElement {
        div().id(("tag-fold", node.id as usize)).size(px(20.)).flex_shrink_0()
            .flex().items_center().justify_center()
            .when(node.branch, |d| d.role(Role::Button).aria_label(label).aria_expanded(open)
                .rounded(px(4.)).hover(|s| s.bg(p.hover)).cursor_pointer()
                .child(Icon::new(if open { L::ChevronDown } else { L::ChevronRight }).size(icon::XS).text_color(p.text_secondary))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    self.set(node.id, !open, cx);
                    cx.refresh_windows();
                }))
    }
}

// A folder can contain thousands of tags. Count each path once per ancestor
// in a single pass instead of rebuilding the full tree for every Home tile.
pub fn counts(store: &TagStore) -> BTreeMap<u32, usize> {
    let mut counts = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for item in store.items.values() {
        seen.clear();
        for &id in &item.tags {
            let mut current = Some(id);
            while let Some(tag) = current {
                if !seen.insert(tag) { break; }
                *counts.entry(tag).or_default() += 1;
                current = store.parent(tag);
            }
        }
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::{Folds, Node, TagStore, counts};

    fn shown(folds: &Folds, depth: usize) -> Vec<u32> {
        let mut visible = folds.visible(depth);
        [(0, true), (1, true), (2, true), (3, false), (1, false), (0, true), (1, false)]
            .into_iter().enumerate().filter_map(|(i, (depth, branch))| {
                let id = i as u32;
                visible(Node::new(id, depth, branch)).then_some(id)
            }).collect()
    }

    #[test]
    fn roots_have_level_zero_and_only_shallower_branches_start_open() {
        let f = Folds::default();
        assert_eq!(shown(&f, 0), [0, 5]);
        assert_eq!(shown(&f, 1), [0, 1, 4, 5, 6]);
        assert_eq!(shown(&f, 2), [0, 1, 2, 4, 5, 6]);
        assert_eq!(shown(&f, 3), [0, 1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn opening_a_picker_branch_does_not_change_other_lists_or_its_descendants() {
        let mut f = Folds::default();
        f.set(1, true);
        assert_eq!(shown(&f, 1), [0, 1, 2, 4, 5, 6]);
        f.set(0, false);
        assert_eq!(shown(&f, 1), [0, 5, 6]);
        f.set(0, true);
        assert_eq!(shown(&f, 1), [0, 1, 2, 4, 5, 6]);
        assert_eq!(shown(&Folds::default(), 1), [0, 1, 4, 5, 6]);
    }

    #[test]
    fn reparent_preserves_default_and_manual_folds_without_opening_the_destination() {
        let mut store = TagStore::default();
        let group = store.add("moving", 0);
        let child = store.add("child", 1);
        let leaf = store.add("leaf", 2);
        let target = store.add("destination", 3);
        let sibling = store.add("sibling", 4);
        assert!(store.set_parent(child, Some(group)));
        assert!(store.set_parent(leaf, Some(child)));
        assert!(store.set_parent(sibling, Some(target)));
        let mut folds = Folds::default();
        folds.set(target, false);
        folds.set(child, true);
        folds.remember_group(&store, group, 1);
        assert!(store.set_parent(group, Some(target)));
        let visible = |f: &Folds| {
            let mut show = f.visible(1);
            store.tree().into_iter().filter_map(|(d, depth, branch)| {
                show(Node::new(d.id, depth, branch)).then_some(d.id)
            }).collect::<Vec<_>>()
        };
        assert!(!visible(&folds).contains(&group));
        folds.set(target, true);
        assert!(visible(&folds).contains(&leaf));
        assert!(!folds.0.contains_key(&sibling));
    }

    #[test]
    fn home_counts_one_path_once_per_ancestor() {
        let mut tags = TagStore::default();
        let root = tags.add("group", 0);
        let a = tags.add("a", 1);
        let b = tags.add("b", 2);
        tags.set_parent(a, Some(root));
        tags.set_parent(b, Some(root));
        tags.assign(&["x".into(), "y".into()], a);
        tags.assign(&["x".into()], b);
        tags.assign(&["x".into()], root);
        let totals = counts(&tags);
        for id in [root, a, b] { assert_eq!(totals[&id], tags.paths_in_group(id).len()); }
    }
}
