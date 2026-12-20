//! Works out where a meeting is happening: the call platform, the app or
//! browser (and browser profile and account), the call's title, link and code,
//! and the calendar event behind it. Everything is read locally.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::calendar::{self, CalendarEvent};
use crate::microphone_activity::{self, ActiveMicrophoneApplication};

pub const DETAILS_FILE: &str = "details.json";
const MAX_PARTICIPANTS: usize = 30;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct MeetingDetails {
    /// The best name for the meeting (calendar event, then call title).
    pub title: Option<String>,
    pub platform: Option<String>,
    pub app: Option<String>,
    pub bundle_id: Option<String>,
    pub browser_profile: Option<String>,
    pub account: Option<String>,
    pub window_title: Option<String>,
    pub meeting_code: Option<String>,
    pub url: Option<String>,
    pub calendar: Option<CalendarEvent>,
    /// The name used for "You" in the transcript.
    pub you: Option<String>,
    /// Other people's names seen in the call window (Google Meet), for naming speakers.
    pub participants: Vec<String>,
    pub updated_at_ms: u64,
}

impl MeetingDetails {
    /// Keeps what an earlier look found when a later one cannot see it.
    pub fn merge(&mut self, newer: MeetingDetails) {
        fn keep<T>(slot: &mut Option<T>, value: Option<T>) {
            if value.is_some() {
                *slot = value;
            }
        }
        // A real call title beats a generic one found earlier.
        if newer.title.is_some()
            && (self.title.is_none() || newer.calendar.is_some() || newer.title_is_specific())
        {
            self.title = newer.title;
        }
        keep(&mut self.platform, newer.platform);
        keep(&mut self.app, newer.app);
        keep(&mut self.bundle_id, newer.bundle_id);
        keep(&mut self.browser_profile, newer.browser_profile);
        keep(&mut self.account, newer.account);
        keep(&mut self.window_title, newer.window_title);
        keep(&mut self.meeting_code, newer.meeting_code);
        keep(&mut self.url, newer.url);
        keep(&mut self.calendar, newer.calendar);
        keep(&mut self.you, newer.you);
        for name in newer.participants {
            if self.participants.len() < MAX_PARTICIPANTS
                && !self
                    .participants
                    .iter()
                    .any(|known| known.eq_ignore_ascii_case(&name))
            {
                self.participants.push(name);
            }
        }
        self.updated_at_ms = newer.updated_at_ms.max(self.updated_at_ms);
    }

    fn title_is_specific(&self) -> bool {
        self.title.as_deref().is_some_and(|title| {
            self.platform
                .as_deref()
                .is_none_or(|platform| !title.starts_with(platform))
        })
    }

    pub fn read(directory: &Path) -> Option<Self> {
        let mut details: Self = std::fs::read(directory.join(DETAILS_FILE))
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())?;
        details.clean_names();
        Some(details)
    }

    /// Drops invisible direction marks (saved by older versions) from the names shown.
    fn clean_names(&mut self) {
        for text in [&mut self.title, &mut self.app, &mut self.window_title] {
            if let Some(value) = text.as_mut() {
                *value = without_direction_marks(value);
            }
        }
    }

    pub fn write(&self, directory: &Path) -> std::io::Result<()> {
        let temporary = directory.join("details.json.tmp");
        std::fs::write(&temporary, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(temporary, directory.join(DETAILS_FILE))
    }
}

/// Looks at the call that is using the microphone now. `app` narrows the look
/// to one call app (a canonical bundle id); `platform` is the detector's guess.
pub fn gather(app: Option<&str>, platform: Option<&str>, read_tabs: bool) -> MeetingDetails {
    let now = now_ms();
    let mut details = MeetingDetails {
        platform: platform.map(Into::into),
        you: Some(crate::app_settings::profile_name())
            .filter(|name| !name.trim().is_empty())
            .or_else(|| Some(objc2_foundation::NSFullUserName().to_string()))
            .filter(|name| !name.trim().is_empty()),
        updated_at_ms: now,
        ..MeetingDetails::default()
    };
    let call_app = microphone_activity::active_microphone_applications()
        .unwrap_or_default()
        .into_iter()
        .filter(|candidate| candidate.is_supported_meeting_app())
        .filter(|candidate| app.is_none_or(|app| candidate.canonical_bundle_id() == Some(app)))
        .min_by_key(ActiveMicrophoneApplication::detection_priority);
    if let Some(call_app) = &call_app {
        describe_app(call_app, read_tabs, &mut details);
    } else if let Some(call) = open_calls()
        .into_iter()
        .find(|call| app.is_none_or(|app| call.bundle == app))
    {
        // Joined muted in a browser: the call holds no microphone, but its window shows.
        describe_open_call(&call, read_tabs, &mut details);
    }
    if details.platform.as_deref() == Some("Google Meet")
        && let Some(bundle) = details.bundle_id.as_deref()
        && let Some((pid, _)) = main_application(bundle)
    {
        let texts = crate::accessibility::call_page_text(pid, "meet - ");
        details.participants =
            meet_participants(&texts, details.you.as_deref(), details.title.as_deref());
    }
    if crate::app_settings::meeting_calendar_enabled() {
        let hints: Vec<String> = [
            details.meeting_code.clone(),
            details.url.clone(),
            details.title.clone(),
        ]
        .into_iter()
        .flatten()
        .collect();
        details.calendar = calendar::current_event(now, &hints);
    }
    if let Some(event) = &details.calendar {
        details.title = Some(event.title.clone());
        if details.url.is_none() {
            details.url = event.url.clone();
        }
    }
    details.clean_names();
    if details.title.is_none() {
        details.title = details.platform.as_deref().map(|platform| match platform {
            "Zoom" | "Webex" | "Microsoft Teams" | "Google Meet" => format!("{platform} meeting"),
            "Slack Huddle" => platform.to_string(),
            other => format!("{other} call"),
        });
    }
    details
}

fn describe_app(
    call_app: &ActiveMicrophoneApplication,
    read_tabs: bool,
    details: &mut MeetingDetails,
) {
    let Some(bundle) = call_app.canonical_bundle_id() else {
        return;
    };
    let (pid, name) = main_application(bundle).unwrap_or((call_app.pid, call_app.name.clone()));
    details.app = Some(name.clone());
    details.bundle_id = Some(bundle.to_string());
    if call_app.is_browser() {
        let profiles = browser_profiles(bundle);
        let windows = crate::accessibility::window_labels(pid);
        let tabs = if read_tabs {
            call_tabs(bundle).unwrap_or_default()
        } else {
            Vec::new()
        };
        let window = windows
            .iter()
            .find(|window| platform_from_text(&window.title).is_some());
        if let Some((url, title)) = tabs.first() {
            details.url = Some(url.clone());
            details.platform = platform_from_text(url).or(details.platform.take());
            details.meeting_code = meeting_code(url);
            apply_call_title(details, title, &profiles, &name);
        }
        if let Some(window) = window {
            details.window_title = Some(window.title.clone());
            if details.platform.is_none() {
                details.platform = platform_from_text(&window.title);
            }
            if details.meeting_code.is_none() {
                details.meeting_code = meeting_code(&window.title);
            }
            if details.title.is_none() {
                apply_call_title(details, &window.title, &profiles, &name);
            }
        }
        let profile = window
            .and_then(|window| match_profile(&profiles, &window.title, &window.controls))
            .or_else(|| {
                windows
                    .first()
                    .and_then(|window| match_profile(&profiles, &window.title, &window.controls))
            })
            .or_else(|| (profiles.len() == 1).then(|| profiles[0].clone()))
            .or_else(|| profiles.iter().find(|profile| profile.last_used).cloned());
        if let Some(profile) = profile {
            details.account = profile.email.clone().or(profile.full_name.clone());
            details.browser_profile = Some(profile.name);
        }
    } else {
        if details.platform.is_none() {
            details.platform = platform_for_bundle(bundle).map(Into::into);
        }
        let titles = crate::accessibility::window_titles(pid);
        let window = titles
            .iter()
            .find(|title| is_call_window(bundle, title))
            .or_else(|| titles.first());
        if let Some(window) = window {
            details.window_title = Some(window.clone());
            details.meeting_code = meeting_code(window);
            apply_call_title(details, window, &[], &name);
        }
    }
}

/// Browsers and call apps whose windows can show a call.
const CALL_WINDOW_APPS: [&str; 10] = [
    "com.google.Chrome",
    "com.brave.Browser",
    "com.microsoft.edgemac",
    "company.thebrowser.Browser",
    "com.vivaldi.Vivaldi",
    "com.operasoftware.Opera",
    "com.apple.Safari",
    "us.zoom.xos",
    "com.microsoft.teams2",
    "com.tinyspeck.slackmacgap",
];

/// A call shown in a browser or call app window, found from window titles alone.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpenCall {
    pub bundle: &'static str,
    pub app: String,
    pub platform: &'static str,
    pub window_title: String,
    /// The call's name without the app, browser and recording notices.
    pub title: Option<String>,
}

/// Calls open on screen now. Only window titles are read (Accessibility), so this is
/// cheap and asks for nothing new; a browser shows its front tab's title per window.
pub fn open_calls() -> Vec<OpenCall> {
    let mut calls = Vec::new();
    for bundle in CALL_WINDOW_APPS {
        let Some((pid, app)) = main_application(bundle) else {
            continue;
        };
        for window_title in crate::accessibility::window_titles(pid) {
            let window_title = without_direction_marks(&window_title);
            if let Some(platform) = call_window_platform(bundle, &window_title) {
                calls.push(OpenCall {
                    bundle,
                    app: app.clone(),
                    platform,
                    title: call_title(&window_title, &[], &app),
                    window_title,
                });
            }
        }
    }
    calls
}

/// Whether a call found by `open_calls` is still open: Some(false) once the app has
/// quit or no window or tab shows a call; None when that can't be told.
pub fn call_still_open(bundle: &str) -> Option<bool> {
    let Some((pid, _)) = main_application(bundle) else {
        return Some(false);
    };
    if crate::accessibility::window_titles(pid)
        .iter()
        .any(|title| call_window_platform(bundle, title).is_some())
    {
        return Some(true);
    }
    if !is_browser_bundle(bundle) {
        return Some(false);
    }
    // The call may sit in a tab behind another one.
    call_tabs(bundle).map(|tabs| !tabs.is_empty())
}

fn is_browser_bundle(bundle: &str) -> bool {
    CALL_WINDOW_APPS[..7].contains(&bundle)
}

/// The call platform a window title shows, if it is a call (not a landing page or chat).
pub fn call_window_platform(bundle: &str, title: &str) -> Option<&'static str> {
    let lower = title.to_lowercase();
    if is_browser_bundle(bundle) {
        // Meet's call tabs are titled "Meet - <name or code>"; its home page is "Google Meet".
        if lower.starts_with("meet - ") || lower.starts_with("meet – ") {
            return Some("Google Meet");
        }
        if lower.contains("zoom meeting") || lower.contains("zoom webinar") {
            return Some("Zoom");
        }
        if lower.contains("microsoft teams")
            && (lower.contains("meeting") || lower.starts_with("call with"))
        {
            return Some("Microsoft Teams");
        }
        if lower.contains("huddle") && lower.contains("slack") {
            return Some("Slack Huddle");
        }
        return None;
    }
    match bundle {
        "us.zoom.xos" if lower.contains("zoom meeting") || lower.contains("zoom webinar") => {
            Some("Zoom")
        }
        "com.microsoft.teams2" if lower.contains("meeting") || lower.starts_with("call with") => {
            Some("Microsoft Teams")
        }
        "com.tinyspeck.slackmacgap" if lower.contains("huddle") => Some("Slack Huddle"),
        _ => None,
    }
}

fn describe_open_call(call: &OpenCall, read_tabs: bool, details: &mut MeetingDetails) {
    details.app = Some(call.app.clone());
    details.bundle_id = Some(call.bundle.to_string());
    details.platform = Some(call.platform.to_string());
    details.window_title = Some(call.window_title.clone());
    details.meeting_code = meeting_code(&call.window_title);
    if !is_browser_bundle(call.bundle) {
        details.title = call.title.clone();
        return;
    }
    let profiles = browser_profiles(call.bundle);
    if read_tabs && let Some((url, title)) = call_tabs(call.bundle).unwrap_or_default().first() {
        details.url = Some(url.clone());
        details.meeting_code = meeting_code(url).or(details.meeting_code.take());
        apply_call_title(details, title, &profiles, &call.app);
    }
    if details.title.is_none() {
        apply_call_title(details, &call.window_title, &profiles, &call.app);
    }
    let profile = profiles
        .iter()
        .find(|profile| title_ends_with_profile(&call.window_title, &profile.name))
        .cloned()
        .or_else(|| (profiles.len() == 1).then(|| profiles[0].clone()));
    if let Some(profile) = profile {
        details.account = profile.email.clone().or(profile.full_name.clone());
        details.browser_profile = Some(profile.name);
    } else if let Some(part) = call.window_title.rsplit(" - ").next() {
        // The browser's own profile list can't always be read; its window still names it.
        let owner = objc2_foundation::NSFullUserName().to_string();
        details.browser_profile = profile_in_title(part, &owner).map(str::to_string);
    }
}

fn title_ends_with_profile(title: &str, profile: &str) -> bool {
    let (title, profile) = (title.to_lowercase(), profile.to_lowercase());
    title.ends_with(&format!(" - {profile}")) || title.ends_with(&format!("({profile})"))
}

/// Names of the other people in a Google Meet call, picked from the text of its page:
/// the name on each video tile, and "<name> is presenting". Interface text is lower
/// case after its first word ("Meeting details"), so names are text whose every word
/// starts with a capital (or is in a script without capitals, such as Bangla).
pub fn meet_participants(
    texts: &[(String, String)],
    you: Option<&str>,
    title: Option<&str>,
) -> Vec<String> {
    const NOT_NAMES: [&str; 26] = [
        "you",
        "me",
        "meet",
        "google meet",
        "meeting",
        "chat",
        "people",
        "everyone",
        "activities",
        "info",
        "captions",
        "present",
        "presenting",
        "presentation",
        "reactions",
        "others",
        "host",
        "host controls",
        "join",
        "leave",
        "mute",
        "unmute",
        "pinned",
        "gemini",
        "google",
        "meeting details",
    ];
    let mut names: Vec<String> = Vec::new();
    for (role, text) in texts {
        let text = without_direction_marks(text);
        // Tile names are plain text; a button only names someone as "<name> is presenting".
        let candidate = match text.strip_suffix(" is presenting") {
            Some(name) => name,
            None if role == "AXStaticText" => text.split(" (").next().unwrap_or(&text),
            None => continue,
        }
        .trim();
        let words: Vec<&str> = candidate.split_whitespace().collect();
        let length = candidate.chars().count();
        let lower = candidate.to_lowercase();
        let looks_like_name = (2..=40).contains(&length)
            && (1..=4).contains(&words.len())
            && !candidate.chars().any(|character| {
                character.is_ascii_digit() || "@:/|.?!,;()[]{}#*+=<>\"".contains(character)
            })
            // "AM" next to the clock, or a tile's initials.
            && !(words.len() == 1 && candidate.chars().all(|character| character.is_uppercase()))
            && words.iter().all(|word| {
                word.chars().next().is_some_and(|first| {
                    first.is_uppercase() || (first.is_alphabetic() && !first.is_ascii())
                })
            })
            && !NOT_NAMES.contains(&lower.as_str())
            && title.is_none_or(|title| !title.eq_ignore_ascii_case(candidate))
            && you.is_none_or(|you| !you.eq_ignore_ascii_case(candidate));
        if looks_like_name
            && !names
                .iter()
                .any(|name| name.eq_ignore_ascii_case(candidate))
        {
            names.push(candidate.to_string());
        }
    }
    names
}

fn apply_call_title(
    details: &mut MeetingDetails,
    raw: &str,
    profiles: &[BrowserProfile],
    app: &str,
) {
    if let Some(title) = call_title(raw, profiles, app) {
        details.title = Some(title);
    }
}

/// Removes the invisible text-direction marks some apps put in names (WhatsApp writes
/// "\u{200e}S Mama"), so they don't end up in titles or break name comparisons.
pub fn without_direction_marks(text: &str) -> String {
    text.chars()
        .filter(|character| {
            !matches!(character, '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect::<String>()
        .trim()
        .to_string()
}

/// The meaningful part of a call window or tab title, without the browser,
/// profile, recording notices or a bare meeting code.
pub fn call_title(raw: &str, profiles: &[BrowserProfile], app: &str) -> Option<String> {
    let owner = objc2_foundation::NSFullUserName().to_string();
    call_title_for(raw, profiles, app, &owner)
}

/// The browser profile in a window title: Chrome ends its titles with the account's first
/// name and the profile, "Alex (Office)".
fn profile_in_title<'a>(part: &'a str, owner: &str) -> Option<&'a str> {
    let (name, profile) = part.strip_suffix(')')?.split_once(" (")?;
    let first = |text: &str| text.split_whitespace().next().map(str::to_lowercase);
    (first(name).is_some() && first(name) == first(owner)).then_some(profile)
}

fn call_title_for(
    raw: &str,
    profiles: &[BrowserProfile],
    app: &str,
    owner: &str,
) -> Option<String> {
    let raw = &without_direction_marks(raw);
    let app = &without_direction_marks(app);
    let noise = [
        "google chrome",
        "brave",
        "microsoft edge",
        "arc",
        "vivaldi",
        "opera",
        "safari",
        "camera and microphone recording",
        "camera recording",
        "microphone recording",
        "audio playing",
        "recording",
        "google meet",
        "meet",
        "microsoft teams",
        "teams",
        "zoom",
        "zoom meeting",
        "zoom workplace",
        "webex",
    ];
    let app = app.to_lowercase();
    let segments: Vec<String> = raw
        .split(" | ")
        .flat_map(|part| part.split(" - "))
        .flat_map(|part| part.split(" – "))
        .flat_map(|part| part.split(" — "))
        .map(|part| part.trim().to_string())
        .filter(|part| !part.is_empty())
        .collect();
    // Meet shows a call's name or, when it has none, its code: what follows the code is
    // the browser's, never the call's name.
    if segments
        .iter()
        .any(|part| part.contains('-') && meeting_code(part).as_deref() == Some(part.as_str()))
    {
        return None;
    }
    let segments: Vec<String> = segments
        .into_iter()
        .filter(|part| {
            let lower = part.to_lowercase();
            !noise.contains(&lower.as_str())
                && profile_in_title(part, owner).is_none()
                && !profiles
                    .iter()
                    .any(|profile| lower.ends_with(&format!("({})", profile.name.to_lowercase())))
                && lower != app
                && !lower.starts_with("high memory usage")
                && !profiles
                    .iter()
                    .any(|profile| profile.name.eq_ignore_ascii_case(part))
                && meeting_code(part).as_deref() != Some(part.as_str())
                && !lower
                    .chars()
                    .all(|character| character.is_ascii_digit() || character == ' ')
        })
        .collect();
    segments
        .into_iter()
        .next()
        .filter(|title| title.chars().count() >= 2)
}

fn is_call_window(bundle: &str, title: &str) -> bool {
    let lower = title.to_lowercase();
    match bundle {
        "us.zoom.xos" => lower.contains("meeting") || lower.contains("webinar"),
        "com.microsoft.teams2" | "com.microsoft.teams" => {
            lower.contains("meeting") || lower.contains("call") || lower.contains("|")
        }
        "com.tinyspeck.slackmacgap" => lower.contains("huddle"),
        _ => !lower.is_empty(),
    }
}

fn platform_for_bundle(bundle: &str) -> Option<&'static str> {
    Some(match bundle {
        "us.zoom.xos" => "Zoom",
        "com.microsoft.teams2" | "com.microsoft.teams" => "Microsoft Teams",
        "com.tinyspeck.slackmacgap" => "Slack Huddle",
        "com.apple.FaceTime" => "FaceTime",
        "net.whatsapp.WhatsApp" => "WhatsApp",
        "com.hnc.Discord" => "Discord",
        "Cisco-Systems.Spark" => "Webex",
        "com.skype.skype" => "Skype",
        "ru.keepcoder.Telegram" => "Telegram",
        "org.whispersystems.signal-desktop" => "Signal",
        _ => return None,
    })
}

/// The call platform named by a URL or title.
pub fn platform_from_text(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    let platform = if lower.contains("meet.google.com")
        || lower.contains("google meet")
        || lower.starts_with("meet - ")
        || lower.starts_with("meet – ")
    {
        "Google Meet"
    } else if lower.contains("zoom.us")
        || lower.contains("zoom meeting")
        || lower.contains("zoom webinar")
    {
        "Zoom"
    } else if lower.contains("teams.microsoft.com")
        || lower.contains("teams.live.com")
        || lower.contains("microsoft teams")
    {
        "Microsoft Teams"
    } else if lower.contains("app.slack.com/huddle") || lower.contains("huddle") {
        "Slack Huddle"
    } else if lower.contains("web.whatsapp.com") || lower.contains("whatsapp") {
        "WhatsApp"
    } else if lower.contains("discord.com") || lower.contains("discord") {
        "Discord"
    } else if lower.contains("webex.com") || lower.contains("webex") {
        "Webex"
    } else {
        return None;
    };
    Some(platform.into())
}

/// A Google Meet code (abc-defg-hij) or a Zoom meeting number.
pub fn meeting_code(text: &str) -> Option<String> {
    let meet = regex::Regex::new(r"\b([a-z]{3}-[a-z]{4}-[a-z]{3})\b").ok()?;
    if let Some(found) = meet.captures(text) {
        return Some(found[1].to_string());
    }
    let zoom = regex::Regex::new(r"zoom\.us/(?:j|wc|w|s)/(\d{9,11})").ok()?;
    zoom.captures(text).map(|found| found[1].to_string())
}

/// The browser's own app (not a helper process): its pid and name.
fn main_application(bundle: &str) -> Option<(i32, String)> {
    use objc2_app_kit::NSRunningApplication;
    use objc2_foundation::NSString;
    let applications =
        NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(bundle));
    let application = applications.iter().next()?;
    let name = application
        .localizedName()
        .map(|name| name.to_string())
        .unwrap_or_else(|| bundle.to_string());
    Some((application.processIdentifier(), name))
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BrowserProfile {
    pub name: String,
    pub email: Option<String>,
    pub full_name: Option<String>,
    pub last_used: bool,
}

fn local_state_path(bundle: &str) -> Option<PathBuf> {
    let support = dirs::data_dir()?;
    let relative = match bundle {
        "com.google.Chrome" => "Google/Chrome",
        "com.brave.Browser" => "BraveSoftware/Brave-Browser",
        "com.microsoft.edgemac" => "Microsoft Edge",
        "company.thebrowser.Browser" => "Arc/User Data",
        "com.vivaldi.Vivaldi" => "Vivaldi",
        "com.operasoftware.Opera" => "com.operasoftware.Opera",
        _ => return None,
    };
    Some(support.join(relative).join("Local State"))
}

/// The profiles of a Chromium browser, from its Local State file.
pub fn browser_profiles(bundle: &str) -> Vec<BrowserProfile> {
    let Some(data) = local_state_path(bundle).and_then(|path| std::fs::read(path).ok()) else {
        return Vec::new();
    };
    parse_profiles(&data)
}

fn parse_profiles(data: &[u8]) -> Vec<BrowserProfile> {
    let Ok(state) = serde_json::from_slice::<serde_json::Value>(data) else {
        return Vec::new();
    };
    let last_used = state["profile"]["last_used"].as_str().unwrap_or("Default");
    let Some(cache) = state["profile"]["info_cache"].as_object() else {
        return Vec::new();
    };
    let text = |value: &serde_json::Value| {
        value
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(Into::into)
    };
    cache
        .iter()
        .map(|(directory, info)| BrowserProfile {
            name: text(&info["name"]).unwrap_or_else(|| directory.clone()),
            email: text(&info["user_name"]),
            full_name: text(&info["gaia_name"]),
            last_used: directory == last_used,
        })
        .collect()
}

fn match_profile(
    profiles: &[BrowserProfile],
    title: &str,
    controls: &[String],
) -> Option<BrowserProfile> {
    profiles
        .iter()
        .find(|profile| {
            let name = profile.name.to_lowercase();
            let email = profile.email.as_deref().map(str::to_lowercase);
            let full = profile.full_name.as_deref().map(str::to_lowercase);
            title_ends_with_profile(title, &profile.name)
                || controls.iter().any(|control| {
                    let control = control.to_lowercase();
                    control == name
                        || control.starts_with(&format!("{name} "))
                        || control.contains(&format!("({name})"))
                        || email
                            .as_deref()
                            .is_some_and(|email| control.contains(email))
                        || full.as_deref().is_some_and(|full| {
                            control == full || control.starts_with(&format!("{full} "))
                        })
                })
        })
        .cloned()
}

/// Call tabs open in a browser, read through AppleScript: (url, title) pairs. None
/// when the browser could not be asked (not running, no permission, too slow).
fn call_tabs(bundle: &str) -> Option<Vec<(String, String)>> {
    main_application(bundle)?;
    let title_property = if bundle == "com.apple.Safari" {
        "name"
    } else {
        "title"
    };
    let script = format!(
        r#"tell application id "{bundle}"
  set found to ""
  repeat with w in windows
    repeat with t in tabs of w
      set u to URL of t
      if u contains "meet.google.com/" or u contains "zoom.us/" or u contains "teams.microsoft.com" or u contains "teams.live.com" or u contains "app.slack.com/huddle" or u contains "web.whatsapp.com" or u contains "discord.com/channels" or u contains "webex.com/" then
        set found to found & u & tab & ({title_property} of t) & linefeed
      end if
    end repeat
  end repeat
  return found
end tell"#
    );
    let Ok(mut child) = Command::new("/usr/bin/osascript")
        .args(["-e", &script])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return None;
    };
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() < Duration::from_secs(3) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    let mut tabs: Vec<(String, String)> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let (url, title) = line.split_once('\t')?;
            Some((url.trim().to_string(), title.trim().to_string()))
        })
        // A Meet landing page is not a call; a call URL carries its code.
        .filter(|(url, _)| !url.contains("meet.google.com/") || meeting_code(url).is_some())
        .collect();
    tabs.sort_by_key(|(url, _)| u8::from(meeting_code(url).is_none()));
    Some(tabs)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_titles_from_meet_tabs() {
        let profiles = vec![BrowserProfile {
            name: "Work".into(),
            ..BrowserProfile::default()
        }];
        assert_eq!(
            call_title(
                "Meet - Weekly sync - Camera and microphone recording - Google Chrome - Work",
                &profiles,
                "Google Chrome"
            )
            .as_deref(),
            Some("Weekly sync")
        );
        assert_eq!(
            call_title(
                "Meet - abc-defg-hij - Google Chrome",
                &profiles,
                "Google Chrome"
            ),
            None
        );
        assert_eq!(
            call_title("Q3 planning | Microsoft Teams", &[], "Microsoft Teams").as_deref(),
            Some("Q3 planning")
        );
        assert_eq!(call_title("Zoom Meeting", &[], "zoom.us"), None);
        assert_eq!(
            call_title(
                "\u{200e}S Mama - WhatsApp voice call",
                &[],
                "\u{200e}WhatsApp"
            )
            .as_deref(),
            Some("S Mama")
        );
    }

    #[test]
    fn the_browser_profile_is_never_the_call_name() {
        let title = |raw: &str| call_title_for(raw, &[], "Google Chrome", "Alex Rahman");
        // Titles seen on the owner's Mac in December 2026.
        assert_eq!(title("Meet - abc-defg-hij - Alex (Office)"), None);
        assert_eq!(title("Meet - Alex (Office)"), None);
        assert_eq!(
            title("Meet - Daily Standup - Google Chrome - Alex (Office)").as_deref(),
            Some("Daily Standup")
        );
        // Someone else's name in brackets can be a call's name.
        assert_eq!(
            title("Meet - Rina (weekly) - Google Chrome - Alex (Office)").as_deref(),
            Some("Rina (weekly)")
        );
        assert_eq!(
            profile_in_title("Alex (Office)", "Alex Rahman"),
            Some("Office")
        );
        assert!(title_ends_with_profile(
            "Meet - Sync - Google Chrome - Alex (Office)",
            "Office"
        ));
    }

    #[test]
    fn picks_participant_names_from_a_meet_page() {
        let text = |role: &str, text: &str| (role.to_string(), text.to_string());
        let texts = vec![
            text("AXStaticText", "1:20"),
            text("AXStaticText", "AM"),
            text("AXStaticText", "|"),
            text("AXStaticText", "Meetup"),
            text("AXStaticText", "David Mar (Presenting, annotating)"),
            text("AXStaticText", "David Mar"),
            text("AXStaticText", "Tanzim Shahriar"),
            text("AXStaticText", "Karim Ahmed"),
            text("AXStaticText", "Alex Rahman"),
            text("AXStaticText", "Meeting details"),
            text("AXButton", "Turn on microphone"),
            text("AXButton", "Enter Full Screen"),
            text("AXButton", "Open In New Window"),
            text("AXButton", "Rafi Ahmed is presenting"),
            text("AXStaticText", "দ্রুব দত্ত"),
            text("AXStaticText", "Your microphone is off"),
        ];
        assert_eq!(
            meet_participants(&texts, Some("Alex Rahman"), Some("Meetup")),
            [
                "David Mar",
                "Tanzim Shahriar",
                "Karim Ahmed",
                "Rafi Ahmed",
                "দ্রুব দত্ত"
            ]
        );
    }

    #[test]
    fn tells_call_windows_from_other_windows() {
        let chrome = "com.google.Chrome";
        assert_eq!(
            call_window_platform(
                chrome,
                "Meet - Meetup - Microphone recording - Google Chrome - Work"
            ),
            Some("Google Meet")
        );
        assert_eq!(
            call_window_platform(chrome, "Google Meet - Google Chrome"),
            None
        );
        assert_eq!(
            call_window_platform(chrome, "Inbox - Gmail - Google Chrome"),
            None
        );
        assert_eq!(call_window_platform(chrome, "Chat | Microsoft Teams"), None);
        assert_eq!(
            call_window_platform("us.zoom.xos", "Zoom Meeting"),
            Some("Zoom")
        );
        assert_eq!(call_window_platform("us.zoom.xos", "Zoom Workplace"), None);
        assert_eq!(
            call_title(
                "Meet - Meetup - Microphone recording - Google Chrome - Work",
                &[],
                "Google Chrome"
            )
            .as_deref(),
            Some("Meetup")
        );
    }

    #[test]
    fn finds_meeting_codes() {
        assert_eq!(
            meeting_code("https://meet.google.com/abc-defg-hij?authuser=1").as_deref(),
            Some("abc-defg-hij")
        );
        assert_eq!(
            meeting_code("https://us02web.zoom.us/j/81234567890?pwd=x").as_deref(),
            Some("81234567890")
        );
        assert_eq!(meeting_code("Weekly sync"), None);
    }

    #[test]
    fn names_platforms() {
        assert_eq!(
            platform_from_text("https://meet.google.com/abc-defg-hij").as_deref(),
            Some("Google Meet")
        );
        assert_eq!(
            platform_from_text("Meet - Weekly sync").as_deref(),
            Some("Google Meet")
        );
        assert_eq!(platform_from_text("Inbox - Gmail"), None);
    }

    #[test]
    fn reads_chromium_profiles_and_matches_the_toolbar() {
        let state = br#"{"profile":{"last_used":"Profile 1","info_cache":{
            "Default":{"name":"Personal","user_name":"me@gmail.com","gaia_name":"Alex Rahman"},
            "Profile 1":{"name":"Work","user_name":"alex@company.com","gaia_name":"Alex Rahman"}}}}"#;
        let profiles = parse_profiles(state);
        assert_eq!(profiles.len(), 2);
        let work = match_profile(&profiles, "Meet - Weekly sync", &["Work".into()]).unwrap();
        assert_eq!(work.email.as_deref(), Some("alex@company.com"));
        assert!(
            profiles
                .iter()
                .any(|profile| profile.last_used && profile.name == "Work")
        );
    }

    #[test]
    fn merge_keeps_earlier_findings() {
        let mut details = MeetingDetails {
            platform: Some("Google Meet".into()),
            title: Some("Weekly sync".into()),
            account: Some("me@gmail.com".into()),
            ..MeetingDetails::default()
        };
        details.merge(MeetingDetails {
            platform: Some("Google Meet".into()),
            title: Some("Google Meet meeting".into()),
            ..MeetingDetails::default()
        });
        assert_eq!(details.title.as_deref(), Some("Weekly sync"));
        assert_eq!(details.account.as_deref(), Some("me@gmail.com"));
    }
}
