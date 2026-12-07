//! Let a file operation proceed after the views and directory watches that hold its sources have left.

use super::*;
use rf_core::navtree::norm;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

fn source<'a>(path: &'a Path, keys: &HashSet<String>) -> Option<&'a Path> {
    path.ancestors().filter(|p| keys.contains(&norm(p))).last()
}

fn pane_source<'a>(location: &'a Location, keys: &HashSet<String>) -> Option<&'a Path> {
    let path = match location {
        Location::DiskUsage(path) => path,
        location => location.path()?,
    };
    source(path, keys)
}

fn destination(root: &Path) -> Location {
    root.parent().filter(|p| !p.as_os_str().is_empty() && std::fs::read_dir(p).is_ok())
        .map(|p| Location::Path(p.to_owned())).unwrap_or(Location::Home)
}

struct Pending {
    panes: Vec<(WeakEntity<FolderView>, PathBuf)>,
    closed: Vec<futures::channel::oneshot::Receiver<()>>,
    previews: Vec<PathBuf>,
}

impl Workspace {
    fn release_paths(&mut self, paths: &[PathBuf], keys: &Arc<HashSet<String>>, pending: &mut Pending, cx: &mut Context<Self>) {
        for view in self.tabs.iter().flat_map(|t| std::iter::once(&t.left).chain(t.right.iter())) {
            if let Some(root) = pane_source(view.read(cx).location(), keys) {
                pending.panes.push((view.downgrade(), root.to_owned()));
            }
        }
        if let Some(tree) = self.side_tree.view() {
            pending.closed.extend(tree.update(cx, |t, cx| t.release_paths(paths, keys, cx)));
        }
        for preview in std::iter::once(&self.preview).chain(self.quick_look.iter()) {
            if let Some(path) = preview.update(cx, |p, cx| p.release_for_operation(keys, cx)) {
                pending.previews.push(path);
            }
        }
    }
}

/// Called after confirmation. The caller holds the returned token until the operation finishes,
/// so repainting a preview cannot reopen a file while Windows is still using its old name.
pub(crate) fn release_paths(paths: &[PathBuf], cx: &mut App) -> Task<Arc<HashSet<String>>> {
    let keys = Arc::new(paths.iter().filter(|p| p.is_absolute()).map(|p| norm(p)).collect::<HashSet<_>>());
    let paths = paths.to_vec();
    cx.spawn(async move |cx| {
        if keys.is_empty() {
            return keys;
        }
        // The initiating view may still be borrowed in the command handler. Visit all windows
        // after that handler returns, including inactive tabs and both halves of a split tab.
        let Pending { panes, mut closed, previews } = cx.update(|cx| {
            let mut pending = Pending { panes: Vec::new(), closed: Vec::new(), previews: paths.clone() };
            for (handle, ws) in open_workspaces(cx) {
                let Some(ws) = ws.upgrade() else { continue };
                let _ = handle.update(cx, |_, _, cx| ws.update(cx, |w, cx| w.release_paths(&paths, &keys, &mut pending, cx)));
            }
            pending
        });
        // Use the same preview-thread release for rename and move as for delete (issue 1134).
        let preview_closed = cx.background_spawn(async move {
            rf_win::preview_host::release_paths(&previews, std::time::Duration::from_secs(2));
        });
        if !panes.is_empty() {
            let roots: HashSet<_> = panes.iter().map(|(_, p)| p.clone()).collect();
            let places: HashMap<_, _> = cx.background_spawn(async move {
                roots.into_iter().map(|p| { let loc = destination(&p); (p, loc) }).collect()
            }).await;
            cx.update(|cx| {
                for (view, root) in panes {
                    let _ = view.update(cx, |v, cx| {
                        if pane_source(v.location(), &keys) == Some(root.as_path()) {
                            closed.extend(v.watch_stopped.take());
                            v.navigate(places[&root].clone(), cx);
                        }
                    });
                }
            });
        }
        // notify closes its Windows handle on its own thread. The callback is dropped once
        // that thread disconnects the debouncer, even for a watch still being opened.
        futures::future::join_all(closed).await;
        preview_closed.await;
        keys
    })
}

#[cfg(test)]
mod tests {
    use super::{destination, norm, pane_source, HashSet, Location, Path};

    #[test]
    fn folder_operation_leaves_the_outermost_source_and_preserves_siblings() {
        let keys: HashSet<_> = [r"D:\Tools\Ai\yasakani", r"D:\Tools\Ai\yasakani\models", r"\\Server\Share\A"]
            .iter().map(|p| norm(Path::new(p))).collect();
        for loc in [
            Location::Path(r"D:\Tools\Ai\YASAKANI\models".into()),
            Location::Search { root: r"D:\Tools\Ai\YASAKANI\models\x".into(), query: "x".into() },
            Location::DiskUsage(r"D:\Tools\Ai\YASAKANI".into()),
        ] {
            assert_eq!(pane_source(&loc, &keys), Some(Path::new(r"D:\Tools\Ai\YASAKANI")));
        }
        assert_eq!(pane_source(&Location::Path(r"\\?\UNC\SERVER\share\a\child".into()), &keys), Some(Path::new(r"\\?\UNC\SERVER\share\a")));
        assert!(pane_source(&Location::Path(r"D:\Tools\Ai\yasakani-old".into()), &keys).is_none());
        assert!(pane_source(&Location::Home, &keys).is_none());
    }

    #[test]
    fn folder_operation_uses_home_when_the_parent_cannot_be_opened() {
        let dir = std::env::temp_dir();
        assert_eq!(destination(&dir.join("source")), Location::Path(dir.clone()));
        let missing = dir.join(format!("rf-missing-parent-{}", std::process::id()));
        assert_eq!(destination(&missing.join("source")), Location::Home);
    }
}
