//! Windows installation hooks and metadata-only notifications for upstream releases.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use velopack::sources::GithubSource;
use velopack::{UpdateCheck, UpdateManager, VelopackApp};

pub const REPO: &str = "https://github.com/gelenmedya/rustyfiles";
/// AppUserModelID of the installed app (Velopack names shortcuts "velopack.<pack id>").
pub const APP_ID: &str = "velopack.rustyfiles";

/// The id this copy's windows have on the taskbar: the portable copy's own, so that its windows neither group under the installed
/// copy's pinned button nor start the installed copy from it (discussion 1208). Notifications keep [`APP_ID`], which is the one
/// a shortcut is registered for.
pub fn window_app_id() -> &'static str {
    if rf_win::portable::data_dir().is_some() { "velopack.rustyfiles.portable" } else { APP_ID }
}

/// First thing in `main`: Velopack's install / update / uninstall hooks run here and exit.
pub fn startup() {
    VelopackApp::build()
        // Stock packages, including any left by an older build, would overwrite this fork.
        .set_auto_apply_on_startup(false)
        .on_after_install_fast_callback(|_| {
            after_install_or_update();
            dialogs_on_by_default();
        })
        .on_after_update_fast_callback(|_| {
            after_install_or_update();
            remember_dialogs_turned_off();
        })
        .on_before_uninstall_fast_callback(|_| before_uninstall())
        .run();
}

/// Registrations that are on follow this install: the default file manager, DirectLook's start
/// with Windows, and the Open/Save dialog DLL (a per-build copy).
fn after_install_or_update() {
    let Ok(me) = std::env::current_exe().map(|e| rf_win::package::launch_path(&e)) else { return };
    if rf_win::default_fm::is_enabled(rf_win::default_fm::CLASSES) {
        let _ = rf_win::default_fm::enable(&me.display().to_string(), rf_win::default_fm::CLASSES);
    }
    // the start at sign-in written by an older version opened a window: it starts in the background now
    if rf_win::dialogs::starts_with_windows() {
        let _ = rf_win::dialogs::set_start_with_windows(&me, true);
    }
    if rf_win::dialogs::starts_with_windows_as("DirectLook") {
        let _ = rf_win::dialogs::set_start_with_windows_as("DirectLook", &me.with_file_name("directlook.exe"), &["--background"], true);
    }
    let _ = crate::dialog_registration(crate::DialogReg::Follow);
    // the icon the user chose for rustyfiles' shortcuts (the update wrote them with the default)
    if let Some(icon) = crate::settings::Settings::load().app_icon {
        rf_win::shell::ensure_com();
        rf_win::app_icon::apply(Some(&icon));
    }
}

/// A fresh install turns on rustyfiles' Open/Save dialogs (per user, no admin rights; Settings →
/// Advanced turns them off). Updates don't, so someone who turned them off keeps them off.
///
/// Running Setup again over an installed copy is an update done by hand, and it comes here as an install (issue 3007: the switch
/// came back on with every such update). What keeps it off is the mark of a switch turned off by hand (`crate::set_file_dialogs`),
/// not the presence of old settings: an uninstall takes the registration away and leaves no mark, so installing again turns the
/// dialogs on as a first install does, and so does an install after the portable copy.
fn dialogs_on_by_default() {
    if turns_dialogs_on(rf_win::dialog_reg::is_enabled(rf_win::dialog_reg::CLASSES), crate::file_dialogs_turned_off_by_hand()) {
        let _ = crate::dialog_registration(crate::DialogReg::Enable);
    }
}

/// Whether an install turns the Open/Save dialogs on: when they are off and it was not the user who turned them off.
fn turns_dialogs_on(already_on: bool, turned_off_by_hand: bool) -> bool {
    !already_on && !turned_off_by_hand
}

/// An update of an installed copy that finds the dialogs off: the install had turned them on, so the user turned them off, in a
/// version that left no mark of that yet. The mark is written now, for the next Setup run by hand (issue 3007).
fn remember_dialogs_turned_off() {
    if !rf_win::dialog_reg::is_enabled(rf_win::dialog_reg::CLASSES) {
        crate::mark_file_dialogs_off(true);
    }
}

/// Everything rustyfiles changed in Windows goes back (settings in %APPDATA% stay).
fn before_uninstall() {
    let classes = rf_win::default_fm::CLASSES;
    if rf_win::default_fm::is_enabled(classes) {
        let _ = rf_win::default_fm::disable(classes);
    }
    let _ = rf_win::dialog_reg::disable(rf_win::dialog_reg::CLASSES);
    // "rustyfiles as the Windows shell": the next sign-in starts Explorer again, and so does this session when we were its shell
    // (issue 1086: the value stayed and named a file the uninstall had deleted)
    if rf_win::shell_switch::undo_for_uninstall() {
        log::info!("uninstall: the Windows shell was given back to Explorer");
    }
    let none = Path::new("");
    let _ = rf_win::dialogs::set_start_with_windows_as("DirectLook", none, &[], false);
    let _ = rf_win::dialogs::set_start_with_windows(none, false);
    // Explorer's auto-hide, if the Dock turned it on, back to the user's own value
    if let Some(dir) = crate::settings::path().and_then(|p| p.parent().map(Path::to_path_buf)) {
        rf_win::taskbar_autohide::release(&dir);
    }
    // DirectLook holds its exe open
    rf_win::single_instance::send_to(&crate::look::ipc::app_name(), &crate::look::ipc::Msg::Quit.encode());
    std::thread::sleep(Duration::from_millis(500));
    // and so does a running dock (a process of its own that outlives rustyfiles' window)
    crate::dock::control::stop_for_update();
    // The add-ons live beside rustyfiles' folder, so the uninstall would leave them (see `addons::root`): HyperDownload's browser
    // and "Open with" entries go first, while its program is there, then the folder (what a running add-on holds stays).
    crate::hyperdownload::unregister_host();
    if let Some(root) = crate::addons::root().filter(|r| !r.starts_with(crate::settings::local_data_dir().unwrap_or_default())) {
        let _ = std::fs::remove_dir_all(root);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Not installed by Velopack: no updates.
    NotInstalled,
    /// The Microsoft Store edition (an MSIX package): the Store updates it, Velopack never looks. Nothing waiting there, or the
    /// Store could not be asked.
    Store,
    /// The Store edition: the Store has a newer version; the About page and the Status Center lead to its page.
    StoreUpdate,
    Idle,
    Checking,
    UpToDate,
    Available(String),
    Failed(String),
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// The available version, when a release between this one and it is marked important (see [`IMPORTANT_MARK`]).
static IMPORTANT: Mutex<Option<String>> = Mutex::new(None);

/// The mark that makes a release an important one: a line in its release notes on GitHub, an HTML comment, so nobody reading the
/// notes sees it. WHY (0.8.6 left the dock empty): an update was always
/// announced the same quiet way, "ready, restart", which a fix for a broken dock should not be.
pub const IMPORTANT_MARK: &str = "<!-- rustyfiles: important -->";

/// Whether the available `version` brings an important fix.
pub fn is_important(version: &str) -> bool {
    IMPORTANT.lock().unwrap_or_else(|p| p.into_inner()).as_deref() == Some(version)
}

/// "0.8.7", "v0.8.7", "0.8.7-beta.1" as numbers (a pre-release counts as its version).
fn version_parts(s: &str) -> Option<(u64, u64, u64)> {
    let core = s.trim().trim_start_matches('v').split(['-', '+']).next()?;
    let mut it = core.split('.').map(|x| x.parse::<u64>().ok());
    Some((it.next()??, it.next()??, it.next()??))
}

/// Whether one of `releases` (tag, notes) newer than `current` and not newer than `target` carries [`IMPORTANT_MARK`]: a copy that
/// skipped several releases is told when any of them was important.
fn any_important(releases: &[(String, String)], current: &str, target: &str) -> bool {
    let (Some(cur), Some(tgt)) = (version_parts(current), version_parts(target)) else { return false };
    releases.iter().any(|(tag, notes)| version_parts(tag).is_some_and(|v| v > cur && v <= tgt) && notes.contains(IMPORTANT_MARK))
}

/// Reads the latest releases' notes from GitHub and remembers whether the update to `target` is an important one. One request, only
/// when an update is found; on any failure the update is an ordinary one. Blocking.
fn learn_importance(target: &str) {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(8))).http_status_as_error(false).build().into();
    let api = REPO.replace("https://github.com/", "https://api.github.com/repos/") + "/releases?per_page=15";
    let releases: Vec<(String, String)> = agent
        .get(api)
        .header("User-Agent", format!("rustyfiles/{}", version()))
        .header("Accept", "application/vnd.github+json")
        .call()
        .ok()
        .filter(|r| r.status() == 200)
        .and_then(|mut r| r.body_mut().read_to_string().ok())
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter(|r| !r["draft"].as_bool().unwrap_or(false))
        .filter_map(|r| Some((r["tag_name"].as_str()?.to_string(), r["body"].as_str().unwrap_or("").to_string())))
        .collect();
    let important = any_important(&releases, &version(), target);
    if important {
        log::info!("update: {target} is an important update");
    }
    *IMPORTANT.lock().unwrap_or_else(|p| p.into_inner()) = important.then(|| target.to_string());
}

pub fn state() -> State {
    STATE.lock().unwrap().clone().unwrap_or(State::Idle)
}

fn set(s: State) {
    *STATE.lock().unwrap() = Some(s);
}

static ANNOUNCED: Mutex<Option<(String, std::time::Instant)>> = Mutex::new(None);

fn announce(version: String) {
    let mut last = ANNOUNCED.lock().unwrap();
    if last.as_ref().is_none_or(|(previous, _)| previous != &version) {
        *last = Some((version.clone(), std::time::Instant::now()));
        rf_win::tray::notify("RustyFiles", &format!("{} {version}", crate::i18n::t("Yeni sürüm var:")));
    }
    set(State::Available(version));
}

pub fn available_since() -> Option<std::time::Instant> {
    ANNOUNCED.lock().unwrap().as_ref().map(|(_, when)| *when)
}

pub fn busy() -> bool {
    matches!(state(), State::Checking)
}

/// The beta switch of the settings (About page), as the update checks read it: they run off the UI thread and cannot ask the
/// settings themselves. Set at start and before every check.
static BETAS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_beta_updates(on: bool) {
    BETAS.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether a version is a beta: it has a pre-release part ("0.7.0-beta.1"; build metadata after a plus does not count). Pure.
pub fn is_beta(version: &str) -> bool {
    version.split('+').next().unwrap_or("").contains('-')
}

/// Whether a copy looks at GitHub's PRE-RELEASES too. A beta is published as a pre-release, which the update source leaves out
/// unless it is asked for them, so a copy on an ordinary version with the switch off never sees one and never downloads one. The
/// switch asks for them; so does a copy that is a beta itself, or whoever installed a beta by hand would stay on it with no way on
/// until the release. Pure.
pub fn takes_betas(switch_on: bool, this_version: &str) -> bool {
    switch_on || is_beta(this_version)
}

fn manager() -> Option<UpdateManager> {
    let betas = takes_betas(BETAS.load(std::sync::atomic::Ordering::Relaxed), env!("CARGO_PKG_VERSION"));
    UpdateManager::new(GithubSource::new(REPO, None, betas), None, None).ok()
}

/// This build's version (Velopack's when installed, else the crate's). Read once.
/// "0.1.0 · b241ace · 2026.11.08 02:40": the version, the commit and when it was built. The year stands first so the day and the
/// month cannot be swapped when the stamp is read (issue 1943).
pub fn version_full() -> String {
    let built = env!("RUSTYFILES_BUILT").parse::<i64>().ok().and_then(|s| chrono::DateTime::from_timestamp(s, 0));
    let when = built.map(|t| build_stamp(&t.with_timezone(&chrono::Local))).unwrap_or_default();
    format!("{} · {} · {when}", version(), env!("RUSTYFILES_COMMIT"))
}

fn build_stamp<Tz: chrono::TimeZone>(when: &chrono::DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    when.format("%Y.%m.%d %H:%M").to_string()
}

pub fn version() -> String {
    static V: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    V.get_or_init(|| manager().map(|m| m.get_current_version_as_string()).unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())).clone()
}

/// How long a check may wait on GitHub before it is called a failure. The update source has no timeout of its own: a connection that
/// is made and then stalls (a proxy holding the socket, a half-open link) left the card saying "Checking…" until the app was closed
/// (a user in China, 2026-12-04: `api.github.com` answered its headers and then took over 20 s for the body, and the check never
/// came back).
const CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// Runs `f` on a thread of its own and gives up after `timeout`: `None` means it did not return in time, and its result is dropped.
fn within<T: Send + 'static>(timeout: std::time::Duration, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(timeout).ok()
}

/// Reads the official release feed. Both manual and background checks end at notification.
pub fn check() {
    {
        let mut current = STATE.lock().unwrap();
        if matches!(*current, Some(State::Checking)) {
            return;
        }
        *current = Some(State::Checking);
    }
    if let Ok(fake) = std::env::var("RUSTYFILES_FAKE_UPDATE") {
        std::thread::sleep(Duration::from_millis(1500));
        if fake.trim() == "important" {
            *IMPORTANT.lock().unwrap() = Some("9.9.9".into());
        }
        announce("9.9.9".into());
        return;
    }
    // the Store edition is the Store's to update (its policy: no updates of its own): asked whether the Store has one
    if rf_win::package::is_packaged() {
        match rf_win::package::store_update_available() {
            Ok(true) => set(State::StoreUpdate),
            Ok(false) => set(State::Store),
            Err(e) => {
                log::info!("store edition: the Store could not be asked for an update: {e}");
                set(State::Store);
            }
        }
        return;
    }
    let Some(um) = manager() else {
        set(State::NotInstalled);
        return;
    };
    match within(CHECK_TIMEOUT, move || um.check_for_updates()) {
        Some(Ok(UpdateCheck::UpdateAvailable(info))) => {
            let version = info.TargetFullRelease.Version;
            learn_importance(&version);
            announce(version);
        }
        Some(Ok(_)) => set(State::UpToDate),
        Some(Err(e)) => set(State::Failed(e.to_string())),
        None => set(State::Failed("GitHub did not answer within 20 seconds; check the connection".into())),
    }
}

pub fn open_releases() {
    std::thread::spawn(|| {
        let _ = rf_win::shell::open(Path::new(&format!("{REPO}/releases")));
    });
}

/// Checks after startup, then every two hours while notifications are enabled.
pub fn spawn_checks(cx: &mut gpui_kit::App, changed: impl Fn(&mut gpui_kit::App) + 'static) {
    // test copies don't look for updates, unless they fake one (RUSTYFILES_FAKE_UPDATE)
    let fake = std::env::var_os("RUSTYFILES_FAKE_UPDATE").is_some();
    // the Store edition: the Store updates it, the checks below ask the Store (asked first, so that a test copy of the package says
    // so too)
    if rf_win::package::is_packaged() && !fake {
        log::info!("store edition: package {}", rf_win::package::full_name().unwrap_or_default());
        set(State::Store);
    }
    if std::env::var_os("RUSTYFILES_CONFIG_DIR").is_some() && !fake {
        return;
    }
    cx.spawn(async move |cx| {
        let mut wait = Duration::from_secs(if fake { 2 } else { 30 });
        loop {
            cx.background_executor().timer(wait).await;
            // a file manager stays open for days: a long gap meant releases waited a day to arrive
            // (GitHub allows 60 unauthenticated calls an hour; this is one call every two hours)
            wait = Duration::from_secs(2 * 3600);
            let (auto, betas) = cx.update(|cx| {
                let s = cx.global::<crate::settings::Settings>();
                (s.auto_update, s.beta_updates)
            });
            set_beta_updates(betas);
            if !auto {
                continue;
            }
            let run = cx.background_executor().spawn(async { check() });
            redraw_while_busy(cx).await;
            run.await;
            cx.update(|cx| changed(cx));
        }
    })
    .detach();
}

/// Redraws the windows a few times a second while a release check runs.
pub async fn redraw_while_busy(cx: &mut gpui_kit::AsyncApp) {
    cx.background_executor().timer(Duration::from_millis(50)).await;
    while busy() {
        cx.update(|cx| cx.refresh_windows());
        cx.background_executor().timer(Duration::from_millis(150)).await;
    }
    cx.update(|cx| cx.refresh_windows());
}

/// The one-time "star it on GitHub" strip: after a week and 30 starts, until answered.
pub fn star_due(s: &crate::settings::Settings) -> bool {
    let now = chrono::Utc::now().timestamp_millis();
    !s.star_asked && s.first_start_ms > 0 && s.starts >= 30 && now - s.first_start_ms >= 7 * 24 * 3600 * 1000
}

/// Where a coffee is bought (the README's button).
pub const DONATE: &str = "https://www.buymeacoffee.com/ozerguzel";

const DAY_MS: i64 = 24 * 3600 * 1000;

/// The "buy me a coffee" strip: after two weeks and 40 starts, then again some weeks after each
/// answer, until turned off. Never on the same day as the star strip.
pub fn donate_due(s: &crate::settings::Settings) -> bool {
    let now = chrono::Utc::now().timestamp_millis();
    if s.donate_never || star_due(s) || s.first_start_ms == 0 || s.starts < 40 {
        return false;
    }
    let first = s.first_start_ms + 14 * DAY_MS;
    now >= first.max(s.donate_next_ms)
}

/// How long the strip stays away after an answer: longer after a coffee than after "later".
pub fn donate_answered(s: &mut crate::settings::Settings, donated: bool) {
    let now = chrono::Utc::now().timestamp_millis();
    s.donate_next_ms = now + if donated { 120 } else { 30 } * DAY_MS;
    s.donate_seen = s.donate_seen.saturating_add(1);
}

/// Counted at each start of the app (not for test copies or a dialog-only start). The very first start of a new install also
/// makes rustyfiles the file manager (`first_start_defaults`).
pub fn count_start(cx: &mut gpui_kit::App) {
    if std::env::var_os("RUSTYFILES_CONFIG_DIR").is_some() {
        return;
    }
    let now = chrono::Utc::now().timestamp_millis();
    let first = cx.global::<crate::settings::Settings>().first_start_ms == 0;
    crate::settings::update(cx, |s| {
        if s.first_start_ms == 0 {
            s.first_start_ms = now;
        }
        s.starts = s.starts.saturating_add(1);
    });
    if first {
        first_start_defaults(cx);
    }
}

/// Whether the first start takes over folders: not for a portable copy (it leaves the registry alone) and not when another file
/// manager already opens folders for this user (taking that over would be a surprise; Quick setup offers it instead).
fn takes_over_at_first_start(portable: bool, other_handler: bool) -> bool {
    !portable && !other_handler
}

/// A new install opens folders in rustyfiles from the start (the user, 2026-12-07: "otherwise why would they download it"):
/// the default file manager (Win+E, folders on the desktop, other programs' "Show in folder") and the catch of the Explorer windows
/// other programs open, which closes the gap the registration leaves. Existing installs keep what they chose; Quick setup on Home
/// offers it. Both are undone by their switches in Settings and by uninstalling.
fn first_start_defaults(cx: &mut gpui_kit::App) {
    let portable = rf_win::portable::data_dir().is_some();
    cx.spawn(async move |cx| {
        let taken = cx
            .background_executor()
            .spawn(async move {
                let classes = rf_win::default_fm::CLASSES;
                let other = rf_win::default_fm::other_folder_handler(classes).is_some_and(|o| o.program_exists);
                if !takes_over_at_first_start(portable, other) {
                    return false;
                }
                let Ok(exe) = std::env::current_exe().map(|e| rf_win::package::launch_path(&e)) else { return false };
                if let Err(e) = rf_win::default_fm::enable(&exe.display().to_string(), classes) {
                    log::warn!("first start: default file manager: {e:#}");
                    return false;
                }
                let on = rf_win::default_fm::is_enabled(classes);
                crate::DEFAULT_FM.store(on, std::sync::atomic::Ordering::Relaxed);
                on
            })
            .await;
        if taken {
            log::warn!("first start: rustyfiles is the file manager");
            let _ = cx.update(|cx| crate::settings::update(cx, |s| s.catch_explorer_windows = true));
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::{DAY_MS, build_stamp, donate_answered, donate_due, is_beta, star_due, takes_betas, takes_over_at_first_start, turns_dialogs_on, within};

    #[test]
    fn an_install_turns_the_open_save_dialogs_on_unless_the_user_turned_them_off() {
        assert!(turns_dialogs_on(false, false), "a first install, and an install after an uninstall or after the portable copy");
        assert!(!turns_dialogs_on(false, true), "Setup run again by someone who turned them off (issue 3007)");
        assert!(!turns_dialogs_on(true, false));
        assert!(!turns_dialogs_on(true, true));
    }

    #[test]
    fn the_build_stamp_reads_year_first() {
        let when = chrono::DateTime::from_timestamp(1_793_000_000, 0).unwrap();
        assert_eq!(build_stamp(&when), "2026.10.26 07:33");
    }

    /// A new install takes over folders, unless it is a portable copy or another file manager opens them already.
    #[test]
    fn the_first_start_takes_over_folders_only_when_nothing_else_does() {
        assert!(takes_over_at_first_start(false, false));
        assert!(!takes_over_at_first_start(true, false), "a portable copy leaves the registry alone");
        assert!(!takes_over_at_first_start(false, true), "another file manager is kept");
    }
    use std::time::Duration;

    /// Manual, needs the network: the update source's TLS setup (vendor/velopack: Windows' certificate store, issue 121) reaches
    /// GitHub. `cargo test -p rf-app --lib installer::tests::github_answers_through_the_windows_store -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn github_answers_through_the_windows_store() {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
            .build()
            .into();
        let body = agent.get("https://api.github.com/repos/gelenmedya/rustyfiles/releases?per_page=1").call().unwrap().body_mut().read_to_string().unwrap();
        println!("{} bytes", body.len());
        assert!(body.contains("releases.win.json"));
    }

    #[test]
    fn a_beta_is_a_version_with_a_pre_release_part() {
        assert!(is_beta("0.7.0-beta.1"));
        assert!(is_beta("1.0.0-rc.2+build.5"));
        assert!(!is_beta("0.6.5"));
        assert!(!is_beta("0.7.0"));
        assert!(!is_beta("0.7.0+with-a-hyphen-in-the-build-part"));
        assert!(!is_beta(""));
    }

    #[test]
    fn a_check_that_does_not_come_back_is_given_up_on() {
        assert_eq!(
            within(Duration::from_millis(30), || {
                std::thread::sleep(Duration::from_millis(400));
                7
            }),
            None
        );
        assert_eq!(within(Duration::from_secs(5), || 7), Some(7));
    }

    #[test]
    fn an_ordinary_copy_takes_betas_only_when_its_switch_is_on_and_a_beta_always_does() {
        assert!(!takes_betas(false, "0.6.5"), "the installed copies of today: a beta is never downloaded by itself");
        assert!(!takes_betas(false, "0.7.0"));
        assert!(takes_betas(true, "0.7.0"));
        assert!(takes_betas(false, "0.7.0-beta.1"), "installed by hand: the next betas and then the release");
        assert!(takes_betas(true, "0.7.0-beta.1"));
        // the default of the setting is off
        assert!(!crate::settings::Settings::default().beta_updates);
    }

    #[test]
    fn coffee_strip_now_and_then() {
        let now = chrono::Utc::now().timestamp_millis();
        let mut s = crate::settings::Settings::default();
        s.star_asked = true;
        s.first_start_ms = now - 15 * DAY_MS;
        s.starts = 39;
        assert!(!donate_due(&s)); // too few starts
        s.starts = 40;
        assert!(donate_due(&s));
        s.first_start_ms = now - 13 * DAY_MS;
        assert!(!donate_due(&s)); // not two weeks yet
        s.first_start_ms = now - 15 * DAY_MS;
        donate_answered(&mut s, false);
        assert!(!donate_due(&s) && s.donate_seen == 1); // "later": a month away
        s.donate_next_ms = now - 1;
        assert!(donate_due(&s));
        donate_answered(&mut s, true);
        assert!(s.donate_next_ms - now >= 119 * DAY_MS); // after a coffee: four months
        s.donate_next_ms = 0;
        s.donate_never = true;
        assert!(!donate_due(&s));
        // never together with the star strip
        let mut t = crate::settings::Settings::default();
        t.first_start_ms = now - 15 * DAY_MS;
        t.starts = 50;
        assert!(star_due(&t) && !donate_due(&t));
    }

    #[test]
    fn star_strip_waits_a_week_and_30_starts() {
        let now = chrono::Utc::now().timestamp_millis();
        let week = 7 * 24 * 3600 * 1000;
        let mut s = crate::settings::Settings::default();
        assert!(!star_due(&s)); // never started
        s.first_start_ms = now - week - 1;
        s.starts = 29;
        assert!(!star_due(&s));
        s.starts = 30;
        assert!(star_due(&s));
        s.first_start_ms = now - week + 60_000;
        assert!(!star_due(&s)); // not a week yet
        s.first_start_ms = now - week - 1;
        s.star_asked = true;
        assert!(!star_due(&s));
    }
}

#[cfg(test)]
mod important_tests {
    use super::{IMPORTANT_MARK, any_important, version_parts};

    #[test]
    fn versions_are_read_as_numbers() {
        assert_eq!(version_parts("v0.8.7"), Some((0, 8, 7)));
        assert_eq!(version_parts("0.10.0-beta.2"), Some((0, 10, 0)));
        assert_eq!(version_parts("0.8"), None);
        assert!(version_parts("0.10.0") > version_parts("0.9.12"), "numbers, not text");
    }

    #[test]
    fn an_update_is_important_when_a_release_on_the_way_is_marked() {
        let notes = |important: bool| if important { format!("## Fixed\n{IMPORTANT_MARK}\n- the dock") } else { "## Fixed\n- a typo".to_string() };
        let rel = |tag: &str, imp: bool| (tag.to_string(), notes(imp));
        let list = vec![rel("v0.8.9", false), rel("v0.8.8", false), rel("v0.8.7", true), rel("v0.8.6", false)];
        assert!(any_important(&list, "0.8.6", "0.8.9"), "0.8.7 is on the way from 0.8.6 to 0.8.9");
        assert!(any_important(&list, "0.8.6", "0.8.7"));
        assert!(!any_important(&list, "0.8.7", "0.8.9"), "already past the important one");
        assert!(!any_important(&list, "0.8.5", "0.8.6"), "the important one is after the target");
        assert!(!any_important(&[rel("v0.8.7", false)], "0.8.6", "0.8.7"));
        assert!(!any_important(&list, "x", "0.8.9"), "an unreadable version: ordinary");
    }
}
