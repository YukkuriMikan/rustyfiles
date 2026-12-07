//! The events of a published calendar for the clock's panel (`cal_view.rs`): `Settings::dock_calendar_url`, read-only, no sign-in (a
//! Discord request, 2026-12-05: "Rustyfiles calendar sync with Google calendar"). The text is fetched on a thread of its own at the
//! start and every half hour, read with `rf_core::ical`, and kept in memory; a copy of the last good text stays beside the settings
//! (`calendar.ics`) so the panel has the events from the start, before the network answers, and without one.
//!
//! The address is a secret (Google's is called so: whoever has it reads the calendar). It is never logged, and an error is logged
//! without it.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use parking_lot::RwLock;
use rf_core::ical::{self, Event, Occurrence};

/// How often the calendar is fetched again.
const EVERY: Duration = Duration::from_secs(30 * 60);
/// One request's time limit (the whole answer may take three times this, see `http_get_limited`).
const TIMEOUT_MS: u32 = 20_000;
/// The largest calendar taken: years of events of a busy calendar stay well under it.
const MAX_BYTES: usize = 8 * 1024 * 1024;

/// The address the events are of, and the events.
static STATE: RwLock<(String, Vec<Event>)> = RwLock::new((String::new(), Vec::new()));
/// Bumped at every change of the address: a fetching thread of an older address stops.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Whether an address is set (the panel has room for the events then).
pub fn has_feed() -> bool {
    !STATE.read().0.is_empty()
}

/// The events of `from..=to` (the panel's grid, or one day), at the PC's own offset from UTC.
pub fn events(from: rf_win::dock::calendar::Date, to: rf_win::dock::calendar::Date) -> Vec<Occurrence> {
    let (Some(from), Some(to)) = (naive(from), naive(to)) else { return Vec::new() };
    let offset = chrono::Local::now().offset().local_minus_utc() / 60;
    let st = STATE.read();
    if st.0.is_empty() {
        return Vec::new();
    }
    ical::occurrences(&st.1, from, to, offset)
}

fn naive(d: rf_win::dock::calendar::Date) -> Option<chrono::NaiveDate> {
    chrono::NaiveDate::from_ymd_opt(d.year, u32::from(d.month), u32::from(d.day))
}

/// The address from the settings, at the dock's start and at every reload: a new one is fetched at once (the cached copy shown
/// meanwhile if it was this address's), an empty one clears the events and stops the fetching.
pub fn sync(url: &str) {
    let url = url.trim().to_string();
    if STATE.read().0 == url {
        return;
    }
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let cached = if url.is_empty() { Vec::new() } else { read_cache(&url) };
    *STATE.write() = (url.clone(), cached);
    if url.is_empty() {
        let _ = cache_path().map(std::fs::remove_file);
        return;
    }
    let _ = std::thread::Builder::new().name("rf-calendar-feed".into()).spawn(move || {
        while GENERATION.load(Ordering::SeqCst) == generation {
            match fetch(&url) {
                Ok(text) => {
                    let events = ical::parse(&text);
                    log::info!("calendar: {} events read", events.len());
                    if GENERATION.load(Ordering::SeqCst) == generation {
                        STATE.write().1 = events;
                        write_cache(&url, &text);
                    }
                }
                // (the error says the host at most, never the address)
                Err(e) => log::warn!("calendar: the published calendar could not be fetched: {e:#}"),
            }
            // a sleep in short steps, so that a new address ends this thread soon
            for _ in 0..(EVERY.as_secs() / 5) {
                if GENERATION.load(Ordering::SeqCst) != generation {
                    return;
                }
                std::thread::sleep(Duration::from_secs(5));
            }
        }
    });
}

/// `webcal://` is the same address over https.
fn https_of(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("webcal://").map(|_| &url["webcal://".len()..]) {
        return Some(format!("https://{rest}"));
    }
    lower.starts_with("https://").then(|| url.to_string())
}

fn fetch(url: &str) -> anyhow::Result<String> {
    let Some(https) = https_of(url) else { anyhow::bail!("the address is not an https:// or webcal:// address") };
    rf_win::weather::http_get_limited(&https, TIMEOUT_MS, MAX_BYTES)
}

fn cache_path() -> Option<std::path::PathBuf> {
    crate::settings::app_dir().map(|d| d.join("calendar.ics"))
}

/// The cache is kept with a line naming a hash of its address on top, so that another address never shows the old calendar.
fn tag(url: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut h);
    format!("X-RUSTYFILES-FEED:{:016x}", h.finish())
}

fn read_cache(url: &str) -> Vec<Event> {
    let Some(text) = cache_path().and_then(|p| std::fs::read_to_string(p).ok()) else { return Vec::new() };
    match text.split_once('\n') {
        Some((first, rest)) if first.trim_end() == tag(url) => ical::parse(rest),
        _ => Vec::new(),
    }
}

fn write_cache(url: &str, text: &str) {
    if let Some(p) = cache_path() {
        let _ = std::fs::write(p, format!("{}\n{text}", tag(url)));
    }
}

#[cfg(test)]
mod tests {
    use super::https_of;

    #[test]
    fn a_webcal_address_is_fetched_over_https_and_nothing_else_is_taken() {
        assert_eq!(https_of("webcal://p01-calendars.icloud.com/x.ics").as_deref(), Some("https://p01-calendars.icloud.com/x.ics"));
        assert_eq!(https_of("WEBCAL://Host/Path.ics").as_deref(), Some("https://Host/Path.ics"), "the path keeps its case");
        assert_eq!(https_of("https://calendar.google.com/calendar/ical/a/private-b/basic.ics").as_deref(), Some("https://calendar.google.com/calendar/ical/a/private-b/basic.ics"));
        assert_eq!(https_of("http://plain.example/x.ics"), None);
        assert_eq!(https_of("file:///C:/x.ics"), None);
    }
}
