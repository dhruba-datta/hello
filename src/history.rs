//! Retained dictation history: an owner-only, bounded, crash-safe store of
//! successful dictation and send results.
//!
//! History is a product record, deliberately separate from the diagnostic
//! Activity event stream. Entries hold text and bounded metadata only; audio
//! is never retained here. Every retention choice remains subject to hard
//! entry and byte caps, writes are atomic, and files are owner-only.

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, TryLockError, mpsc};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;
const MAX_ENTRIES: usize = 2_000;
const MAX_TEXT_BYTES: usize = 16 * 1024;
const MAX_LABEL_BYTES: usize = 256;
const MAX_FALLBACK_BYTES: usize = 1_024;
const MAX_TOTAL_TEXT_BYTES: usize = 4 * 1024 * 1024;
const PRUNE_INTERVAL: Duration = Duration::from_secs(60);
pub const MAX_SEARCH_RESULTS: usize = 200;

/// How long successful results remain in retained history.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryRetention {
    Off,
    Day,
    #[default]
    Week,
    Month,
    Forever,
}

impl HistoryRetention {
    pub const ALL: [Self; 5] = [Self::Off, Self::Day, Self::Week, Self::Month, Self::Forever];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Day => "24 hours",
            Self::Week => "7 days",
            Self::Month => "30 days",
            Self::Forever => "Forever",
        }
    }

    pub const fn is_off(self) -> bool {
        matches!(self, Self::Off)
    }

    const fn max_age_ms(self) -> Option<u64> {
        const HOUR_MS: u64 = 60 * 60 * 1_000;
        match self {
            Self::Off | Self::Forever => None,
            Self::Day => Some(24 * HOUR_MS),
            Self::Week => Some(7 * 24 * HOUR_MS),
            Self::Month => Some(30 * 24 * HOUR_MS),
        }
    }
}

/// Which successful output produced an entry.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryKind {
    Dictation,
    Send,
}

impl HistoryKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Dictation => "Dictation",
            Self::Send => "Send",
        }
    }
}

/// Bounded record of the post-processing that shaped the final text.
pub type HistoryProcessing = crate::events::DictationProcessing;

/// One retained successful result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct HistoryEntry {
    pub id: u64,
    pub timestamp_ms: u64,
    pub kind: HistoryKind,
    /// Corrected local transcript before mode processing.
    pub raw_text: String,
    /// Text that was actually inserted.
    pub final_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub application: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processing: Option<HistoryProcessing>,
    #[serde(default)]
    pub audio_ms: u64,
    #[serde(default)]
    pub inference_ms: u64,
    #[serde(default)]
    pub total_ms: u64,
}

impl HistoryEntry {
    fn text_bytes(&self) -> usize {
        self.raw_text.len() + self.final_text.len()
    }

    fn matches(&self, needle: &str) -> bool {
        let matches_field = |field: &str| field.to_lowercase().contains(needle);
        matches_field(&self.raw_text)
            || matches_field(&self.final_text)
            || self.application.as_deref().is_some_and(matches_field)
            || self
                .processing
                .as_ref()
                .is_some_and(|processing| matches_field(&processing.profile))
    }
}

/// A successful result awaiting a history identity.
#[derive(Clone, Debug)]
pub struct HistoryDraft {
    pub kind: HistoryKind,
    pub raw_text: String,
    pub final_text: String,
    pub application: Option<String>,
    pub processing: Option<HistoryProcessing>,
    pub audio_ms: u64,
    pub inference_ms: u64,
    pub total_ms: u64,
}

#[derive(Serialize)]
struct SavedHistory<'a> {
    version: u32,
    next_id: u64,
    entries: &'a [HistoryEntry],
}

#[derive(Deserialize)]
struct LoadedHistory {
    version: u32,
    next_id: u64,
    entries: Vec<HistoryEntry>,
}

/// Owner-only bounded history store. Entries are held oldest-first.
pub struct HistoryStore {
    path: PathBuf,
    entries: Vec<HistoryEntry>,
    next_id: u64,
    retention: HistoryRetention,
    prune_pending: bool,
    prune_error_reported: bool,
}

impl HistoryStore {
    /// Open the store, recover from unreadable content, and prune expired
    /// entries. A malformed file is preserved beside the store instead of
    /// being silently destroyed.
    pub fn open(path: PathBuf, retention: HistoryRetention, now_ms: u64) -> Self {
        let mut store = Self {
            path,
            entries: Vec::new(),
            next_id: 1,
            retention,
            prune_pending: false,
            prune_error_reported: false,
        };
        match fs::read(&store.path) {
            Ok(bytes) => match serde_json::from_slice::<LoadedHistory>(&bytes) {
                Ok(loaded) if loaded.version == VERSION => {
                    let max_entry_id = loaded.entries.iter().map(|entry| entry.id).max();
                    store.next_id = loaded
                        .next_id
                        .max(max_entry_id.map_or(1, |id| id.saturating_add(1)));
                    store.entries = loaded.entries;
                    store.entries.sort_by_key(|entry| entry.id);
                }
                Ok(loaded) => {
                    tracing::warn!(version = loaded.version, "unsupported history version");
                    store.preserve_corrupt();
                }
                Err(error) => {
                    tracing::warn!(%error, path = %store.path.display(), "history file is malformed");
                    store.preserve_corrupt();
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(%error, path = %store.path.display(), "could not read history");
                store.preserve_corrupt();
            }
        }
        store.expire(now_ms);
        store
    }

    /// Record one successful result. Returns the stable entry ID, or `None`
    /// while retention is off.
    pub fn record(&mut self, draft: HistoryDraft, now_ms: u64) -> io::Result<Option<u64>> {
        if self.retention.is_off() {
            return Ok(None);
        }
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.entries.push(HistoryEntry {
            id,
            timestamp_ms: now_ms,
            kind: draft.kind,
            raw_text: truncated(&draft.raw_text, MAX_TEXT_BYTES),
            final_text: truncated(&draft.final_text, MAX_TEXT_BYTES),
            application: draft
                .application
                .map(|application| truncated(&application, MAX_LABEL_BYTES)),
            processing: draft.processing.map(|processing| HistoryProcessing {
                profile: truncated(&processing.profile, MAX_LABEL_BYTES),
                latency_ms: processing.latency_ms,
                fallback: processing
                    .fallback
                    .map(|fallback| truncated(&fallback, MAX_FALLBACK_BYTES)),
            }),
            audio_ms: draft.audio_ms,
            inference_ms: draft.inference_ms,
            total_ms: draft.total_ms,
        });
        self.prune(now_ms);
        self.persist()?;
        Ok(Some(id))
    }

    /// Delete one entry. Returns it, so that the delete can be undone.
    pub fn delete(&mut self, id: u64) -> io::Result<Option<HistoryEntry>> {
        let Some(index) = self.entries.iter().position(|entry| entry.id == id) else {
            return Ok(None);
        };
        let entry = self.entries.remove(index);
        self.persist()?;
        Ok(Some(entry))
    }

    /// Put a deleted entry back in its place.
    pub fn restore(&mut self, entry: HistoryEntry) -> io::Result<()> {
        if self.entries.iter().any(|other| other.id == entry.id) {
            return Ok(());
        }
        let at = self.entries.partition_point(|other| other.id < entry.id);
        self.entries.insert(at, entry);
        self.persist()
    }

    /// Delete every entry.
    pub fn clear(&mut self) -> io::Result<()> {
        if self.entries.is_empty() {
            return Ok(());
        }
        self.entries.clear();
        self.persist()
    }

    /// Change retention and immediately prune to the new window. Turning
    /// history off stops recording but keeps existing entries until they are
    /// deleted explicitly.
    pub fn set_retention(&mut self, retention: HistoryRetention, now_ms: u64) -> io::Result<()> {
        if self.retention == retention {
            return Ok(());
        }
        self.retention = retention;
        if self.prune(now_ms) {
            self.persist()?;
        }
        Ok(())
    }

    /// All entries, newest first.
    pub fn entries(&self) -> impl Iterator<Item = &HistoryEntry> {
        self.entries.iter().rev()
    }

    #[cfg(test)]
    pub fn entry(&self, id: u64) -> Option<&HistoryEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Case-insensitive substring search over text, application, and
    /// processing profile. Newest first and bounded.
    /// Usage totals over every retained entry, unlike the bounded search.
    pub fn insights(&self, now_ms: u64) -> HistoryInsights {
        let cutoff = self
            .retention
            .max_age_ms()
            .map(|max_age| now_ms.saturating_sub(max_age));
        HistoryInsights::from_entries(
            self.entries()
                .filter(|entry| cutoff.is_none_or(|cutoff| entry.timestamp_ms >= cutoff)),
        )
    }

    #[cfg(test)]
    pub fn search(&self, query: &str, now_ms: u64) -> Vec<&HistoryEntry> {
        self.search_in_app(query, None, now_ms)
    }

    /// Like [`Self::search`], limited to dictations into `application` when one is given.
    pub fn search_in_app(
        &self,
        query: &str,
        application: Option<&str>,
        now_ms: u64,
    ) -> Vec<&HistoryEntry> {
        let needle = query.trim().to_lowercase();
        self.retained(now_ms)
            .filter(|entry| {
                application.is_none_or(|wanted| entry.application.as_deref() == Some(wanted))
            })
            .filter(|entry| needle.is_empty() || entry.matches(&needle))
            .take(MAX_SEARCH_RESULTS)
            .collect()
    }

    /// The apps dictated into, with how many retained entries each has, most used first.
    pub fn applications(&self, now_ms: u64) -> Vec<(String, usize)> {
        let mut counts: Vec<(String, usize)> = Vec::new();
        for application in self
            .retained(now_ms)
            .filter_map(|entry| entry.application.as_deref())
        {
            match counts.iter_mut().find(|(name, _)| name == application) {
                Some((_, count)) => *count += 1,
                None => counts.push((application.to_string(), 1)),
            }
        }
        counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        counts
    }

    fn retained(&self, now_ms: u64) -> impl Iterator<Item = &HistoryEntry> {
        let cutoff = self
            .retention
            .max_age_ms()
            .map(|max_age| now_ms.saturating_sub(max_age));
        self.entries()
            .filter(move |entry| cutoff.is_none_or(|cutoff| entry.timestamp_ms >= cutoff))
    }

    fn expire(&mut self, now_ms: u64) {
        self.prune(now_ms);
        if self.prune_pending
            && let Err(error) = self.persist()
        {
            if !self.prune_error_reported {
                tracing::warn!(%error, "could not persist pruned history; will retry");
            }
            self.prune_error_reported = true;
        }
    }

    fn prune(&mut self, now_ms: u64) -> bool {
        let mut changed = false;
        if let Some(max_age) = self.retention.max_age_ms() {
            let cutoff = now_ms.saturating_sub(max_age);
            let before = self.entries.len();
            self.entries.retain(|entry| entry.timestamp_ms >= cutoff);
            changed |= self.entries.len() != before;
        }
        if self.entries.len() > MAX_ENTRIES {
            self.entries.drain(..self.entries.len() - MAX_ENTRIES);
            changed = true;
        }
        let mut total: usize = self.entries.iter().map(HistoryEntry::text_bytes).sum();
        while total > MAX_TOTAL_TEXT_BYTES && self.entries.len() > 1 {
            total -= self.entries.remove(0).text_bytes();
            changed = true;
        }
        self.prune_pending |= changed;
        changed
    }

    fn persist(&mut self) -> io::Result<()> {
        let saved = SavedHistory {
            version: VERSION,
            next_id: self.next_id,
            entries: &self.entries,
        };
        let json = serde_json::to_vec(&saved).map_err(io::Error::other)?;
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temporary = self.path.with_extension("json.tmp");
        {
            let mut file = fs::File::create(&temporary)?;
            restrict_to_owner(&file)?;
            file.write_all(&json)?;
            file.sync_all()?;
        }
        fs::rename(&temporary, &self.path)?;
        self.prune_pending = false;
        self.prune_error_reported = false;
        Ok(())
    }

    fn preserve_corrupt(&self) {
        let backup = self.path.with_extension("json.corrupt");
        if let Err(error) = fs::rename(&self.path, &backup) {
            tracing::warn!(%error, "could not preserve the malformed history file");
        }
    }
}

/// Thread-safe shared handle over one history store.
#[derive(Clone)]
pub struct History {
    store: Arc<Mutex<HistoryStore>>,
    // Only handles own senders: dropping the last clone wakes and stops the worker.
    _shutdown: mpsc::Sender<()>,
}

impl History {
    pub fn new(store: HistoryStore) -> Self {
        Self::with_clock(store, PRUNE_INTERVAL, now_ms)
    }

    fn with_clock(
        store: HistoryStore,
        interval: Duration,
        clock: impl Fn() -> u64 + Send + 'static,
    ) -> Self {
        let store = Arc::new(Mutex::new(store));
        let (shutdown, stopped) = mpsc::channel();
        let worker_store = Arc::clone(&store);
        if let Err(error) = thread::Builder::new()
            .name("history-retention".into())
            .spawn(move || {
                while let Err(mpsc::RecvTimeoutError::Timeout) = stopped.recv_timeout(interval) {
                    let mut store = match worker_store.try_lock() {
                        Ok(store) => store,
                        Err(TryLockError::WouldBlock) => continue,
                        Err(TryLockError::Poisoned(error)) => error.into_inner(),
                    };
                    store.expire(clock());
                }
            })
        {
            tracing::warn!(%error, "could not start history retention worker");
        }
        Self {
            store,
            _shutdown: shutdown,
        }
    }

    /// Open the default store in Application Support.
    pub fn open_default(retention: HistoryRetention) -> color_eyre::Result<Self> {
        let path = crate::app_paths::support_dir()?.join("history.json");
        Ok(Self::new(HistoryStore::open(path, retention, now_ms())))
    }

    pub fn record(&self, draft: HistoryDraft) -> io::Result<Option<u64>> {
        self.locked().record(draft, now_ms())
    }

    pub fn delete(&self, id: u64) -> io::Result<Option<HistoryEntry>> {
        self.locked().delete(id)
    }

    pub fn restore(&self, entry: HistoryEntry) -> io::Result<()> {
        self.locked().restore(entry)
    }

    pub fn clear(&self) -> io::Result<()> {
        self.locked().clear()
    }

    pub fn set_retention(&self, retention: HistoryRetention) -> io::Result<()> {
        self.locked().set_retention(retention, now_ms())
    }

    pub fn insights(&self) -> HistoryInsights {
        self.locked().insights(now_ms())
    }

    /// Bounded snapshot of matching entries, newest first.
    pub fn search(&self, query: &str) -> Vec<HistoryEntry> {
        self.search_in_app(query, None)
    }

    /// Bounded snapshot of matching entries into one app (any app when `None`).
    pub fn search_in_app(&self, query: &str, application: Option<&str>) -> Vec<HistoryEntry> {
        self.locked()
            .search_in_app(query, application, now_ms())
            .into_iter()
            .cloned()
            .collect()
    }

    /// Every kept entry newer than `after_ms`, newest first.
    pub fn newer_than(&self, after_ms: u64) -> Vec<HistoryEntry> {
        self.locked()
            .retained(now_ms())
            .filter(|entry| entry.timestamp_ms > after_ms)
            .cloned()
            .collect()
    }

    pub fn applications(&self) -> Vec<(String, usize)> {
        self.locked().applications(now_ms())
    }

    fn locked(&self) -> std::sync::MutexGuard<'_, HistoryStore> {
        self.store.lock().unwrap_or_else(|error| error.into_inner())
    }
}

pub use crate::events::now_ms;

fn truncated(text: &str, max_bytes: usize) -> String {
    text[..text.floor_char_boundary(max_bytes)].to_string()
}

#[cfg(unix)]
fn restrict_to_owner(file: &fs::File) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn restrict_to_owner(_file: &fs::File) -> io::Result<()> {
    Ok(())
}

/// Usage totals over the retained history, computed locally for the History pane.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HistoryInsights {
    pub dictations: usize,
    pub words: usize,
    /// Speech time of entries that recorded it, with the words they produced.
    pub timed_words: usize,
    pub speaking_ms: u64,
    pub top_application: Option<String>,
    pub first_at_ms: Option<u64>,
    pub longest_words: usize,
    /// Dictations per app, most used first.
    pub applications: Vec<(String, usize)>,
    /// Words per local calendar day (days since the epoch), oldest first.
    pub daily_words: Vec<(i64, usize)>,
    /// Words written in Bangla script.
    pub bangla_words: usize,
    /// Dictations the local AI changed before they were pasted.
    pub polished: usize,
    /// Dictations where AI polish gave up and the spoken text was pasted.
    pub polish_fallbacks: usize,
    /// Dictations per local calendar day, oldest first.
    pub daily_dictations: Vec<(i64, usize)>,
    /// From the end of speaking to the text being ready, per dictation that recorded it.
    pub wait_ms: Vec<u64>,
    /// Words per local hour of the day, 0 = midnight to 1 am.
    pub hourly_words: [usize; 24],
    /// Words per weekday, 0 = Sunday.
    pub weekday_words: [usize; 7],
    /// Words per app, most first.
    pub application_words: Vec<(String, usize)>,
}

/// A rough kind of app, so Insights can say where dictation is used at a glance.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppKind {
    Ai,
    Chat,
    Email,
    Code,
    Writing,
    Browser,
    Other,
}

impl AppKind {
    /// Sorts an app into a kind by its name. Unknown apps are `Other`.
    pub fn of(application: &str) -> Self {
        let name = application.to_lowercase();
        let any = |words: &[&str]| words.iter().any(|word| name.contains(word));
        if any(&[
            "claude",
            "chatgpt",
            "gemini",
            "perplexity",
            "copilot",
            "grok",
            "deepseek",
        ]) {
            Self::Ai
        } else if any(&[
            "whatsapp",
            "slack",
            "messages",
            "discord",
            "telegram",
            "teams",
            "messenger",
            "signal",
            "zoom",
            "skype",
            "wechat",
            "viber",
        ]) {
            Self::Chat
        } else if any(&[
            "mail",
            "outlook",
            "spark",
            "superhuman",
            "mimestream",
            "thunderbird",
        ]) {
            Self::Email
        } else if any(&[
            "code",
            "xcode",
            "cursor",
            "terminal",
            "iterm",
            "warp",
            "zed",
            "antigravity",
            "intellij",
            "pycharm",
            "webstorm",
            "android studio",
            "sublime",
            "ghostty",
            "kitty",
            "alacritty",
            "windsurf",
        ]) {
            Self::Code
        } else if any(&[
            "notion",
            "pages",
            "word",
            "textedit",
            "notes",
            "obsidian",
            "bear",
            "craft",
            "docs",
            "ulysses",
            "drafts",
            "stickies",
            "evernote",
            "keynote",
            "numbers",
            "excel",
            "powerpoint",
            "reminders",
            "calendar",
            "freeform",
            "journal",
        ]) {
            Self::Writing
        } else if any(&[
            "safari", "chrome", "firefox", "arc", "edge", "brave", "vivaldi", "orion",
        ]) {
            Self::Browser
        } else {
            Self::Other
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ai => "AI assistants",
            Self::Chat => "Messages and chat",
            Self::Email => "Email",
            Self::Code => "Code and terminal",
            Self::Writing => "Writing and notes",
            Self::Browser => "Web browser",
            Self::Other => "Other apps",
        }
    }
}

/// Whether a word is written in Bangla script.
fn is_bangla_word(word: &str) -> bool {
    word.chars().any(|c| ('\u{0980}'..='\u{09FF}').contains(&c))
}

/// The local calendar day of a timestamp, counted in days since 1970.
pub fn local_day(timestamp_ms: u64) -> i64 {
    local_seconds(timestamp_ms).div_euclid(86_400)
}

/// The local hour of the day (0–23) of a time.
pub fn local_hour(timestamp_ms: u64) -> usize {
    (local_seconds(timestamp_ms).rem_euclid(86_400) / 3_600) as usize
}

/// Seconds since 1970 on the local clock (the time zone's offset added).
fn local_seconds(timestamp_ms: u64) -> i64 {
    let seconds = (timestamp_ms / 1_000) as libc::time_t;
    // SAFETY: localtime_r only writes into the zeroed struct we own.
    let mut fields: libc::tm = unsafe { std::mem::zeroed() };
    let offset = if unsafe { libc::localtime_r(&seconds, &mut fields) }.is_null() {
        0
    } else {
        fields.tm_gmtoff as i64
    };
    (timestamp_ms / 1_000) as i64 + offset
}

/// The calendar date (year, month 1–12, day 1–31) of a day counted since 1970.
pub fn civil_date(day: i64) -> (i64, u32, u32) {
    // Howard Hinnant's days-to-civil algorithm.
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let date = (day_of_year - (153 * month_index + 2) / 5 + 1) as u32;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, date)
}

/// The day (counted since 1970) of a calendar date.
pub fn day_of(year: i64, month: u32, date: u32) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let month = i64::from(month);
    let day_of_year =
        (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(date) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The day of the week, 0 for Sunday.
pub fn weekday(day: i64) -> u32 {
    // 1 January 1970 was a Thursday.
    (day + 4).rem_euclid(7) as u32
}

/// The number of days in a month.
pub fn days_in_month(year: i64, month: u32) -> u32 {
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    (day_of(next_year, next_month, 1) - day_of(year, month, 1)) as u32
}

/// Typical typing speed used to estimate time saved by dictating.
pub const TYPING_WORDS_PER_MINUTE: f64 = 40.0;

impl HistoryInsights {
    pub fn from_entries<'a>(entries: impl IntoIterator<Item = &'a HistoryEntry>) -> Self {
        let mut insights = Self::default();
        let mut applications: Vec<(&str, usize)> = Vec::new();
        for entry in entries {
            let words = entry.final_text.split_whitespace().count();
            insights.bangla_words += entry
                .final_text
                .split_whitespace()
                .filter(|word| is_bangla_word(word))
                .count();
            if entry.processing.as_ref().is_some_and(|processing| {
                processing.profile == "AI polish" && processing.fallback.is_none()
            }) && entry.final_text.trim() != entry.raw_text.trim()
            {
                insights.polished += 1;
            }
            if entry
                .processing
                .as_ref()
                .is_some_and(|processing| processing.fallback.is_some())
            {
                insights.polish_fallbacks += 1;
            }
            if entry.total_ms > 0 {
                insights.wait_ms.push(entry.total_ms);
            }
            insights.dictations += 1;
            insights.words += words;
            insights.longest_words = insights.longest_words.max(words);
            insights.first_at_ms = Some(
                insights
                    .first_at_ms
                    .map_or(entry.timestamp_ms, |first| first.min(entry.timestamp_ms)),
            );
            let day = local_day(entry.timestamp_ms);
            insights.hourly_words[local_hour(entry.timestamp_ms)] += words;
            insights.weekday_words[weekday(day) as usize] += words;
            match insights
                .daily_words
                .iter_mut()
                .find(|(known, _)| *known == day)
            {
                Some((_, total)) => *total += words,
                None => insights.daily_words.push((day, words)),
            }
            match insights
                .daily_dictations
                .iter_mut()
                .find(|(known, _)| *known == day)
            {
                Some((_, total)) => *total += 1,
                None => insights.daily_dictations.push((day, 1)),
            }
            if entry.audio_ms > 0 {
                insights.timed_words += words;
                insights.speaking_ms += entry.audio_ms;
            }
            if let Some(application) = entry.application.as_deref() {
                match insights
                    .application_words
                    .iter_mut()
                    .find(|(name, _)| name == application)
                {
                    Some((_, total)) => *total += words,
                    None => insights
                        .application_words
                        .push((application.to_string(), words)),
                }
                match applications
                    .iter_mut()
                    .find(|(name, _)| *name == application)
                {
                    Some((_, count)) => *count += 1,
                    None => applications.push((application, 1)),
                }
            }
        }
        // Ties go to the application seen first (newest, as history lists newest first).
        insights.top_application = applications
            .iter()
            .fold(None::<(&str, usize)>, |best, &(name, count)| match best {
                Some((_, best_count)) if best_count >= count => best,
                _ => Some((name, count)),
            })
            .map(|(name, _)| name.to_string());
        let mut ranked: Vec<(String, usize)> = applications
            .iter()
            .map(|(name, count)| (name.to_string(), *count))
            .collect();
        ranked.sort_by(|left, right| right.1.cmp(&left.1));
        insights.applications = ranked;
        insights
            .application_words
            .sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
        insights.daily_words.sort_by_key(|(day, _)| *day);
        insights.daily_dictations.sort_by_key(|(day, _)| *day);
        insights.wait_ms.sort_unstable();
        insights
    }

    pub fn dictations_on(&self, day: i64) -> usize {
        self.daily_dictations
            .iter()
            .find(|(known, _)| *known == day)
            .map_or(0, |(_, count)| *count)
    }

    /// Words dictated from `first` to `last`, both days included.
    pub fn words_between(&self, first: i64, last: i64) -> usize {
        self.daily_words
            .iter()
            .filter(|(day, _)| (first..=last).contains(day))
            .map(|(_, words)| words)
            .sum()
    }

    /// Dictations from `first` to `last`, both days included.
    pub fn dictations_between(&self, first: i64, last: i64) -> usize {
        self.daily_dictations
            .iter()
            .filter(|(day, _)| (first..=last).contains(day))
            .map(|(_, count)| count)
            .sum()
    }

    /// Days with at least one dictation from `first` to `last`.
    pub fn active_days_between(&self, first: i64, last: i64) -> usize {
        self.daily_dictations
            .iter()
            .filter(|(day, _)| (first..=last).contains(day))
            .count()
    }

    /// The typical wait from the end of speaking to the text: the median.
    pub fn median_wait_ms(&self) -> Option<u64> {
        (!self.wait_ms.is_empty()).then(|| self.wait_ms[self.wait_ms.len() / 2])
    }

    /// Time saved against typing the same words at [`TYPING_WORDS_PER_MINUTE`]: typing time
    /// less the time spent speaking and waiting for the text. None before any dictation.
    pub fn time_saved_ms(&self) -> Option<u64> {
        if self.words == 0 {
            return None;
        }
        let typing = self.words as f64 / TYPING_WORDS_PER_MINUTE * 60_000.0;
        // Dictations without a recorded length are counted at the measured speaking pace.
        let speaking = if self.timed_words > 0 {
            self.speaking_ms as f64 * self.words as f64 / self.timed_words as f64
        } else {
            self.words as f64 / 150.0 * 60_000.0
        };
        let waiting: u64 = self.wait_ms.iter().sum();
        Some((typing - speaking - waiting as f64).max(0.0) as u64)
    }

    /// Dictations per kind of app, most used first, leaving out kinds never used.
    #[cfg(test)]
    pub fn app_kinds(&self) -> Vec<(AppKind, usize)> {
        let mut kinds: Vec<(AppKind, usize)> = Vec::new();
        for (name, count) in &self.applications {
            let kind = AppKind::of(name);
            match kinds.iter_mut().find(|(known, _)| *known == kind) {
                Some((_, total)) => *total += count,
                None => kinds.push((kind, *count)),
            }
        }
        kinds.sort_by(|left, right| right.1.cmp(&left.1));
        kinds
    }

    /// The share of words in Bangla script, from 0 to 1.
    pub fn bangla_share(&self) -> f32 {
        if self.words == 0 {
            0.0
        } else {
            self.bangla_words as f32 / self.words as f32
        }
    }

    pub fn words_on(&self, day: i64) -> usize {
        self.daily_words
            .iter()
            .find(|(known, _)| *known == day)
            .map_or(0, |(_, words)| *words)
    }

    /// Days in a row with at least one dictation, ending today or yesterday.
    pub fn streak_days(&self, today: i64) -> usize {
        let mut day = if self.words_on(today) > 0
            || self.daily_words.iter().any(|(known, _)| *known == today)
        {
            today
        } else {
            today - 1
        };
        let mut streak = 0;
        while self.daily_words.iter().any(|(known, _)| *known == day) {
            streak += 1;
            day -= 1;
        }
        streak
    }

    /// The most days in a row with at least one dictation.
    pub fn longest_streak(&self) -> usize {
        let mut longest = 0;
        let mut run = 0;
        let mut previous: Option<i64> = None;
        for (day, _) in &self.daily_words {
            run = if previous == Some(day - 1) {
                run + 1
            } else {
                1
            };
            longest = longest.max(run);
            previous = Some(*day);
        }
        longest
    }

    /// Speaking speed in words per minute, when any entry recorded its duration.
    pub fn words_per_minute(&self) -> Option<f64> {
        (self.speaking_ms > 0)
            .then(|| self.timed_words as f64 / (self.speaking_ms as f64 / 60_000.0))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {

    #[test]
    fn calendar_dates_round_trip() {
        assert_eq!(civil_date(0), (1970, 1, 1));
        assert_eq!(weekday(0), 4);
        assert_eq!(civil_date(day_of(2026, 12, 21)), (2026, 12, 21));
        assert_eq!(weekday(day_of(2026, 12, 21)), 1);
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(days_in_month(2026, 12), 31);
        for day in (-800..30_000).step_by(37) {
            let (year, month, date) = civil_date(day);
            assert_eq!(day_of(year, month, date), day);
        }
    }

    use super::*;
    use std::time::UNIX_EPOCH;

    fn temp_path(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("hello-history-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        directory.join("history.json")
    }

    fn draft(text: &str) -> HistoryDraft {
        HistoryDraft {
            kind: HistoryKind::Dictation,
            raw_text: format!("raw {text}"),
            final_text: text.to_string(),
            application: Some("Xcode".into()),
            processing: Some(HistoryProcessing {
                profile: "Messages".into(),
                latency_ms: 120,
                fallback: None,
            }),
            audio_ms: 900,
            inference_ms: 80,
            total_ms: 1_100,
        }
    }

    #[test]
    fn insights_count_languages_ai_fixes_and_kinds_of_apps() {
        let entry = |text: &str, application: &str, polished: bool| HistoryEntry {
            id: 1,
            timestamp_ms: 1_000,
            kind: HistoryKind::Dictation,
            raw_text: "raw".into(),
            final_text: text.into(),
            application: Some(application.into()),
            processing: polished.then(|| HistoryProcessing {
                profile: "AI polish".into(),
                latency_ms: 400,
                fallback: None,
            }),
            audio_ms: 0,
            inference_ms: 0,
            total_ms: 0,
        };
        let entries = [
            entry("আমি ভালো আছি today", "WhatsApp", false),
            entry("ship it", "Claude", true),
            entry("fix the build", "Claude", false),
            entry("hello", "Mail", false),
        ];
        let insights = HistoryInsights::from_entries(&entries);
        assert_eq!(insights.bangla_words, 3);
        assert_eq!(insights.words, 10);
        assert!((insights.bangla_share() - 0.3).abs() < 1e-6);
        assert_eq!(insights.polished, 1);
        assert_eq!(
            insights.app_kinds(),
            [(AppKind::Ai, 2), (AppKind::Chat, 1), (AppKind::Email, 1)]
        );
        assert_eq!(AppKind::of("Visual Studio Code"), AppKind::Code);
        assert_eq!(AppKind::of("Google Chrome"), AppKind::Browser);
        assert_eq!(AppKind::of("Finder"), AppKind::Other);
        let days = HistoryInsights {
            daily_words: vec![(10, 1), (11, 4), (12, 2), (20, 3), (21, 1)],
            ..HistoryInsights::default()
        };
        assert_eq!(days.longest_streak(), 3);
    }

    #[test]
    fn filters_by_app_and_counts_apps() {
        let path = temp_path("apps");
        let mut store = HistoryStore::open(path, HistoryRetention::Week, 1_000);
        let into = |text: &str, application: Option<&str>| HistoryDraft {
            application: application.map(Into::into),
            ..draft(text)
        };
        store.record(into("one", Some("Slack")), 1_000).unwrap();
        store.record(into("two", Some("Claude")), 2_000).unwrap();
        store.record(into("three", Some("Claude")), 3_000).unwrap();
        store.record(into("four", None), 4_000).unwrap();
        let texts = |entries: Vec<&HistoryEntry>| {
            entries
                .into_iter()
                .map(|entry| entry.final_text.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            texts(store.search_in_app("", Some("Claude"), 5_000)),
            ["three", "two"]
        );
        assert_eq!(
            texts(store.search_in_app("one", Some("Claude"), 5_000)),
            [] as [&str; 0]
        );
        assert_eq!(store.search("", 5_000).len(), 4);
        assert_eq!(
            store.applications(5_000),
            [("Claude".to_string(), 2), ("Slack".to_string(), 1)]
        );
    }

    #[test]
    fn a_deleted_entry_can_be_put_back_in_its_place() {
        let mut store = HistoryStore::open(temp_path("undo"), HistoryRetention::Week, 1_000);
        let first = store.record(draft("first"), 1_000).unwrap().unwrap();
        store.record(draft("second"), 2_000).unwrap();
        let deleted = store.delete(first).unwrap().unwrap();
        assert!(store.delete(first).unwrap().is_none());
        assert_eq!(store.len(), 1);
        store.restore(deleted.clone()).unwrap();
        store.restore(deleted).unwrap();
        let texts: Vec<_> = store
            .search("", 2_500)
            .into_iter()
            .map(|entry| entry.final_text.clone())
            .collect();
        assert_eq!(texts, ["second", "first"]);
    }

    #[test]
    fn records_survive_reopen_with_monotonic_ids() {
        let path = temp_path("reopen");
        let mut store = HistoryStore::open(path.clone(), HistoryRetention::Week, 1_000);
        let first = store.record(draft("first"), 1_000).unwrap().unwrap();
        let second = store.record(draft("second"), 2_000).unwrap().unwrap();
        assert!(second > first);
        store.delete(second).unwrap();

        let mut reopened = HistoryStore::open(path, HistoryRetention::Week, 2_500);
        assert_eq!(reopened.len(), 1);
        let third = reopened.record(draft("third"), 3_000).unwrap().unwrap();
        assert!(third > second, "deleted IDs are never reused");
        let texts: Vec<_> = reopened
            .entries()
            .map(|entry| entry.final_text.as_str())
            .collect();
        assert_eq!(texts, ["third", "first"]);
    }

    #[test]
    fn retention_prunes_expired_entries_on_open_and_write() {
        let path = temp_path("retention");
        let day_ms = 24 * 60 * 60 * 1_000;
        let mut store = HistoryStore::open(path.clone(), HistoryRetention::Day, 0);
        store.record(draft("old"), 1_000).unwrap();
        store.record(draft("fresh"), day_ms).unwrap();

        // A write one day later prunes the first entry exactly at the cutoff.
        store.record(draft("newest"), day_ms + 1_001).unwrap();
        let texts: Vec<_> = store
            .entries()
            .map(|entry| entry.final_text.as_str())
            .collect();
        assert_eq!(texts, ["newest", "fresh"]);

        let reopened = HistoryStore::open(path, HistoryRetention::Day, 2 * day_ms + 500);
        let texts: Vec<_> = reopened
            .entries()
            .map(|entry| entry.final_text.as_str())
            .collect();
        assert_eq!(texts, ["newest"]);
    }

    #[test]
    fn search_hides_expired_entries_before_the_next_idle_prune() {
        let path = temp_path("search-expiry");
        let day_ms = HistoryRetention::Day.max_age_ms().unwrap();
        let mut store = HistoryStore::open(path.clone(), HistoryRetention::Day, 0);
        store.record(draft("old"), 1_000).unwrap();
        store.record(draft("fresh"), 2_000).unwrap();
        fs::File::open(&path)
            .unwrap()
            .set_modified(UNIX_EPOCH)
            .unwrap();

        assert_eq!(store.search("", day_ms + 1_000).len(), 2);
        assert!(store.search("old", day_ms + 1_001).is_empty());
        let matches = store.search("", day_ms + 1_001);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].final_text, "fresh");
        assert_eq!(
            store.len(),
            2,
            "reads filter without writing on the UI thread"
        );
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), UNIX_EPOCH);
    }

    #[test]
    fn idle_worker_expires_entries_on_disk_without_recording_or_reading() {
        use std::sync::atomic::{AtomicU64, Ordering};

        let path = temp_path("idle-expiry");
        let day_ms = HistoryRetention::Day.max_age_ms().unwrap();
        let mut store = HistoryStore::open(path.clone(), HistoryRetention::Day, 0);
        store.record(draft("old"), 1_000).unwrap();
        store.record(draft("fresh"), 2_000).unwrap();
        let clock = Arc::new(AtomicU64::new(2_000));
        let worker_clock = Arc::clone(&clock);
        let (ticks, ticked) = mpsc::channel();
        let history = History::with_clock(store, Duration::from_millis(10), move || {
            let now = worker_clock.load(Ordering::SeqCst);
            let _ = ticks.send(now);
            now
        });
        let tick = |now| {
            clock.store(now, Ordering::SeqCst);
            while ticked.recv_timeout(Duration::from_secs(2)).unwrap() != now {}
            // The clock is sampled under the lock; acquiring it waits for that prune.
            drop(history.locked());
        };
        fs::File::open(&path)
            .unwrap()
            .set_modified(UNIX_EPOCH)
            .unwrap();

        tick(day_ms + 1_000);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), UNIX_EPOCH);

        tick(day_ms + 1_001);
        let saved: LoadedHistory = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved.entries.len(), 1);
        assert_eq!(saved.entries[0].final_text, "fresh");

        tick(day_ms + 2_001);
        let saved: LoadedHistory = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(saved.entries.is_empty());
        fs::File::open(&path)
            .unwrap()
            .set_modified(UNIX_EPOCH)
            .unwrap();
        tick(2 * day_ms);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), UNIX_EPOCH);
    }

    #[test]
    fn failed_expiry_persistence_retries_without_new_removals() {
        let path = temp_path("expiry-retry");
        let day_ms = HistoryRetention::Day.max_age_ms().unwrap();
        let mut store = HistoryStore::open(path.clone(), HistoryRetention::Day, 0);
        store.record(draft("old"), 1_000).unwrap();
        let temporary = path.with_extension("json.tmp");
        fs::create_dir(&temporary).unwrap();

        store.expire(day_ms + 1_001);
        assert!(store.entries.is_empty());
        assert!(store.prune_pending);
        assert!(store.prune_error_reported);
        let saved: LoadedHistory = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved.entries.len(), 1);
        store.expire(day_ms + 1_002);
        assert!(store.prune_pending);
        assert!(store.prune_error_reported);

        fs::remove_dir(temporary).unwrap();
        store.expire(day_ms + 1_003);
        assert!(!store.prune_pending);
        assert!(!store.prune_error_reported);
        let saved: LoadedHistory = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(saved.entries.is_empty());
    }

    #[test]
    fn idle_worker_stops_when_the_last_history_handle_is_dropped() {
        let path = temp_path("worker-lifecycle");
        let store = HistoryStore::open(path, HistoryRetention::Day, 0);
        let (alive, stopped) = mpsc::channel::<()>();
        let history = History::with_clock(store, Duration::from_secs(24 * 60 * 60), move || {
            let _alive = &alive;
            0
        });
        let clone = history.clone();
        drop(history);
        assert_eq!(stopped.try_recv(), Err(mpsc::TryRecvError::Empty));

        drop(clone);
        assert_eq!(
            stopped.recv_timeout(Duration::from_secs(2)),
            Err(mpsc::RecvTimeoutError::Disconnected),
            "shutdown must wake the worker rather than wait for its timer"
        );
    }

    #[test]
    fn choosing_week_retention_from_month_keeps_entries_newer_than_a_week() {
        let day_ms = 24 * 60 * 60 * 1_000;
        let now = 30 * day_ms;
        let path = temp_path("month-to-week");
        let mut store = HistoryStore::open(path, HistoryRetention::Month, 0);
        store
            .record(draft("twenty days old"), now - 20 * day_ms)
            .unwrap();
        store
            .record(draft("two days old"), now - 2 * day_ms)
            .unwrap();

        store.set_retention(HistoryRetention::Week, now).unwrap();

        let texts: Vec<_> = store
            .entries()
            .map(|entry| entry.final_text.as_str())
            .collect();
        assert_eq!(texts, ["two days old"]);
    }

    #[test]
    fn off_records_nothing_but_preserves_existing_entries() {
        let path = temp_path("off");
        let mut store = HistoryStore::open(path.clone(), HistoryRetention::Week, 1_000);
        store.record(draft("kept"), 1_000).unwrap();
        store.set_retention(HistoryRetention::Off, 1_500).unwrap();
        fs::File::open(&path)
            .unwrap()
            .set_modified(UNIX_EPOCH)
            .unwrap();

        assert_eq!(store.record(draft("dropped"), 2_000).unwrap(), None);
        let later = HistoryRetention::Month.max_age_ms().unwrap() + 2_000;
        store.expire(later);
        assert_eq!(store.len(), 1);
        assert_eq!(store.search("kept", later).len(), 1);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), UNIX_EPOCH);
    }

    #[test]
    fn hard_caps_bound_entries_and_text_regardless_of_retention() {
        let path = temp_path("caps");
        let mut store = HistoryStore::open(path, HistoryRetention::Forever, 0);
        for index in 0..(MAX_ENTRIES + 5) {
            store
                .record(draft(&format!("entry {index}")), index as u64)
                .unwrap();
        }
        assert_eq!(store.len(), MAX_ENTRIES);

        let oversized = "x".repeat(MAX_TEXT_BYTES + 100);
        let id = store.record(draft(&oversized), 9_999_999).unwrap().unwrap();
        assert_eq!(store.entry(id).unwrap().final_text.len(), MAX_TEXT_BYTES);
    }

    #[test]
    fn total_text_bytes_evict_oldest_entries() {
        let path = temp_path("total-bytes");
        let mut store = HistoryStore::open(path, HistoryRetention::Forever, 0);
        let big = "y".repeat(MAX_TEXT_BYTES - 10);
        let per_entry = 2 * big.len() + 8;
        let fits = MAX_TOTAL_TEXT_BYTES / per_entry;
        for index in 0..(fits + 3) {
            store.record(draft(&big), index as u64).unwrap();
        }
        let total: usize = store
            .entries()
            .map(|entry| entry.raw_text.len() + entry.final_text.len())
            .sum();
        assert!(total <= MAX_TOTAL_TEXT_BYTES);
        assert!(store.len() < fits + 3);
    }

    #[test]
    fn search_is_case_insensitive_across_text_application_and_profile() {
        let path = temp_path("search");
        let mut store = HistoryStore::open(path, HistoryRetention::Week, 0);
        store.record(draft("Hello World"), 1_000).unwrap();
        store.record(draft("other text"), 2_000).unwrap();

        assert_eq!(store.search("hello world", 2_000).len(), 1);
        assert_eq!(store.search("xcode", 2_000).len(), 2);
        assert_eq!(store.search("messages", 2_000).len(), 2);
        assert_eq!(store.search("absent", 2_000).len(), 0);
        assert_eq!(
            store.search("  ", 2_000).len(),
            2,
            "blank queries list everything"
        );
    }

    #[test]
    fn clear_removes_everything_durably() {
        let path = temp_path("clear");
        let mut store = HistoryStore::open(path.clone(), HistoryRetention::Week, 0);
        store.record(draft("one"), 1_000).unwrap();
        store.record(draft("two"), 2_000).unwrap();
        store.clear().unwrap();

        assert_eq!(store.len(), 0);
        let reopened = HistoryStore::open(path, HistoryRetention::Week, 3_000);
        assert_eq!(reopened.len(), 0);
    }

    #[test]
    fn malformed_files_are_preserved_and_recovered_from() {
        let path = temp_path("malformed");
        fs::write(&path, b"{ not json").unwrap();
        let mut store = HistoryStore::open(path.clone(), HistoryRetention::Week, 0);
        assert_eq!(store.len(), 0);
        assert!(path.with_extension("json.corrupt").exists());

        store.record(draft("fresh"), 1_000).unwrap();
        let reopened = HistoryStore::open(path, HistoryRetention::Week, 2_000);
        assert_eq!(reopened.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn history_files_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let path = temp_path("permissions");
        let mut store = HistoryStore::open(path.clone(), HistoryRetention::Week, 0);
        store.record(draft("private"), 1_000).unwrap();

        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn truncation_respects_character_boundaries() {
        let text = "é".repeat(MAX_TEXT_BYTES);
        let truncated = truncated(&text, MAX_TEXT_BYTES);
        assert!(truncated.len() <= MAX_TEXT_BYTES);
        assert!(text.starts_with(&truncated));
    }

    fn insight_entry(text: &str, application: Option<&str>, audio_ms: u64) -> HistoryEntry {
        HistoryEntry {
            id: 0,
            timestamp_ms: 0,
            kind: HistoryKind::Dictation,
            raw_text: text.into(),
            final_text: text.into(),
            application: application.map(Into::into),
            processing: None,
            audio_ms,
            inference_ms: 0,
            total_ms: 0,
        }
    }

    #[test]
    fn insights_total_words_speed_and_time_saved() {
        let entries = [
            insight_entry("one two three four five six", Some("Slack"), 3_000),
            insight_entry("alpha beta gamma delta", Some("Mail"), 2_000),
            insight_entry("seven eight", Some("Slack"), 0),
        ];
        let insights = HistoryInsights::from_entries(&entries);
        assert_eq!(insights.dictations, 3);
        assert_eq!(insights.words, 12);
        assert_eq!(insights.timed_words, 10);
        assert_eq!(insights.speaking_ms, 5_000);
        assert_eq!(insights.top_application.as_deref(), Some("Slack"));
        // 10 words in 5 seconds is 120 words per minute.
        assert!((insights.words_per_minute().unwrap() - 120.0).abs() < 1e-9);
        assert_eq!(
            insights.application_words,
            vec![("Slack".to_string(), 8), ("Mail".to_string(), 4)]
        );
        assert_eq!(insights.hourly_words.iter().sum::<usize>(), 12);
        assert_eq!(insights.weekday_words.iter().sum::<usize>(), 12);
        // Typing 12 words at 40 a minute takes 18 s; speaking them at the measured pace
        // takes 6 s; no recorded wait.
        assert_eq!(insights.time_saved_ms(), Some(12_000));
    }

    #[test]
    fn insights_without_history_are_empty() {
        let insights = HistoryInsights::from_entries(&[] as &[HistoryEntry]);
        assert_eq!(insights, HistoryInsights::default());
        assert_eq!(insights.words_per_minute(), None);
        assert_eq!(insights.time_saved_ms(), None);
    }
}
