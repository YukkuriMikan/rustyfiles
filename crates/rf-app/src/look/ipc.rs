//! rustyfiles ↔ DirectLook iletileri (tek örnek borusu üzerinden, satır başına bir ileti).

use std::path::PathBuf;

use super::ShowOpts;

/// DirectLook'un tek örnek adı (boru ve kilit).
pub const APP: &str = "directlook";

/// The single-instance name. `RUSTYFILES_LOOK_INSTANCE=<x>` gives a test copy its own
/// ("directlook-<x>"), so it never talks to the user's running DirectLook.
pub fn app_name() -> String {
    match std::env::var("RUSTYFILES_LOOK_INSTANCE") {
        Ok(x) if !x.is_empty() => format!("{APP}-{x}"),
        _ => APP.to_string(),
    }
}
/// `--parent <pid>`: the rustyfiles process that started DirectLook.
pub const PARENT_ARG: &str = "--parent";
const PREFIX: &str = "\u{1}dl:";
const TO_APP_PREFIX: &str = "\u{1}directlook:";
/// Between the two paths of [`Msg::Compare`].
const PAIR: char = '\u{1F}';

/// DirectLook'a giden ileti.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
    /// Göster (komut satırı `--look`).
    Show(PathBuf, ShowOpts),
    /// Açıksa kapat, değilse göster (rustyfiles'ta Boşluk).
    Toggle(PathBuf),
    /// Seçim değişti: açıksa bu dosyaya geç, değilse bir şey yapma.
    Follow(PathBuf),
    /// Acknowledge only the arrow that requested this path. None cancels dependent keys.
    Stepped(u64, Option<PathBuf>),
    /// Only seek if the preview is still displaying this file when the message arrives.
    SeekVideo(PathBuf, i8),
    /// The file list owns this deletion. Only release the viewer and yield to its confirmation.
    PrepareDelete(PathBuf),
    FavoriteState(PathBuf, bool),
    /// Complete only the outstanding deletion of this path. No replacement means cancellation or failure.
    AfterDelete(PathBuf, Option<PathBuf>),
    /// Close the last preview without closing a newer one.
    CloseIfShowing(PathBuf),
    /// Two files side by side (Space on two selected files): left, right.
    Compare(PathBuf, PathBuf),
    Close,
    /// Ayar dosyası değişti.
    Reload,
    Quit,
    /// Yalnız çalışsın (arka planda başlatma).
    Wake,
    /// The icon in the notification area is to be looked at again (rustyfiles' own came or went; see `app::sync_tray`).
    TrayAgain,
    /// The rustyfiles that started DirectLook has ended (see `app::watch_parent`).
    ParentGone,
}

impl Msg {
    /// Answering a confirmation gives the list the last input. Grant foreground again
    /// on the reply so a focused preview can take it back, including on cancel (issue 4445).
    /// List-initiated deletes use the separate ordered PrepareDelete channel.
    pub fn grants_foreground(&self) -> bool {
        matches!(self, Msg::Show(..) | Msg::Toggle(..) | Msg::Compare(..) | Msg::AfterDelete(..))
    }

    pub fn encode(&self) -> String {
        let opts = |o: &ShowOpts| [(o.topmost, "top"), (o.pin, "pin")].iter().filter(|(on, _)| *on).map(|(_, n)| *n).collect::<Vec<_>>().join(",");
        match self {
            Msg::Show(p, o) => format!("{PREFIX}show|{}|{}", opts(o), p.display()),
            Msg::Toggle(p) => format!("{PREFIX}toggle|{}", p.display()),
            Msg::Follow(p) => format!("{PREFIX}follow|{}", p.display()),
            Msg::Stepped(id, p) => format!("{PREFIX}stepped|{id}|{}", p.as_deref().map(|p| p.to_string_lossy()).unwrap_or_default()),
            Msg::SeekVideo(p, by) => format!("{PREFIX}seek-video|{by}|{}", p.display()),
            // (U+001F, which no Windows path holds, parts the two)
            Msg::Compare(a, b) => format!("{PREFIX}compare|{}{PAIR}{}", a.display(), b.display()),
            Msg::PrepareDelete(p) => format!("{PREFIX}prepare-delete|{}", p.display()),
            Msg::FavoriteState(p, on) => format!("{PREFIX}starred|{}|{}", u8::from(*on), p.display()),
            Msg::AfterDelete(p, next) => format!("{PREFIX}after-delete|{}{PAIR}{}", p.display(), next.as_deref().map(|p| p.to_string_lossy()).unwrap_or_default()),
            Msg::CloseIfShowing(p) => format!("{PREFIX}close-if|{}", p.display()),
            Msg::Close => format!("{PREFIX}close"),
            Msg::Reload => format!("{PREFIX}reload"),
            Msg::Quit => format!("{PREFIX}quit"),
            Msg::Wake => String::new(),
            Msg::TrayAgain => format!("{PREFIX}tray"),
            Msg::ParentGone => format!("{PREFIX}parent-gone"),
        }
    }

    pub fn decode(s: &str) -> Option<Msg> {
        if s.trim().is_empty() {
            return Some(Msg::Wake);
        }
        let rest = s.strip_prefix(PREFIX)?;
        let (verb, arg) = rest.split_once('|').unwrap_or((rest, ""));
        Some(match verb {
            "show" => {
                let (opts, path) = arg.split_once('|')?;
                let mut o = ShowOpts::default();
                for w in opts.split(',') {
                    match w {
                        "top" => o.topmost = true,
                        "pin" => o.pin = true,
                        _ => {}
                    }
                }
                Msg::Show(PathBuf::from(path), o)
            }
            "toggle" => Msg::Toggle(PathBuf::from(arg)),
            "follow" => Msg::Follow(PathBuf::from(arg)),
            "stepped" => {
                let (id, path) = arg.split_once('|')?;
                if path.contains(['\r', '\n', '\0']) { return None; }
                Msg::Stepped(id.parse().ok()?, (!path.is_empty()).then(|| path.into()))
            }
            "seek-video" => {
                let (step, path) = arg.split_once('|')?;
                let by = step.parse::<i8>().ok()?;
                if path.is_empty() || !matches!(by.unsigned_abs(), 1 | 10 | 60) {
                    return None;
                }
                Msg::SeekVideo(PathBuf::from(path), by)
            }
            "compare" => {
                let (a, b) = arg.split_once(PAIR)?;
                Msg::Compare(PathBuf::from(a), PathBuf::from(b))
            }
            "prepare-delete" if !arg.is_empty() => Msg::PrepareDelete(PathBuf::from(arg)),
            "starred" => {
                let (state, path) = arg.split_once('|')?;
                if path.is_empty() || !matches!(state, "0" | "1") { return None; }
                Msg::FavoriteState(path.into(), state == "1")
            }
            "after-delete" => {
                let (old, next) = arg.split_once(PAIR)?;
                if old.is_empty() || next.contains(PAIR) { return None; }
                Msg::AfterDelete(old.into(), (!next.is_empty()).then(|| next.into()))
            }
            "close-if" if !arg.is_empty() => Msg::CloseIfShowing(PathBuf::from(arg)),
            "close" => Msg::Close,
            "reload" => Msg::Reload,
            "quit" => Msg::Quit,
            "tray" => Msg::TrayAgain,
            "parent-gone" => Msg::ParentGone,
            _ => return None,
        })
    }
}

/// Preserve the axis until the owning file list can apply its current layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arrow {
    Left,
    Right,
    Up,
    Down,
}

impl Arrow {
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            _ => None,
        }
    }
}

/// DirectLook'tan rustyfiles'a giden ileti.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToApp {
    /// Önizleme penceresi kapandı (rustyfiles "açık" bilgisini bırakır).
    LookClosed,
    /// Ayarlar → DirectLook sayfasını aç.
    OpenSettings,
    /// Navigate the list that supplied the preview.
    Step(Arrow),
    /// An arrow in a preview that needs an acknowledgement before processing more keys.
    StepFrom(u64, Arrow, PathBuf),
    /// Delete in DirectLook (Shift+Delete: `true`, for good): the shown file is deleted from the list it was opened from, the way
    /// Delete deletes it there (the same question, the Recycle Bin), and DirectLook goes on to the next file (`Msg::AfterDelete`).
    Delete(PathBuf, bool),
    Favorite(PathBuf),
}

impl ToApp {
    pub fn encode(&self) -> String {
        match self {
            ToApp::LookClosed => format!("{TO_APP_PREFIX}closed"),
            ToApp::OpenSettings => format!("{TO_APP_PREFIX}settings"),
            ToApp::StepFrom(id, arrow, path) => {
                let key = match arrow { Arrow::Right => "right", Arrow::Left => "left", Arrow::Up => "up", Arrow::Down => "down" };
                format!("{TO_APP_PREFIX}step|{id}|{key}|{}", path.display())
            }
            ToApp::Step(Arrow::Right) => format!("{TO_APP_PREFIX}next"),
            ToApp::Step(Arrow::Left) => format!("{TO_APP_PREFIX}prev"),
            ToApp::Step(Arrow::Up) => format!("{TO_APP_PREFIX}up"),
            ToApp::Step(Arrow::Down) => format!("{TO_APP_PREFIX}down"),
            ToApp::Delete(p, false) => format!("{TO_APP_PREFIX}delete|{}", p.display()),
            ToApp::Favorite(p) => format!("{TO_APP_PREFIX}favorite|{}", p.display()),
            ToApp::Delete(p, true) => format!("{TO_APP_PREFIX}delete-permanently|{}", p.display()),
        }
    }

    pub fn decode(s: &str) -> Option<ToApp> {
        let rest = s.strip_prefix(TO_APP_PREFIX)?;
        if let Some((verb, path)) = rest.split_once('|') {
            // (a message without a path deletes nothing)
            return match verb {
                _ if path.is_empty() || path.contains(['\r', '\n', '\0']) => None,
                "step" => {
                    let (id, rest) = path.split_once('|')?;
                    let (key, from) = rest.split_once('|')?;
                    if from.is_empty() { return None; }
                    Some(ToApp::StepFrom(id.parse().ok()?, Arrow::from_key(key)?, from.into()))
                }
                "delete" => Some(ToApp::Delete(PathBuf::from(path), false)),
                "favorite" => Some(ToApp::Favorite(path.into())),
                "delete-permanently" => Some(ToApp::Delete(PathBuf::from(path), true)),
                _ => None,
            };
        }
        match rest {
            "closed" => Some(ToApp::LookClosed),
            "settings" => Some(ToApp::OpenSettings),
            "next" => Some(ToApp::Step(Arrow::Right)),
            "prev" => Some(ToApp::Step(Arrow::Left)),
            "up" => Some(ToApp::Step(Arrow::Up)),
            "down" => Some(ToApp::Step(Arrow::Down)),
            _ => None,
        }
    }
}

/// The program DirectLook runs in: rustyfiles itself, with `--directlook` first (`app::DISPATCH_ARG`). Started directly, not through
/// rf-launcher's directlook.exe stub, so a preview waits for no extra process. (On Linux the program is plain "rustyfiles", issue 2.)
pub fn exe() -> Option<PathBuf> {
    let me = std::env::current_exe().ok()?;
    let p = me.with_file_name(format!("rustyfiles{}", std::env::consts::EXE_SUFFIX));
    Some(if p.exists() { p } else { me })
}

/// What the "Start with Windows" entry of DirectLook starts: rf-launcher's directlook.exe stub next to the program when it is
/// there (Task Manager's startup list then says "DirectLook", not a second "rustyfiles", and older entries already point at it),
/// else the program itself with `--directlook` (Linux, a build without the stub).
pub fn start_with_windows_command() -> Option<(PathBuf, Vec<&'static str>)> {
    let me = std::env::current_exe().ok()?;
    let stub = me.with_file_name(format!("directlook{}", std::env::consts::EXE_SUFFIX));
    if cfg!(windows) && stub.exists() {
        return Some((stub, vec!["--background"]));
    }
    Some((exe()?, vec![super::app::DISPATCH_ARG, "--background"]))
}

/// İletiyi DirectLook'a gönderir; çalışmıyorsa (ve `start` ise) onu bu iletiyle başlatır.
/// Hiç beklemez: arka planda yapılır.
pub fn send(msg: Msg, start: bool) {
    if msg.grants_foreground() {
        // Grant foreground permission synchronously while rustyfiles still holds the foreground
        // lock so DirectLook can activate its window after a previous auto-close (issue 4445).
        rf_win::look::win::allow_any_foreground();
    }
    std::thread::spawn(move || {
        let text = msg.encode();
        if rf_win::single_instance::send_to(&app_name(), &text) {
            return;
        }
        if !start {
            return;
        }
        let Some(exe) = exe() else {
            log::warn!("DirectLook: the program could not be found");
            return;
        };
        let mut cmd = std::process::Command::new(exe);
        cmd.arg(super::app::DISPATCH_ARG);
        if text.is_empty() {
            cmd.arg("--background");
        } else {
            cmd.args(["--msg", &text]);
        }
        // (DirectLook leaves with this process when nothing else needs it, a crash included: see `app::watch_parent`)
        cmd.args([PARENT_ARG, &std::process::id().to_string()]);
        match cmd.spawn() {
            // On Linux a child that ends stays a zombie until its parent waits for it, so a DirectLook that left (Quit from
            // Settings, a crash) stayed in the process list for as long as rustyfiles ran. This thread exists only for the start,
            // so it is the one that waits. (Windows keeps no such entry: dropping the handle is enough there.)
            #[cfg(unix)]
            Ok(mut child) => {
                let _ = child.wait();
            }
            #[cfg(not(unix))]
            Ok(_) => {}
            Err(e) => log::warn!("directlook başlatılamadı: {e}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Arrow, Msg, ToApp};
    use crate::look::ShowOpts;

    #[test]
    fn messages_round_trip() {
        let p = PathBuf::from(r"C:\a b\ş|x.mp4");
        for m in [
            Msg::Show(p.clone(), ShowOpts { topmost: true, pin: false }),
            Msg::Toggle(p.clone()),
            Msg::Follow(p.clone()),
            Msg::Stepped(31, Some(p.clone())),
            Msg::Stepped(32, None),
            Msg::SeekVideo(p.clone(), -60),
            Msg::SeekVideo(p.clone(), 1),
            Msg::PrepareDelete(p.clone()),
            Msg::FavoriteState(p.clone(), true),
            Msg::FavoriteState(p.clone(), false),
            Msg::AfterDelete(p.clone(), None),
            Msg::AfterDelete(p.clone(), Some(PathBuf::from(r"Z:\次の写真.png"))),
            Msg::CloseIfShowing(p.clone()),
            Msg::Compare(p.clone(), PathBuf::from(r"D:\yedek\ş|x.mp4")),
            Msg::Close,
            Msg::Reload,
            Msg::Quit,
            Msg::Wake,
            Msg::TrayAgain,
            Msg::ParentGone,
        ] {
            assert_eq!(Msg::decode(&m.encode()), Some(m.clone()), "{m:?}");
        }
        assert_eq!(Msg::decode(r"C:\klasör"), None);
        // a pair without its second path is no message
        assert_eq!(Msg::decode("\u{1}dl:compare|C:\\a.txt"), None);
        assert_eq!(Msg::decode("\u{1}dl:seek-video|7|x.mp4"), None);
        assert_eq!(Msg::decode("\u{1}dl:seek-video|10|"), None);
        assert_eq!(Msg::decode(""), Some(Msg::Wake));
    }

    #[test]
    fn vertical_arrows_stay_distinct_from_previous_and_next_item() {
        for (key, wire, arrow) in [
            ("left", "prev", Arrow::Left), ("right", "next", Arrow::Right),
            ("up", "up", Arrow::Up), ("down", "down", Arrow::Down),
        ] {
            let step = ToApp::StepFrom(42, arrow, PathBuf::from(r"Z:\次の|写真.jpg"));
            assert_eq!(ToApp::decode(&step.encode()), Some(step));
            let msg = ToApp::Step(Arrow::from_key(key).unwrap());
            assert_eq!(msg.encode(), format!("{}{wire}", super::TO_APP_PREFIX));
            assert_eq!(ToApp::decode(&msg.encode()), Some(ToApp::Step(arrow)));
        }
    }

    #[test]
    fn file_list_can_only_request_preview_preparation() {
        let path = PathBuf::from(r"D:\files\picture.png");
        let prepare = Msg::PrepareDelete(path.clone()).encode();
        assert_eq!(ToApp::decode(&prepare), None);
        assert_eq!(Msg::decode(&ToApp::Delete(path, false).encode()), None);
        assert_eq!(Msg::decode(&format!("{}delete-if|file", super::PREFIX)), None);
    }

    #[test]
    fn messages_to_rustyfiles() {
        let p = PathBuf::from(r"C:\a b\ş|x.jpg");
        for m in [ToApp::LookClosed, ToApp::OpenSettings, ToApp::Step(Arrow::Right), ToApp::Step(Arrow::Left), ToApp::Favorite(p.clone()), ToApp::Delete(p.clone(), false), ToApp::Delete(p, true)] {
            assert_eq!(ToApp::decode(&m.encode()), Some(m.clone()));
        }
        assert_eq!(ToApp::decode(r"C:\Windows"), None);
        assert_eq!(ToApp::decode("\u{1}directlook:delete|"), None, "no path, nothing to delete");
    }

    #[test]
    fn only_open_messages_and_preview_delete_replies_grant_foreground() {
        let p = PathBuf::from(r"C:\a.jpg");
        assert!(Msg::Show(p.clone(), ShowOpts::default()).grants_foreground());
        assert!(Msg::Toggle(p.clone()).grants_foreground());
        assert!(Msg::Compare(p.clone(), p.clone()).grants_foreground());
        assert!(Msg::AfterDelete(p.clone(), Some("next.png".into())).grants_foreground());
        assert!(Msg::AfterDelete(p.clone(), None).grants_foreground());
        for m in [
            Msg::FavoriteState(p.clone(), true), Msg::PrepareDelete(p.clone()), Msg::CloseIfShowing(p.clone()), Msg::Stepped(1, Some(p.clone())),
            Msg::Follow(p), Msg::Close, Msg::Reload, Msg::Quit, Msg::Wake, Msg::TrayAgain, Msg::ParentGone,
        ] {
            assert!(!m.grants_foreground(), "{m:?} must not grant foreground");
        }
    }
}
