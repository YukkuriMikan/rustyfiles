use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::model::IconSource;

const REFRESH_AFTER: Duration = Duration::from_secs(20);
const SEARCH_DEPTH: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkIcon {
    pub file: PathBuf,
    pub index: i32,
}

#[derive(Default)]
struct Index {
    by_program: HashMap<String, LinkIcon>,
    built_at: Option<Instant>,
    building: bool,
}

fn index() -> &'static Mutex<Index> {
    static INDEX: OnceLock<Mutex<Index>> = OnceLock::new();
    INDEX.get_or_init(Mutex::default)
}

pub fn program_key(p: &Path) -> String {
    p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

pub fn custom_icon_of(target: &Path, icon_file: &str, icon_index: i32, exists: impl Fn(&Path) -> bool) -> Option<LinkIcon> {
    let icon_file = icon_file.trim().trim_matches('"');
    if icon_file.is_empty() || target.as_os_str().is_empty() {
        return None;
    }
    let file = PathBuf::from(icon_file);
    if program_key(&file) == program_key(target) && icon_index == 0 {
        return None;
    }
    exists(&file).then_some(LinkIcon { file, index: icon_index })
}

pub fn icon_source(icon: &LinkIcon) -> IconSource {
    let is_ico = icon.file.extension().is_some_and(|e| e.eq_ignore_ascii_case("ico"));
    if is_ico { IconSource::File(icon.file.clone()) } else { IconSource::Resource { file: icon.file.clone(), index: icon.index } }
}

pub fn start_menu_icon(program: &Path) -> Option<IconSource> {
    let key = program_key(program);
    if !key.ends_with(".exe") {
        return None;
    }
    let mut ix = index().lock().ok()?;
    let stale = ix.built_at.is_none_or(|t| t.elapsed() >= REFRESH_AFTER);
    if stale && !ix.building {
        ix.building = true;
        let spawned = std::thread::Builder::new().name("dock-link-icons".into()).spawn(rebuild);
        if spawned.is_err() {
            ix.building = false;
        }
    }
    ix.by_program.get(&key).map(icon_source)
}

fn rebuild() {
    let mut found = HashMap::new();
    for root in crate::apps_direct::start_menu_roots() {
        collect(&root, SEARCH_DEPTH, &mut found);
    }
    if let Ok(mut ix) = index().lock() {
        ix.by_program = found;
        ix.built_at = Some(Instant::now());
        ix.building = false;
    }
}

fn collect(dir: &Path, depth: usize, found: &mut HashMap<String, LinkIcon>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            if depth > 0 {
                collect(&path, depth - 1, found);
            }
            continue;
        }
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) {
            continue;
        }
        let Some(facts) = super::pins::read_link(&path) else { continue };
        if let Some(icon) = custom_icon_of(&facts.target, &facts.icon_file, facts.icon_index, |p| p.is_file()) {
            found.insert(program_key(&facts.target), icon);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shortcut_with_its_own_picture_names_it() {
        let target = Path::new(r"C:\Apps\Player\player.exe");
        let got = custom_icon_of(target, r"C:\Users\u\AppData\Roaming\player\icons\official.ico", 0, |_| true);
        assert_eq!(got, Some(LinkIcon { file: PathBuf::from(r"C:\Users\u\AppData\Roaming\player\icons\official.ico"), index: 0 }));
        assert_eq!(icon_source(&got.unwrap()), IconSource::File(PathBuf::from(r"C:\Users\u\AppData\Roaming\player\icons\official.ico")));
    }

    #[test]
    fn the_programs_own_first_icon_is_not_a_custom_one() {
        let target = Path::new(r"C:\Apps\Player\player.exe");
        assert_eq!(custom_icon_of(target, r"c:/apps/player/PLAYER.EXE", 0, |_| true), None);
        assert_eq!(custom_icon_of(target, "", 0, |_| true), None);
        let other = custom_icon_of(target, r"C:\Apps\Player\player.exe", 3, |_| true).unwrap();
        assert_eq!(icon_source(&other), IconSource::Resource { file: PathBuf::from(r"C:\Apps\Player\player.exe"), index: 3 });
    }

    #[test]
    fn a_picture_that_is_gone_is_ignored() {
        let target = Path::new(r"C:\Apps\Player\player.exe");
        assert_eq!(custom_icon_of(target, r"C:\gone.ico", 0, |_| false), None);
    }

    #[test]
    fn only_programs_are_looked_up() {
        assert_eq!(start_menu_icon(Path::new(r"C:\Users\u\Pictures\cat.png")), None);
    }
}
