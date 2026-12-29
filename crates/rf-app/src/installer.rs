//! Windows installation hooks and metadata-only notifications for upstream releases.

use crate::settings::SettingsExt as _;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use velopack::sources::{GithubSource, UpdateSource};
use velopack::{VelopackAsset, VelopackAssetFeed};
use velopack::{UpdateCheck, UpdateManager, VelopackApp};

pub const REPO: &str = "https://github.com/gelenmedya/rustyfiles";
/// Where the nightly builds are published. A repository of their own: an installed copy reads only the ten newest releases of
/// [`REPO`], so a build a day there would push the stable release out of that list (and be announced everywhere a release is).
const NIGHTLY_REPO: &str = "https://github.com/gelenmedya/rustyfiles-nightly";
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
        // (an install registers nothing new by itself: what a new install may take over is asked in its first window, `ask_first_start`)
        .on_after_install_fast_callback(|_| after_install_or_update())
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

/// Whether the first start's question has rustyfiles' Open/Save dialogs ticked: when they are off and it was not the user who
/// turned them off (the mark of `crate::set_file_dialogs`, issue 3007). Until 1.3.0 an install turned them on by itself in these
/// cases; see [`ask_first_start`] for why it asks now.
fn ticks_dialogs(already_on: bool, turned_off_by_hand: bool) -> bool {
    !already_on && !turned_off_by_hand
}

/// An update of an installed copy that finds the dialogs off: the user turned them off (or did not take them at the first start's
/// question), perhaps in a version that left no mark of that yet. The mark is written now (issue 3007).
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
    // (its DLL stays, outside the install folder: a packaged app can keep the registration in a hive of its own, and without the DLL
    // that app opens no file dialog any more; see `dialog_registration`)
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
        rf_win::shell::ensure_com();
        crate::addons::remove_start_entries();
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

/// The waiting version whose release notes were already read by [`learn_importance`].
static IMPORTANCE_LEARNED: Mutex<Option<String>> = Mutex::new(None);

/// Reads the latest releases' notes from GitHub and remembers whether the update to `target` is an important one. One request, only
/// when an update is found; on any failure the update is an ordinary one. Blocking. The same waiting version is asked about
/// once. Every check used to spend one more GitHub call on notes it had already read (issue 3701).
fn learn_importance(target: &str) {
    if IMPORTANCE_LEARNED.lock().unwrap_or_else(|p| p.into_inner()).as_deref() == Some(target) {
        return;
    }
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(8))).http_status_as_error(false).build().into();
    let api = REPO.replace("https://github.com/", "https://api.github.com/repos/") + "/releases?per_page=15";
    let answer = agent
        .get(api)
        .header("User-Agent", format!("rustyfiles/{}", version()))
        .header("Accept", "application/vnd.github+json")
        .call()
        .ok()
        .filter(|r| r.status() == 200)
        .and_then(|mut r| r.body_mut().read_to_string().ok())
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|v| v.as_array().cloned());
    let learned = answer.is_some();
    let releases: Vec<(String, String)> = answer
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
    if learned {
        *IMPORTANCE_LEARNED.lock().unwrap_or_else(|p| p.into_inner()) = Some(target.to_string());
    }
}

pub fn state() -> State {
    STATE.lock().unwrap().clone().unwrap_or(State::Idle)
}

fn set(s: State) {
    *STATE.lock().unwrap() = Some(s);
}

static ANNOUNCED: Mutex<Option<(String, std::time::Instant)>> = Mutex::new(None);

/// Compare the feed against the running build before advertising a new version.
pub fn newer_than_waiting(target: &str, waiting: &str) -> bool {
    fn split(v: &str) -> (Vec<u64>, Option<Vec<u64>>) {
        let v = v.trim().trim_start_matches('v').split('+').next().unwrap_or("");
        let (core, pre) = match v.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (v, None),
        };
        let nums = |s: &str| s.split(['.', '-']).map(|p| p.chars().filter(char::is_ascii_digit).collect::<String>().parse().unwrap_or(0)).collect::<Vec<u64>>();
        let mut c = nums(core);
        c.resize(3, 0);
        (c, pre.map(nums))
    }
    let (tc, tp) = split(target);
    let (wc, wp) = split(waiting);
    if tc != wc {
        return tc > wc;
    }
    match (tp, wp) {
        (None, Some(_)) => true,
        (Some(t), Some(w)) => t > w,
        _ => false,
    }
}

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

/// The update channel of the settings (About page), as the update checks read it: they run off the UI thread and cannot ask
/// the settings themselves. Set at start and before every check. Stored as a number: 0 Stable, 1 Canary, 2 Nightly.
static CHANNEL: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn set_update_channel(channel: crate::settings::UpdateChannel) {
    use crate::settings::UpdateChannel;
    let n = match channel { UpdateChannel::Stable => 0, UpdateChannel::Canary => 1, UpdateChannel::Nightly => 2 };
    CHANNEL.store(n, std::sync::atomic::Ordering::Relaxed);
}

fn update_channel() -> crate::settings::UpdateChannel {
    use crate::settings::UpdateChannel;
    match CHANNEL.load(std::sync::atomic::Ordering::Relaxed) {
        1 => UpdateChannel::Canary,
        2 => UpdateChannel::Nightly,
        _ => UpdateChannel::Stable,
    }
}

/// The GitHub source with the channel's releases kept and the rest left out. Velopack's source knows only "pre-releases or
/// not", which cannot tell a beta from a nightly build: without this, a Canary copy would take a nightly build the day one
/// is published. The feed's assets carry their version, so the channel's rule (`UpdateChannel::accepts`) is applied there.
struct ChannelSource {
    inner: GithubSource,
    /// [`NIGHTLY_REPO`], asked by the Nightly channel only.
    nightly: Option<GithubSource>,
    channel: crate::settings::UpdateChannel,
}

fn is_nightly(version: &str) -> bool {
    version.split_once('-').is_some_and(|(_, pre)| pre.starts_with("nightly"))
}

/// Whether `offered` is a nightly build from before this copy was built (or of the same day, which cannot be told apart by the
/// version), for a copy that is not a nightly itself. Pure.
///
/// WHY (issue 6384): "1.3.5-nightly…" stands above "1.3.5-beta.2" in the order of versions whatever their dates are. A copy on the
/// Nightly channel that had taken beta.2 was given the nightly build of the day before, again after every start.
fn older_nightly(offered: &str, own: &str, built: i64) -> bool {
    if !is_nightly(offered) || is_nightly(own) {
        return false;
    }
    let Some(day) = offered.split_once("-nightly.").and_then(|(_, rest)| rest.split('.').next()?.parse::<u32>().ok()) else { return false };
    let Some(own_day) = chrono::DateTime::from_timestamp(built, 0).and_then(|t| t.format("%Y%m%d").to_string().parse::<u32>().ok()) else { return false };
    day <= own_day
}

/// [`older_nightly`] for this copy.
fn older_than_this(offered: &str) -> bool {
    env!("RUSTYFILES_BUILT").parse().is_ok_and(|built| older_nightly(offered, env!("CARGO_PKG_VERSION"), built))
}

/// Whether the channel of the settings takes `version` in a copy of version `own` built at `built`. Pure.
fn channel_takes(channel: crate::settings::UpdateChannel, version: &str, own: &str, built: i64) -> bool {
    channel.effective(own).accepts(version) && !older_nightly(version, own, built)
}

/// [`channel_takes`] for this copy and the channel as it is now. Asked for a downloaded update too, not only for what the feed offers:
/// one that was downloaded on Nightly still waited after the user went back to Stable, and the next restart installed it.
fn takes(version: &str) -> bool {
    channel_takes(update_channel(), version, env!("CARGO_PKG_VERSION"), env!("RUSTYFILES_BUILT").parse().unwrap_or(0))
}

/// Whether the folder of downloaded updates holds a test build, by its file names (a start waits for this: no package is opened).
fn test_build_waits() -> bool {
    let packages = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.parent()?.join("packages")));
    packages.and_then(|dir| std::fs::read_dir(dir).ok()).is_some_and(|files| {
        files.flatten().any(|f| f.file_name().to_string_lossy().strip_suffix("-full.nupkg").is_some_and(|n| n.contains("-beta") || n.contains("-nightly")))
    })
}

/// The downloaded update that waits for the restart, unless this copy does not take it (any more, see [`takes`]).
fn waiting_update(um: &UpdateManager) -> Option<VelopackAsset> {
    um.get_update_pending_restart().filter(|a| takes(&a.Version))
}

/// The two feeds of the Nightly channel as one. One that cannot be read leaves the other's releases, and only both failing is a
/// failed check. The difference packages are left out: each is made from the release before it in its OWN repository, so a chain
/// across the two never fits, and Velopack would download it before it turned to the full package. Pure.
fn nightly_feed<E: std::fmt::Display>(releases: Result<VelopackAssetFeed, E>, nightlies: Result<VelopackAssetFeed, E>) -> Result<VelopackAssetFeed, E> {
    let mut feed = match (releases, nightlies) {
        (Ok(mut all), Ok(more)) => {
            all.Assets.extend(more.Assets);
            all
        }
        (Ok(one), Err(e)) | (Err(e), Ok(one)) => {
            log::warn!("update: one of the two feeds of the Nightly channel could not be read: {e}");
            one
        }
        (Err(e), Err(_)) => return Err(e),
    };
    feed.Assets.retain(|a| a.Type.eq_ignore_ascii_case("Full"));
    Ok(feed)
}

impl UpdateSource for ChannelSource {
    fn get_release_feed(&self, channel: &str, app: &velopack::bundle::Manifest, staged_user_id: &str) -> Result<VelopackAssetFeed, velopack::Error> {
        let releases = self.inner.get_release_feed(channel, app, staged_user_id);
        let mut feed = match &self.nightly {
            Some(nightly) => nightly_feed(releases, nightly.get_release_feed(channel, app, staged_user_id))?,
            None => releases?,
        };
        feed.Assets.retain(|a| self.channel.accepts(&a.Version) && !older_than_this(&a.Version));
        Ok(feed)
    }
    fn download_release_entry(&self, asset: &VelopackAsset, local_file: &Path, progress_sender: Option<std::sync::mpsc::Sender<i16>>) -> Result<(), velopack::Error> {
        let from = self.nightly.as_ref().filter(|_| is_nightly(&asset.Version)).unwrap_or(&self.inner);
        from.download_release_entry(asset, local_file, progress_sender)
    }
}

/// Whether a version is a beta: it has a pre-release part ("0.7.0-beta.1"; build metadata after a plus does not count). Pure.
pub fn is_beta(version: &str) -> bool {
    version.split('+').next().unwrap_or("").contains('-')
}

fn manager() -> Option<UpdateManager> {
    // a beta or nightly copy follows at least its own channel (`UpdateChannel::effective`); pre-releases are asked for
    // whenever the channel is not Stable, and the feed is then narrowed to the channel's own releases
    let channel = update_channel().effective(env!("CARGO_PKG_VERSION"));
    let prereleases = channel != crate::settings::UpdateChannel::Stable;
    let nightly = (channel == crate::settings::UpdateChannel::Nightly).then(|| GithubSource::new(NIGHTLY_REPO, None, true));
    UpdateManager::new(ChannelSource { inner: GithubSource::new(REPO, None, prereleases), nightly, channel }, None, None).ok()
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

/// How long a check waits before it asks GitHub again after GitHub said the rate limit is reached (issue 3701). GitHub counts
/// the calls of one address together and the allowance comes back over an hour. Asking again at once only spends the next
/// answer on the same refusal. A plain network failure sets no wait. That one may pass in a moment and the button should
/// work again at once.
const RATE_LIMIT_WAIT: Duration = Duration::from_secs(15 * 60);
static RATE_LIMITED_AT: Mutex<Option<std::time::Instant>> = Mutex::new(None);

/// Whether a failed check was refused for the rate limit and not for the network or anything else. Pure.
fn is_rate_limit(error: &str) -> bool {
    error.to_ascii_lowercase().contains("rate limit")
}

/// The wait still left after a rate limit answer at `limited_at`. Pure.
fn rate_limit_left(limited_at: Option<std::time::Instant>, now: std::time::Instant) -> Option<Duration> {
    let left = RATE_LIMIT_WAIT.checked_sub(now.duration_since(limited_at?))?;
    (!left.is_zero()).then_some(left)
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
    if let Some(left) = rate_limit_left(*RATE_LIMITED_AT.lock().unwrap_or_else(|p| p.into_inner()), std::time::Instant::now()) {
        let minutes = left.as_secs().div_ceil(60);
        set(State::Failed(format!("GitHub rate limit reached. Try again in about {minutes} minutes.")));
        return;
    }
    match within(CHECK_TIMEOUT, move || um.check_for_updates()) {
        Some(Ok(UpdateCheck::UpdateAvailable(info))) if newer_than_waiting(&info.TargetFullRelease.Version, env!("CARGO_PKG_VERSION")) => {
            *RATE_LIMITED_AT.lock().unwrap_or_else(|p| p.into_inner()) = None;
            let version = info.TargetFullRelease.Version;
            learn_importance(&version);
            announce(version);
        }
        Some(Ok(_)) => {
            *RATE_LIMITED_AT.lock().unwrap_or_else(|p| p.into_inner()) = None;
            set(State::UpToDate);
        }
        Some(Err(e)) => {
            if is_rate_limit(&e.to_string()) {
                *RATE_LIMITED_AT.lock().unwrap_or_else(|p| p.into_inner()) = Some(std::time::Instant::now());
            }
            set(State::Failed(e.to_string()));
        }
        None => set(State::Failed("GitHub did not answer within 20 seconds; check the connection".into())),
    }
}

pub fn open_releases() {
    std::thread::spawn(|| {
        let _ = rf_win::shell::open(Path::new(&format!("{REPO}/releases")));
    });
}

/// Checks after startup, then every two hours while notifications are enabled.
pub fn spawn_checks(cx: &mut gpui::App, changed: impl Fn(&mut gpui::App) + 'static) {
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
            let (auto, channel) = cx.update(|cx| {
                let s = cx.global::<crate::settings::Settings>();
                (s.auto_update, s.beta_updates)
            });
            set_update_channel(channel);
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
pub async fn redraw_while_busy(cx: &mut gpui::AsyncApp) {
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
    donate_due_at(s, chrono::Utc::now().timestamp_millis())
}

fn donate_due_at(s: &crate::settings::Settings, now: i64) -> bool {
    if s.donate_never || star_due(s) || s.first_start_ms == 0 {
        return false;
    }
    if s.starts < 40 {
        return stuck_count_due(s, now);
    }
    let first = s.first_start_ms + 14 * DAY_MS;
    now >= first.max(s.donate_next_ms)
}

/// An install from before this had a count of starts that stood still while it ran in the background (`count_window_from_none`
/// has the reason): 2026-12-20, about when that was fixed.
const COUNT_FIXED_MS: i64 = 1_797_724_800_000;

/// The coffee strip for an install whose count stood still: it runs in the background, is two weeks old, was never shown the strip
/// and could not reach the 40 starts. It gets the strip once without them (the user, 2026-12-19); after its answer the usual rule
/// holds, with a count that moves again. An install made after the fix is not one of these.
fn stuck_count_due(s: &crate::settings::Settings, now: i64) -> bool {
    s.donate_seen == 0 && s.run_in_background && s.first_start_ms < COUNT_FIXED_MS && now >= s.first_start_ms + 14 * DAY_MS
}

/// How long the strip stays away after an answer: longer after a coffee than after "later".
pub fn donate_answered(s: &mut crate::settings::Settings, donated: bool) {
    let now = chrono::Utc::now().timestamp_millis();
    s.donate_next_ms = now + if donated { 120 } else { 30 } * DAY_MS;
    s.donate_seen = s.donate_seen.saturating_add(1);
}

/// Counted at each start of the app that opens a window (not for test copies or a dialog-only start). The very first start of a
/// new install also asks whether folders open in rustyfiles (`ask_first_start`).
pub fn count_start(cx: &mut gpui::App) {
    if std::env::var_os("RUSTYFILES_CONFIG_DIR").is_some() {
        return;
    }
    START_COUNTED.store(true, std::sync::atomic::Ordering::Relaxed);
    let now = chrono::Utc::now().timestamp_millis();
    let first = cx.global::<crate::settings::Settings>().first_start_ms == 0;
    crate::settings::update(cx, |s| {
        if s.first_start_ms == 0 {
            s.first_start_ms = now;
        }
        s.starts = s.starts.saturating_add(1);
    });
    if first {
        FIRST_START_ASK.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The window of a start that [`count_start`] counted is about to open: its opening is not counted a second time.
static START_COUNTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether a main window that opens while none is open is one more start. Pure.
fn window_counts_as_a_start(test_copy: bool, start_just_counted: bool) -> bool {
    !test_copy && !start_just_counted
}

/// A main window opens while none was open: one more start, for a copy that waits in the notification area or started at sign-in
/// with no window. There a window opens with no new process, so `starts` stood still, and the star and coffee strips, which wait
/// for 30 and 40 starts ([`star_due`], [`donate_due`]), never came. That is nearly everyone since running in the background became
/// the default (1.2.2): the strips were seen by far fewer people from then on. A window opening beside an open one is not a start,
/// as a second tab never was.
pub fn count_window_from_none(cx: &mut gpui::App) {
    let test_copy = std::env::var_os("RUSTYFILES_CONFIG_DIR").is_some();
    if !window_counts_as_a_start(test_copy, START_COUNTED.swap(false, std::sync::atomic::Ordering::Relaxed)) {
        return;
    }
    crate::settings::update(cx, |s| s.starts = s.starts.saturating_add(1));
}

/// Whether the first start asks to take over folders: not for a portable copy (it leaves the registry alone), not when another
/// file manager already opens folders for this user (taking that over would be a surprise; Quick setup offers it instead), and not
/// for the Microsoft Store edition (there the user turns it on in Settings or Quick setup).
fn asks_at_first_start(portable: bool, other_handler: bool, packaged: bool) -> bool {
    !portable && !other_handler && !packaged
}

/// Set by the first start of a new install ([`count_start`]) and taken when its first window is up ([`ask_first_start`]).
static FIRST_START_ASK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A new install asks once, in its first window, whether folders open in rustyfiles: the default file manager (Win+E, folders on
/// the desktop, the Recycle Bin, other programs' "Show in folder"), the catch of the Explorer windows other programs open, and, as
/// a tick in the question, rustyfiles in other programs' Open / Save dialogs. "Not now" leaves all of it to Quick setup on Home
/// and to Settings. Existing installs are not asked and keep what they have.
///
/// Up to 1.3.0 both were done with no question: the default file manager at the first start (the user, 2026-12-07: "otherwise why
/// would they download it") and the dialogs in the install hook (0.3.2). They are writes to the shell's and COM's classes in the
/// user's registry, and an unsigned installer making them with nobody clicking anything is what a trojan does: the sandboxes on
/// VirusTotal matched the 1.3.0 Setup with "Registry Persistence Mechanisms in Recycle Bin" and "Bypass UAC Using DelegateExecute",
/// and Microsoft Defender's cloud named it Trojan:Win32/Malgent and removed it from people's downloads (issues 3698, 3746, 2422).
/// The same registrations after a Yes in a window are the user's choice, and an automated run never gets there.
pub fn ask_first_start(cx: &mut gpui::App) {
    if !FIRST_START_ASK.swap(false, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let portable = rf_win::portable::data_dir().is_some();
    let asks = cx.background_executor().spawn(async move {
        // let the window settle first, as the question about an interrupted copy does
        std::thread::sleep(Duration::from_millis(700));
        let classes = rf_win::default_fm::CLASSES;
        let other = rf_win::default_fm::other_folder_handler(classes).is_some_and(|o| o.program_exists);
        if !asks_at_first_start(portable, other, rf_win::package::is_packaged()) || rf_win::default_fm::is_enabled(classes) {
            return None;
        }
        Some(ticks_dialogs(rf_win::dialog_reg::is_enabled(rf_win::dialog_reg::CLASSES), crate::file_dialogs_turned_off_by_hand()))
    });
    cx.spawn(async move |cx| {
        let Some(dialogs) = asks.await else { return };
        let _ = cx.update(|cx| {
            let Some(w) = cx.active_window().or_else(|| cx.windows().first().copied()) else { return };
            let _ = w.update(cx, |_, window, cx| first_start_question(dialogs, window, cx));
        });
    })
    .detach();
}


/// The first question's text. While Smart App Control is on it ends with a line about the Open / Save dialogs: it blocks their
/// unsigned DLL inside browsers (issue 4165). The tick is left as it is; the user decides.
fn first_start_message() -> String {
    let base = crate::t!("Evet derseniz rustyfiles varsayılan dosya yöneticiniz olur: masaüstündeki klasörler, Win+E, Geri Dönüşüm Kutusu ve başka programların \"Klasörde göster\" komutu rustyfiles'ta açılır. İstediğiniz zaman Ayarlar'dan ya da Ana Sayfa'daki Hızlı kurulum'dan değiştirebilirsiniz.").to_string();
    if rf_win::smart_app_control::is_on() {
        format!("{base}\n\n{}", crate::t!("Akıllı Uygulama Denetimi açık: \"Aç / Kaydet pencerelerinde rustyfiles\" işaretliyken tarayıcılarda indirmeler engellenebilir (rustyfiles imzalanana kadar)."))
    } else {
        base
    }
}
fn first_start_question(dialogs: bool, window: &mut gpui::Window, cx: &mut gpui::App) {
    use crate::prompt::{Button, Check, Kind};
    let tick = std::rc::Rc::new(std::cell::Cell::new(dialogs));
    let picked = tick.clone();
    let yes = Button::new(crate::t!("Evet"), Kind::Primary, move |_, window, cx| {
        log::warn!("first start: the user chose rustyfiles as the file manager (Open / Save dialogs: {})", picked.get());
        crate::suggest::open_folders_in_rustyfiles(picked.get(), window, cx);
        Ok(())
    });
    let later = Button::new(crate::t!("Şimdi değil"), Kind::Normal, |_, _, _| Ok(()));
    let check = Check { label: crate::t!("Aç / Kaydet pencerelerinde rustyfiles").into(), note: "".into(), on: tick };
    crate::prompt::show_with_checks(
        crate::t!("Klasörler rustyfiles'ta açılsın mı?"),
        Some(first_start_message()),
        Vec::new(),
        vec![check],
        vec![yes, later],
        None,
        window,
        cx,
    );
}

#[cfg(test)]
mod tests {
    // This fork only announces upstream releases. None of the UI entry points may replace it.
    #[test]
    fn release_actions_show_notes_instead_of_applying_an_update() {
        let source = include_str!("installer.rs").split("#[cfg(test)]").next().unwrap();
        assert!(source.contains(".set_auto_apply_on_startup(false)"));
        assert!(!source.contains(".download_updates("));
        for (name, src) in [
            ("settings_view.rs", include_str!("settings_view.rs")),
            ("status_center.rs", include_str!("status_center.rs")),
            ("workspace.rs", include_str!("workspace.rs")),
        ] {
            assert!(!src.contains("spawn(crate::installer::restart_to_update)"), "{name} restarts without saving the session");
            assert!(!src.contains("restart_to_update_saving(cx)"), "{name}");
            assert!(src.contains("open_releases()"), "{name}");
        }
    }

    use super::{DAY_MS, RATE_LIMIT_WAIT, build_stamp, donate_answered, donate_due, is_beta, is_rate_limit, rate_limit_left, star_due, newer_than_waiting, asks_at_first_start, ticks_dialogs, window_counts_as_a_start, within};

    #[test]
    fn the_first_question_ticks_the_open_save_dialogs_unless_the_user_turned_them_off() {
        assert!(ticks_dialogs(false, false), "a first install");
        assert!(!ticks_dialogs(false, true), "someone who turned them off (issue 3007)");
        assert!(!ticks_dialogs(true, false));
        assert!(!ticks_dialogs(true, true));
    }

    /// Nothing registers rustyfiles in the shell's or COM's classes without a click: not the install hook and not the first start
    /// (issue 3698: done silently by an unsigned installer, that is what antivirus programs call a trojan).
    #[test]
    fn an_install_and_a_first_start_register_nothing_by_themselves() {
        let src = include_str!("installer.rs");
        let part = |from: &str, to: &str| {
            let a = src.find(from).unwrap_or_else(|| panic!("{from}"));
            &src[a..a + src[a..].find(to).unwrap_or_else(|| panic!("{to}"))]
        };
        let hooks = part("pub fn startup()", "fn after_install_or_update()");
        assert!(!hooks.contains("DialogReg::Enable") && !hooks.contains("default_fm::enable"), "the install hook");
        let first = part("pub fn count_start(", "fn first_start_question(");
        assert!(!first.contains("default_fm::enable") && !first.contains("set_file_dialogs") && !first.contains("DialogReg::Enable"), "the first start");
    }

    #[test]
    fn the_build_stamp_reads_year_first() {
        let when = chrono::DateTime::from_timestamp(1_793_000_000, 0).unwrap();
        assert_eq!(build_stamp(&when), "2026.10.26 07:33");
    }

    /// An install whose count of starts stood still in the background gets the coffee strip once without the 40 starts.
    #[test]
    fn an_install_with_a_stuck_count_gets_the_coffee_strip_once() {
        let fixed = super::COUNT_FIXED_MS;
        let mut s = crate::settings::Settings::default();
        s.star_asked = true;
        s.run_in_background = true;
        s.starts = 3;
        s.first_start_ms = fixed - 20 * DAY_MS;
        assert!(super::donate_due_at(&s, fixed), "two weeks old, in the background, never shown");
        assert!(!super::donate_due_at(&s, s.first_start_ms + 13 * DAY_MS), "not two weeks yet");
        // answered: the usual rule from here (40 starts, and the wait after the answer)
        s.donate_seen = 1;
        assert!(!super::donate_due_at(&s, fixed));
        s.donate_seen = 0;
        s.run_in_background = false;
        assert!(!super::donate_due_at(&s, fixed), "its count always moved");
        s.run_in_background = true;
        s.first_start_ms = fixed + DAY_MS;
        assert!(!super::donate_due_at(&s, fixed + 30 * DAY_MS), "installed after the fix: counts as everyone");
        s.first_start_ms = fixed - 20 * DAY_MS;
        s.donate_never = true;
        assert!(!super::donate_due_at(&s, fixed));
    }

    /// A window that comes up from nothing is a start for the strips' count, except the window of a start already counted and
    /// anything in a test copy.
    #[test]
    fn a_window_from_nothing_is_one_more_start() {
        assert!(window_counts_as_a_start(false, false), "the tray copy shows its window again");
        assert!(!window_counts_as_a_start(false, true), "the window of the start count_start counted");
        assert!(!window_counts_as_a_start(true, false), "a test copy counts nothing");
    }

    /// A new install asks to take over folders, unless it is a portable copy or another file manager opens them already.
    #[test]
    fn the_first_start_asks_about_folders_only_when_nothing_else_opens_them() {
        assert!(asks_at_first_start(false, false, false));
        assert!(!asks_at_first_start(true, false, false), "a portable copy leaves the registry alone");
        assert!(!asks_at_first_start(false, true, false), "another file manager is kept");
        assert!(!asks_at_first_start(false, false, true), "the Store edition: Settings or Quick setup");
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
    fn a_rate_limit_answer_starts_a_wait_and_a_network_failure_does_not() {
        assert!(is_rate_limit("http status: 403: API rate limit exceeded"));
        assert!(is_rate_limit("Rate Limit reached"));
        assert!(!is_rate_limit("connection reset by peer"));
        let at = std::time::Instant::now();
        assert_eq!(rate_limit_left(None, at), None);
        assert_eq!(rate_limit_left(Some(at), at), Some(RATE_LIMIT_WAIT));
        assert_eq!(rate_limit_left(Some(at), at + Duration::from_secs(60)), Some(RATE_LIMIT_WAIT - Duration::from_secs(60)));
        assert_eq!(rate_limit_left(Some(at), at + RATE_LIMIT_WAIT), None);
        assert_eq!(rate_limit_left(Some(at), at + RATE_LIMIT_WAIT + Duration::from_secs(60)), None);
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
    fn channels_take_only_their_own_releases_and_a_test_build_keeps_its_channel() {
        use crate::settings::UpdateChannel::{Canary, Nightly, Stable};
        // Stable: full releases only, the installed copies of today never download a test build by themselves
        assert!(Stable.accepts("1.3.0") && !Stable.accepts("1.3.0-beta.2") && !Stable.accepts("1.4.0-nightly.20261218.abc1234"));
        // Canary: the betas and the release after them, never a nightly build
        assert!(Canary.accepts("1.3.0") && Canary.accepts("1.3.0-beta.2") && !Canary.accepts("1.4.0-nightly.20261218.abc1234"));
        // Nightly: everything, and until nightly builds exist it simply finds the canary and stable ones
        assert!(Nightly.accepts("1.3.0") && Nightly.accepts("1.3.0-beta.2") && Nightly.accepts("1.4.0-nightly.20261218.abc1234"));
        // a copy that is a test build follows at least its own channel, whatever the setting says
        assert_eq!(Stable.effective("1.3.0"), Stable);
        assert_eq!(Stable.effective("1.3.0-beta.2"), Canary, "installed by hand: the next betas and then the release");
        assert_eq!(Stable.effective("1.4.0-nightly.20261218.abc1234"), Nightly);
        assert_eq!(Canary.effective("1.3.0"), Canary);
        assert_eq!(Nightly.effective("1.3.0"), Nightly);
        // the old switch migrates: false is Stable, true is Canary, and both save back as the same boolean
        let old: crate::settings::UpdateChannel = toml::Value::Boolean(true).try_into().unwrap();
        assert_eq!(old, Canary);
        let old: crate::settings::UpdateChannel = toml::Value::Boolean(false).try_into().unwrap();
        assert_eq!(old, Stable);
        assert_eq!(toml::Value::try_from(Canary).unwrap(), toml::Value::Boolean(true));
        assert_eq!(toml::Value::try_from(Stable).unwrap(), toml::Value::Boolean(false));
        assert_eq!(toml::Value::try_from(Nightly).unwrap().as_str(), Some("nightly"));
        // the default of the setting is Stable
        assert_eq!(crate::settings::Settings::default().beta_updates, Stable);
        // version order across channels: a nightly of the next version beats this version's beta and release, and a
        // channel switch never offers a downgrade because only a strictly newer version is an update
        assert!(newer_than_waiting("1.4.0-nightly.20261218.abc1234", "1.3.0"));
        assert!(newer_than_waiting("1.3.0", "1.3.0-beta.2"));
        assert!(!newer_than_waiting("1.3.0", "1.4.0-nightly.20261218.abc1234"));
    }

    #[test]
    fn coffee_strip_now_and_then() {
        let now = chrono::Utc::now().timestamp_millis();
        let mut s = crate::settings::Settings::default();
        // (a copy that does not run in the background: its count of starts always moved)
        s.run_in_background = false;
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
