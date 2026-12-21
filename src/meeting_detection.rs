use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use serde::{Deserialize, Serialize};
use url::Url;

use crate::context::ContextSnapshot;
use crate::microphone_activity::ActiveMicrophoneApplication;

const STABLE_OBSERVATIONS: u8 = 4;
/// Observations come every 0.5 s: a call must be gone for a minute to be offered again.
const ABSENT_OBSERVATIONS_TO_RESET: u8 = 120;
/// A browser call without a name yet waits this long for one (Meet sets its tab title a
/// few seconds after joining).
const UNNAMED_OBSERVATIONS: u8 = 16;
/// Anything else the same app shows this soon after a notice is the same call: its title,
/// code and microphone use change while joining.
const SAME_CALL_OBSERVATIONS: u16 = 240;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MeetingCandidate {
    pub key: String,
    pub title: String,
    pub source: MeetingSource,
    /// The call app holding the microphone, used to stop when the call ends.
    pub app: Option<&'static str>,
    /// The browser or app whose window shows the call, when it was found by its
    /// window rather than the microphone; notes stop once that window is gone.
    #[serde(default)]
    pub window_app: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingSource {
    Manual,
    GoogleMeet,
    Zoom,
    Teams,
    SlackHuddle,
    FaceTime,
    WhatsApp,
    Discord,
    Webex,
    Skype,
    Telegram,
    Signal,
    BrowserCall,
}

impl MeetingSource {
    /// Work meeting apps, where notes may start without asking. Calls on WhatsApp,
    /// FaceTime and Discord are often personal, so those always ask.
    pub fn is_work_call(self) -> bool {
        matches!(
            self,
            Self::GoogleMeet | Self::Zoom | Self::Teams | Self::SlackHuddle | Self::Webex
        )
    }
}

impl MeetingSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Manual => "Meeting",
            Self::GoogleMeet => "Google Meet",
            Self::Zoom => "Zoom",
            Self::Teams => "Microsoft Teams",
            Self::SlackHuddle => "Slack Huddle",
            Self::FaceTime => "FaceTime",
            Self::WhatsApp => "WhatsApp",
            Self::Discord => "Discord",
            Self::Webex => "Webex",
            Self::Skype => "Skype",
            Self::Telegram => "Telegram",
            Self::Signal => "Signal",
            Self::BrowserCall => "Browser call",
        }
    }
}

#[derive(Default)]
pub struct MeetingDetector {
    pending: Option<(String, u8)>,
    offered: Option<OfferedCall>,
    absent_observations: u8,
}

/// The call the last notice was about, with every key it has been seen under.
struct OfferedCall {
    keys: Vec<String>,
    place: Option<&'static str>,
    observations: u16,
}

impl MeetingCandidate {
    /// The app the call runs in, however it was found.
    fn place(&self) -> Option<&'static str> {
        self.app.or(self.window_app)
    }
}

impl MeetingDetector {
    pub fn observe(&mut self, candidate: Option<MeetingCandidate>) -> Option<MeetingCandidate> {
        let Some(candidate) = candidate else {
            self.pending = None;
            self.absent_observations = self.absent_observations.saturating_add(1);
            if self.absent_observations >= ABSENT_OBSERVATIONS_TO_RESET {
                self.offered = None;
            }
            return None;
        };
        self.absent_observations = 0;
        if let Some(offered) = &mut self.offered {
            offered.observations = offered.observations.saturating_add(1);
            if offered.keys.contains(&candidate.key) {
                self.pending = None;
                return None;
            }
            let same_place = offered.place.is_some() && offered.place == candidate.place();
            if same_place && offered.observations < SAME_CALL_OBSERVATIONS {
                offered.keys.push(candidate.key);
                self.pending = None;
                return None;
            }
        }
        let observations = match &mut self.pending {
            Some((key, count)) if key == &candidate.key => {
                *count = count.saturating_add(1);
                *count
            }
            _ => {
                self.pending = Some((candidate.key.clone(), 1));
                1
            }
        };
        let unnamed =
            candidate.window_app.is_some() && crate::meeting::has_default_title(&candidate.title);
        let wanted = if unnamed {
            UNNAMED_OBSERVATIONS
        } else {
            STABLE_OBSERVATIONS
        };
        if observations < wanted {
            return None;
        }
        self.pending = None;
        self.offered = Some(OfferedCall {
            keys: vec![candidate.key.clone()],
            place: candidate.place(),
            observations: 0,
        });
        Some(candidate)
    }
}

pub fn candidate_from_context(context: &ContextSnapshot) -> Option<MeetingCandidate> {
    let application = context.application.as_deref()?;
    let application_lower = application.to_ascii_lowercase();
    let title = context.window_title.as_deref().unwrap_or("").trim();
    let title_lower = title.to_ascii_lowercase();

    if application_lower.contains("brave")
        && let Some(url) = &context.browser_url
        && is_google_meet_call(url)
    {
        return Some(candidate(
            MeetingSource::GoogleMeet,
            url.as_str(),
            clean_title(title, &[" - Google Meet", " | Google Meet"]),
        ));
    }
    // Other browsers expose no URL here; their tab title names the call.
    // A known URL that is not a call (a Meet landing page) settles it.
    if is_browser_name(&application_lower) && context.browser_url.is_none() {
        let meet_call = title_lower.starts_with("meet - ")
            || title_lower.starts_with("meet – ")
            || title_lower.ends_with(" - google meet")
            || title_lower.ends_with(" | google meet");
        if meet_call {
            return Some(candidate(
                MeetingSource::GoogleMeet,
                title,
                clean_title(title, &[" - Google Meet", " | Google Meet"]),
            ));
        }
        if title_lower.contains("microsoft teams") {
            return Some(candidate(MeetingSource::Teams, title, title));
        }
        if title_lower.contains("zoom") {
            return Some(candidate(MeetingSource::Zoom, title, title));
        }
        if title_lower.contains("whatsapp") {
            return Some(candidate(MeetingSource::WhatsApp, title, "WhatsApp call"));
        }
        if title_lower.contains("discord") {
            return Some(candidate(MeetingSource::Discord, title, "Discord call"));
        }
    }
    if application_lower.contains("zoom")
        && (title_lower.contains("meeting") || title_lower.contains("webinar"))
    {
        return Some(candidate(MeetingSource::Zoom, title, title));
    }
    if application_lower.contains("teams")
        && (title_lower.contains("meeting") || title_lower.contains("call"))
    {
        return Some(candidate(MeetingSource::Teams, title, title));
    }
    if application_lower == "slack" && title_lower.contains("huddle") {
        return Some(candidate(MeetingSource::SlackHuddle, title, title));
    }
    if application_lower == "facetime" && !title.is_empty() && title_lower != "facetime" {
        return Some(candidate(MeetingSource::FaceTime, title, title));
    }
    None
}

pub fn candidate_from_microphone(
    application: &ActiveMicrophoneApplication,
    context: &ContextSnapshot,
) -> Option<MeetingCandidate> {
    let canonical_bundle = application.canonical_bundle_id()?;
    candidate_for_app(application, canonical_bundle, context).map(|mut candidate| {
        candidate.app = Some(canonical_bundle);
        candidate
    })
}

fn candidate_for_app(
    application: &ActiveMicrophoneApplication,
    canonical_bundle: &'static str,
    context: &ContextSnapshot,
) -> Option<MeetingCandidate> {
    if application.is_browser() {
        if context
            .application
            .as_deref()
            .is_some_and(|foreground| foreground.contains(&application.name))
            && let Some(candidate) = candidate_from_context(context)
        {
            return Some(candidate);
        }
        return Some(candidate(
            MeetingSource::BrowserCall,
            canonical_bundle,
            "Browser call",
        ));
    }
    let (source, title) = match canonical_bundle {
        "us.zoom.xos" => (MeetingSource::Zoom, "Zoom meeting"),
        "com.microsoft.teams2" => (MeetingSource::Teams, "Microsoft Teams meeting"),
        "com.tinyspeck.slackmacgap" => (MeetingSource::SlackHuddle, "Slack huddle"),
        "com.apple.FaceTime" => (MeetingSource::FaceTime, "FaceTime call"),
        "com.microsoft.teams" => (MeetingSource::Teams, "Microsoft Teams meeting"),
        "net.whatsapp.WhatsApp" => (MeetingSource::WhatsApp, "WhatsApp call"),
        "com.hnc.Discord" => (MeetingSource::Discord, "Discord call"),
        "Cisco-Systems.Spark" => (MeetingSource::Webex, "Webex meeting"),
        "com.skype.skype" => (MeetingSource::Skype, "Skype call"),
        "ru.keepcoder.Telegram" => (MeetingSource::Telegram, "Telegram call"),
        "org.whispersystems.signal-desktop" => (MeetingSource::Signal, "Signal call"),
        _ => return None,
    };
    Some(candidate(source, canonical_bundle, title))
}

/// A call found by its window (a muted Meet tab holds no microphone).
pub fn candidate_from_open_call(call: &crate::meeting_context::OpenCall) -> MeetingCandidate {
    let source = match call.platform {
        "Google Meet" => MeetingSource::GoogleMeet,
        "Zoom" => MeetingSource::Zoom,
        "Microsoft Teams" => MeetingSource::Teams,
        "Slack Huddle" => MeetingSource::SlackHuddle,
        _ => MeetingSource::BrowserCall,
    };
    let identity = crate::meeting_context::meeting_code(&call.window_title)
        .or_else(|| call.title.clone())
        .unwrap_or_default();
    let title = call
        .title
        .clone()
        .unwrap_or_else(|| format!("{} meeting", source.label()));
    let mut candidate = candidate(source, &format!("{}:{identity}", call.bundle), &title);
    candidate.window_app = Some(call.bundle);
    candidate
}

fn candidate(source: MeetingSource, identity: &str, title: &str) -> MeetingCandidate {
    MeetingCandidate {
        app: None,
        window_app: None,
        key: opaque_key(source, identity),
        title: if title.is_empty() {
            source.label().into()
        } else {
            title.into()
        },
        source,
    }
}

fn opaque_key(source: MeetingSource, identity: &str) -> String {
    let mut hasher = DefaultHasher::new();
    source.hash(&mut hasher);
    identity.hash(&mut hasher);
    format!("meeting-{:016x}", hasher.finish())
}

fn is_browser_name(application: &str) -> bool {
    [
        "chrome", "safari", "arc", "brave", "edge", "firefox", "opera", "vivaldi",
    ]
    .iter()
    .any(|name| application.contains(name))
}

fn is_google_meet_call(url: &Url) -> bool {
    if url.host_str() != Some("meet.google.com") {
        return false;
    }
    let path = url.path().trim_matches('/');
    !path.is_empty() && path != "landing" && path != "new"
}

fn clean_title<'a>(title: &'a str, suffixes: &[&str]) -> &'a str {
    suffixes
        .iter()
        .find_map(|suffix| title.strip_suffix(suffix))
        .unwrap_or(title)
        .trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(application: &str, url: Option<&str>, title: &str) -> ContextSnapshot {
        ContextSnapshot {
            application: Some(application.into()),
            browser_url: url.map(|url| Url::parse(url).unwrap()),
            window_title: Some(title.into()),
            input_revision: None,
        }
    }

    #[test]
    fn recognizes_calls_without_treating_landing_pages_as_meetings() {
        assert!(
            candidate_from_context(&context(
                "Brave Browser",
                Some("https://meet.google.com/abc-defg-hij"),
                "Design sync - Google Meet"
            ))
            .is_some()
        );
        assert!(
            candidate_from_context(&context(
                "Brave Browser",
                Some("https://meet.google.com/landing"),
                "Google Meet"
            ))
            .is_none()
        );
        assert!(candidate_from_context(&context("zoom.us", None, "Zoom Workplace")).is_none());
        assert!(candidate_from_context(&context("zoom.us", None, "Zoom Meeting")).is_some());
    }

    #[test]
    fn names_a_muted_meet_call_after_its_window() {
        let window_title = "Meet - Meetup - Microphone recording - Google Chrome - Work";
        let call = crate::meeting_context::OpenCall {
            bundle: "com.google.Chrome",
            app: "Google Chrome".into(),
            platform: "Google Meet",
            window_title: window_title.into(),
            title: crate::meeting_context::call_title(window_title, &[], "Google Chrome"),
        };
        let candidate = candidate_from_open_call(&call);
        assert_eq!(candidate.title, "Meetup");
        assert_eq!(candidate.source, MeetingSource::GoogleMeet);
        assert_eq!(candidate.window_app, Some("com.google.Chrome"));
        assert!(!crate::meeting::has_default_title(&candidate.title));
        // A call known only by its code gets a plain name, which the summary may replace.
        let coded = crate::meeting_context::OpenCall {
            window_title: "Meet - abc-defg-hij - Google Chrome".into(),
            title: None,
            ..call
        };
        assert!(crate::meeting::has_default_title(
            &candidate_from_open_call(&coded).title
        ));
    }

    #[test]
    fn a_call_whose_title_changes_is_offered_once() {
        let call = |key: &str, title: &str, by_microphone: bool| MeetingCandidate {
            key: key.into(),
            title: title.into(),
            source: MeetingSource::GoogleMeet,
            app: by_microphone.then_some("com.google.Chrome"),
            window_app: (!by_microphone).then_some("com.google.Chrome"),
        };
        let mut detector = MeetingDetector::default();
        // Joining: only a code at first, so Hello waits for the name.
        for _ in 0..8 {
            assert!(
                detector
                    .observe(Some(call("code", "Google Meet meeting", false)))
                    .is_none()
            );
        }
        let mut offers = Vec::new();
        for (key, title, by_microphone) in [
            ("name", "Daily Standup", false),
            ("microphone", "Daily Standup", true),
            ("code", "Google Meet meeting", false),
            ("name", "Daily Standup", false),
        ] {
            for _ in 0..20 {
                offers.extend(detector.observe(Some(call(key, title, by_microphone))));
            }
        }
        // Still the same call long after.
        for _ in 0..SAME_CALL_OBSERVATIONS {
            offers.extend(detector.observe(Some(call("name", "Daily Standup", false))));
        }
        offers.extend(detector.observe(Some(call("microphone", "Daily Standup", true))));
        let titles: Vec<&str> = offers.iter().map(|offer| offer.title.as_str()).collect();
        assert_eq!(titles, ["Daily Standup"]);
        // The next call in the same tab, later on, is offered.
        for _ in 0..STABLE_OBSERVATIONS {
            offers.extend(detector.observe(Some(call("next", "Design review", false))));
        }
        assert_eq!(offers.len(), 2);
    }

    #[test]
    fn a_call_that_never_gets_a_name_is_still_offered() {
        let mut detector = MeetingDetector::default();
        let candidate = MeetingCandidate {
            key: "code".into(),
            title: "Google Meet meeting".into(),
            source: MeetingSource::GoogleMeet,
            app: None,
            window_app: Some("com.google.Chrome"),
        };
        let offers = (0..UNNAMED_OBSERVATIONS)
            .filter_map(|_| detector.observe(Some(candidate.clone())))
            .count();
        assert_eq!(offers, 1);
    }

    #[test]
    fn requires_stability_and_offers_once_per_session() {
        let candidate = candidate_from_context(&context(
            "Brave Browser",
            Some("https://meet.google.com/abc-defg-hij"),
            "Design sync - Google Meet",
        ));
        let mut detector = MeetingDetector::default();
        assert!(detector.observe(candidate.clone()).is_none());
        assert!(detector.observe(candidate.clone()).is_none());
        assert!(detector.observe(candidate.clone()).is_none());
        assert!(detector.observe(candidate.clone()).is_some());
        assert!(detector.observe(candidate.clone()).is_none());
        for _ in 0..ABSENT_OBSERVATIONS_TO_RESET {
            assert!(detector.observe(None).is_none());
        }
        assert!(detector.observe(candidate.clone()).is_none());
        assert!(detector.observe(candidate.clone()).is_none());
        assert!(detector.observe(candidate.clone()).is_none());
        assert!(detector.observe(candidate).is_some());
    }
}
