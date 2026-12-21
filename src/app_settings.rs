use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU64, Ordering};
use std::sync::{OnceLock, RwLock};

use color_eyre::eyre::{Result, eyre};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use serde::{Deserialize, Serialize};

use crate::transcription_models::{TranscriptionModelId, TranscriptionSelection};

pub use crate::smart_editing::{BanglaDigits, SmartEditing};

static RECORDING_AUDIO_BEHAVIOR: AtomicU8 = AtomicU8::new(0);
static INDICATOR_STYLE: AtomicU8 = AtomicU8::new(0);
static COLOR_THEME: AtomicU8 = AtomicU8::new(0);
// 0 = the style's natural place, 1 = top, 2 = bottom.
static INDICATOR_POSITION: AtomicU8 = AtomicU8::new(0);
static INDICATOR_ALIGNMENT: AtomicU8 = AtomicU8::new(1);
static SMART_EDITING: AtomicU16 = AtomicU16::new(smart_editing_bits(SmartEditing {
    remove_fillers: true,
    scratch_that: true,
    spoken_line_breaks: true,
    numbered_lists: true,
    end_with_period: true,
    bangla_punctuation: true,
    bangla_digits: BanglaDigits::Keep,
    press_enter: true,
}));
static DOUBLE_TAP_LOCK: AtomicBool = AtomicBool::new(true);
static DOUBLE_TAP_ONLY: AtomicBool = AtomicBool::new(false);
static MICROPHONE_POLICY: AtomicU8 = AtomicU8::new(0);
static CUSTOM_TRANSFORMATIONS_ENABLED: AtomicBool = AtomicBool::new(false);
static HOTKEYS: OnceLock<RwLock<RuntimeHotkeys>> = OnceLock::new();
static PASTE_KEY_CODE: OnceLock<u16> = OnceLock::new();
static HOTKEY_CAPTURE_ACTIVE: AtomicBool = AtomicBool::new(false);
static SETTINGS_TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);
static TRANSCRIPTION_SELECTION: OnceLock<RwLock<RuntimeTranscriptionSelection>> = OnceLock::new();
static MICROPHONE_SELECTION: OnceLock<RwLock<RuntimeMicrophoneSelection>> = OnceLock::new();
static MEETING_DETECTION: AtomicBool = AtomicBool::new(true);
static ICONS_HIDDEN: AtomicBool = AtomicBool::new(false);
static MEETING_AUDIO_RETENTION: AtomicU8 = AtomicU8::new(0);

#[derive(Default)]
struct RuntimeTranscriptionSelection {
    revision: u64,
    selection: TranscriptionSelection,
    second_language: Option<SecondLanguage>,
}

/// How long Notetaker keeps a meeting's audio after its transcript is ready.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingAudioRetention {
    #[default]
    Week,
    Month,
    Forever,
    /// Remove the audio once the final transcript is written.
    None,
}

impl MeetingAudioRetention {
    pub const ALL: [Self; 4] = [Self::Week, Self::Month, Self::Forever, Self::None];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Week => "7 days",
            Self::Month => "30 days",
            Self::Forever => "Forever",
            Self::None => "Don't keep",
        }
    }

    /// Age after which audio is removed; `None` keeps it forever.
    pub const fn max_age_ms(self) -> Option<u64> {
        match self {
            Self::Week => Some(7 * 24 * 60 * 60 * 1_000),
            Self::Month => Some(30 * 24 * 60 * 60 * 1_000),
            Self::Forever => None,
            Self::None => Some(0),
        }
    }

    const fn encoded(self) -> u8 {
        match self {
            Self::Week => 0,
            Self::Month => 1,
            Self::Forever => 2,
            Self::None => 3,
        }
    }

    const fn decode(value: u8) -> Self {
        match value {
            1 => Self::Month,
            2 => Self::Forever,
            3 => Self::None,
            _ => Self::Week,
        }
    }
}

/// Meeting Notetaker preferences.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct NotetakerSettings {
    /// Offer to take notes when a call app starts using the microphone.
    pub detect_meetings: bool,
    pub audio_retention: MeetingAudioRetention,
    /// Match meetings to calendar events for their title and attendees.
    pub use_calendar: bool,
    /// Name speakers whose voices were labelled in earlier meetings.
    pub recognize_voices: bool,
    /// Start notes without asking for work calls (Google Meet, Zoom, Teams, Slack
    /// huddles). Personal calls (WhatsApp, FaceTime, Discord) still ask.
    #[serde(default)]
    pub start_automatically: bool,
}

impl Default for NotetakerSettings {
    fn default() -> Self {
        Self {
            detect_meetings: true,
            audio_retention: MeetingAudioRetention::Week,
            use_calendar: false,
            recognize_voices: true,
            start_automatically: false,
        }
    }
}

static MEETING_CALENDAR: AtomicBool = AtomicBool::new(false);
static MEETING_VOICES: AtomicBool = AtomicBool::new(true);
static MEETING_AUTO_START: AtomicBool = AtomicBool::new(false);

pub fn meeting_auto_start_enabled() -> bool {
    MEETING_AUTO_START.load(Ordering::Relaxed)
}
static PROFILE_NAME: RwLock<String> = RwLock::new(String::new());

pub fn meeting_calendar_enabled() -> bool {
    MEETING_CALENDAR.load(Ordering::Relaxed)
}

pub fn meeting_voice_recognition_enabled() -> bool {
    MEETING_VOICES.load(Ordering::Relaxed)
}

/// The name on the Profile page, used for "You" in meeting notes.
pub fn profile_name() -> String {
    PROFILE_NAME
        .read()
        .map(|name| name.clone())
        .unwrap_or_default()
}

pub fn meeting_detection_enabled() -> bool {
    MEETING_DETECTION.load(Ordering::Relaxed)
}

pub fn meeting_audio_retention() -> MeetingAudioRetention {
    MeetingAudioRetention::decode(MEETING_AUDIO_RETENTION.load(Ordering::Relaxed))
}

/// How dictation picks between the main language and the second language.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LanguageRouting {
    /// A small detector listens to each recording and picks the model.
    #[default]
    Auto,
    /// Always use the main language.
    Main,
    /// Always use the second language.
    Second,
}

impl LanguageRouting {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Main, Self::Second];
}

/// A second dictation language with its own model, used alongside the main
/// transcription selection.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct MultilingualSettings {
    pub enabled: bool,
    pub routing: LanguageRouting,
    pub second: TranscriptionSelection,
    /// Save bilingual dictations on this Mac to tune language routing.
    #[serde(default)]
    pub collect_samples: bool,
    /// Paste Bangla dictation in English letters, as typed in chat ("ami valo achi").
    #[serde(default)]
    pub banglish: bool,
}

static LANGUAGE_SAMPLES: AtomicBool = AtomicBool::new(false);
static BANGLISH: AtomicBool = AtomicBool::new(false);

/// Whether Bangla dictation is pasted as Banglish.
pub fn banglish_enabled() -> bool {
    BANGLISH.load(Ordering::Relaxed)
}

pub fn language_samples_enabled() -> bool {
    LANGUAGE_SAMPLES.load(Ordering::Relaxed)
}

impl Default for MultilingualSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            routing: LanguageRouting::Auto,
            second: TranscriptionSelection {
                model: TranscriptionModelId::WhisperLargeV3TurboBengali,
                language: "bn".into(),
                recognition_hints: String::new(),
            },
            collect_samples: false,
            banglish: false,
        }
    }
}

/// The active second language as the dictation worker sees it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SecondLanguage {
    pub routing: LanguageRouting,
    pub selection: TranscriptionSelection,
}

#[derive(Default)]
struct RuntimeMicrophoneSelection {
    revision: u64,
    device: Option<String>,
}

pub const SHIFT_KEY_MASK: u64 = 1 << 17;
pub const CONTROL_KEY_MASK: u64 = 1 << 18;
pub const OPTION_KEY_MASK: u64 = 1 << 19;
pub const COMMAND_KEY_MASK: u64 = 1 << 20;
pub const FUNCTION_KEY_MASK: u64 = 1 << 23;
pub const HOTKEY_MODIFIERS_MASK: u64 =
    SHIFT_KEY_MASK | CONTROL_KEY_MASK | OPTION_KEY_MASK | COMMAND_KEY_MASK | FUNCTION_KEY_MASK;
pub const LEFT_CONTROL_MASK: u64 = 0x0000_0001;
pub const LEFT_SHIFT_MASK: u64 = 0x0000_0002;
pub const RIGHT_SHIFT_MASK: u64 = 0x0000_0004;
pub const LEFT_COMMAND_MASK: u64 = 0x0000_0008;
pub const RIGHT_COMMAND_MASK: u64 = 0x0000_0010;
pub const LEFT_OPTION_MASK: u64 = 0x0000_0020;
pub const RIGHT_OPTION_MASK: u64 = 0x0000_0040;
pub const RIGHT_CONTROL_MASK: u64 = 0x0000_2000;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModifierSide {
    Left,
    Right,
    #[default]
    Either,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct HotkeyModifiers {
    #[serde(deserialize_with = "deserialize_modifier_side")]
    pub control: Option<ModifierSide>,
    #[serde(deserialize_with = "deserialize_modifier_side")]
    pub option: Option<ModifierSide>,
    #[serde(deserialize_with = "deserialize_modifier_side")]
    pub shift: Option<ModifierSide>,
    #[serde(deserialize_with = "deserialize_modifier_side")]
    pub command: Option<ModifierSide>,
    pub function: bool,
}

fn deserialize_modifier_side<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<ModifierSide>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error;
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    match value {
        None | Some(serde_json::Value::Bool(false)) => Ok(None),
        Some(serde_json::Value::Bool(true)) => Ok(Some(ModifierSide::Either)),
        Some(serde_json::Value::String(value)) => {
            serde_json::from_value(serde_json::Value::String(value))
                .map(Some)
                .map_err(D::Error::custom)
        }
        Some(_) => Err(D::Error::custom(
            "modifier side must be left, right, either, or null",
        )),
    }
}

impl HotkeyModifiers {
    pub const fn option() -> Self {
        Self {
            option: Some(ModifierSide::Either),
            control: None,
            shift: None,
            command: None,
            function: false,
        }
    }

    pub const fn is_empty(self) -> bool {
        self.control.is_none()
            && self.option.is_none()
            && self.shift.is_none()
            && self.command.is_none()
            && !self.function
    }

    pub const fn count(self) -> u8 {
        self.control.is_some() as u8
            + self.option.is_some() as u8
            + self.shift.is_some() as u8
            + self.command.is_some() as u8
            + self.function as u8
    }

    pub const fn without_side_constraints(self) -> Self {
        Self {
            control: either_side(self.control),
            option: either_side(self.option),
            shift: either_side(self.shift),
            command: either_side(self.command),
            function: self.function,
        }
    }

    fn contains(self, required: Self) -> bool {
        modifier_contains(self.control, required.control)
            && modifier_contains(self.option, required.option)
            && modifier_contains(self.shift, required.shift)
            && modifier_contains(self.command, required.command)
            && (!required.function || self.function)
    }

    fn keycaps(self) -> impl Iterator<Item = &'static str> {
        [
            (self.function, "fn"),
            (self.control.is_some(), side_keycap(self.control, "⌃")),
            (self.option.is_some(), side_keycap(self.option, "⌥")),
            (self.shift.is_some(), side_keycap(self.shift, "⇧")),
            (self.command.is_some(), side_keycap(self.command, "⌘")),
        ]
        .into_iter()
        .filter_map(|(enabled, label)| enabled.then_some(label))
    }
}

const fn either_side(side: Option<ModifierSide>) -> Option<ModifierSide> {
    match side {
        Some(_) => Some(ModifierSide::Either),
        None => None,
    }
}

fn modifier_contains(candidate: Option<ModifierSide>, required: Option<ModifierSide>) -> bool {
    match (candidate, required) {
        (_, None) => true,
        (Some(ModifierSide::Either), Some(_)) | (Some(_), Some(ModifierSide::Either)) => true,
        (Some(candidate), Some(required)) => candidate == required,
        (None, Some(_)) => false,
    }
}

fn side_keycap(side: Option<ModifierSide>, symbol: &'static str) -> &'static str {
    match (side, symbol) {
        (Some(ModifierSide::Left), "⌃") => "L⌃",
        (Some(ModifierSide::Right), "⌃") => "R⌃",
        (Some(ModifierSide::Left), "⌥") => "L⌥",
        (Some(ModifierSide::Right), "⌥") => "R⌥",
        (Some(ModifierSide::Left), "⇧") => "L⇧",
        (Some(ModifierSide::Right), "⇧") => "R⇧",
        (Some(ModifierSide::Left), "⌘") => "L⌘",
        (Some(ModifierSide::Right), "⌘") => "R⌘",
        _ => symbol,
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct HotkeyKey {
    pub code: u16,
    pub label: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct HotkeyBinding {
    pub modifiers: HotkeyModifiers,
    pub key: Option<HotkeyKey>,
}

impl Default for HotkeyBinding {
    fn default() -> Self {
        Self {
            modifiers: HotkeyModifiers::option(),
            key: None,
        }
    }
}

impl HotkeyBinding {
    pub fn paste_last_default() -> Self {
        Self {
            modifiers: HotkeyModifiers {
                option: Some(ModifierSide::Either),
                shift: Some(ModifierSide::Either),
                ..Default::default()
            },
            key: Some(HotkeyKey {
                code: paste_key_code(),
                label: "V".into(),
            }),
        }
    }

    /// ⌥M starts meeting notes, or stops and saves them.
    pub fn meeting_notes_default() -> Self {
        Self {
            modifiers: HotkeyModifiers {
                option: Some(ModifierSide::Either),
                ..Default::default()
            },
            key: Some(HotkeyKey {
                code: meeting_key_code(),
                label: "M".into(),
            }),
        }
    }

    pub fn paste_meeting_default() -> Self {
        Self {
            modifiers: HotkeyModifiers {
                option: Some(ModifierSide::Either),
                control: Some(ModifierSide::Either),
                ..Default::default()
            },
            key: Some(HotkeyKey {
                code: paste_key_code(),
                label: "V".into(),
            }),
        }
    }
}

/// The key that types "m" on the current keyboard layout.
fn meeting_key_code() -> u16 {
    static CODE: OnceLock<u16> = OnceLock::new();
    *CODE.get_or_init(|| crate::keyboard::key_code_for('m').unwrap_or(46))
}

fn paste_key_code() -> u16 {
    *PASTE_KEY_CODE.get_or_init(|| crate::keyboard::key_code_for('v').unwrap_or(9))
}

impl HotkeyBinding {
    pub fn keycaps(&self) -> Vec<String> {
        self.modifiers
            .keycaps()
            .map(str::to_string)
            .chain(self.key.iter().map(|key| key.label.clone()))
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.modifiers.is_empty() && self.key.is_none()
    }

    pub fn runtime(&self) -> RuntimeHotkey {
        RuntimeHotkey {
            modifiers: self.modifiers,
            key_code: self.key.as_ref().map(|key| key.code),
        }
    }

    pub fn overlaps(&self, other: &Self) -> bool {
        self.key.as_ref().map(|key| key.code) == other.key.as_ref().map(|key| key.code)
            && modifiers_overlap(self.modifiers, other.modifiers)
    }
}

fn modifiers_overlap(left: HotkeyModifiers, right: HotkeyModifiers) -> bool {
    modifier_overlap(left.control, right.control)
        && modifier_overlap(left.option, right.option)
        && modifier_overlap(left.shift, right.shift)
        && modifier_overlap(left.command, right.command)
        && left.function == right.function
}

fn modifier_overlap(left: Option<ModifierSide>, right: Option<ModifierSide>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(ModifierSide::Either), Some(_)) | (Some(_), Some(ModifierSide::Either)) => true,
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RuntimeHotkey {
    pub modifiers: HotkeyModifiers,
    pub key_code: Option<u16>,
}

impl RuntimeHotkey {
    pub fn is_empty(self) -> bool {
        self.modifiers.is_empty() && self.key_code.is_none()
    }

    pub fn exact_modifiers(self, flags: u64) -> bool {
        modifiers_from_flags(flags).matches_exactly(self.modifiers)
            && self.required_modifiers_down(flags)
    }

    pub fn required_modifiers_down(self, flags: u64) -> bool {
        modifiers_from_flags(flags).contains(self.modifiers)
            // `Either` also represents side-less input and both sides held. Only the
            // original device flags distinguish those cases for a sided binding.
            && [
                (self.modifiers.control, LEFT_CONTROL_MASK, RIGHT_CONTROL_MASK),
                (self.modifiers.option, LEFT_OPTION_MASK, RIGHT_OPTION_MASK),
                (self.modifiers.shift, LEFT_SHIFT_MASK, RIGHT_SHIFT_MASK),
                (self.modifiers.command, LEFT_COMMAND_MASK, RIGHT_COMMAND_MASK),
            ]
            .into_iter()
            .all(|(side, left, right)| match side {
                Some(ModifierSide::Left) => flags & left != 0,
                Some(ModifierSide::Right) => flags & right != 0,
                Some(ModifierSide::Either) | None => true,
            })
    }

    pub fn matches_key_press(self, code: u16, flags: u64) -> bool {
        self.key_code == Some(code) && self.exact_modifiers(flags)
    }
}

impl HotkeyModifiers {
    pub fn matches_exactly(self, expected: Self) -> bool {
        modifiers_overlap(self, expected)
            && self.control.is_some() == expected.control.is_some()
            && self.option.is_some() == expected.option.is_some()
            && self.shift.is_some() == expected.shift.is_some()
            && self.command.is_some() == expected.command.is_some()
    }
}

pub fn modifiers_from_flags(flags: u64) -> HotkeyModifiers {
    HotkeyModifiers {
        control: side_from_flags(
            flags,
            CONTROL_KEY_MASK,
            LEFT_CONTROL_MASK,
            RIGHT_CONTROL_MASK,
        ),
        option: side_from_flags(flags, OPTION_KEY_MASK, LEFT_OPTION_MASK, RIGHT_OPTION_MASK),
        shift: side_from_flags(flags, SHIFT_KEY_MASK, LEFT_SHIFT_MASK, RIGHT_SHIFT_MASK),
        command: side_from_flags(
            flags,
            COMMAND_KEY_MASK,
            LEFT_COMMAND_MASK,
            RIGHT_COMMAND_MASK,
        ),
        function: flags & FUNCTION_KEY_MASK != 0,
    }
}

fn side_from_flags(flags: u64, general: u64, left: u64, right: u64) -> Option<ModifierSide> {
    match (flags & left != 0, flags & right != 0) {
        (true, false) => Some(ModifierSide::Left),
        (false, true) => Some(ModifierSide::Right),
        (true, true) | (false, false) if flags & general != 0 => Some(ModifierSide::Either),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RuntimeHotkeys {
    pub dictation: RuntimeHotkey,
    pub paste_last: Option<RuntimeHotkey>,
    pub paste_meeting: Option<RuntimeHotkey>,
    pub meeting_notes: Option<RuntimeHotkey>,
    /// ⌥1 to ⌥9 run transforms on the selected text.
    pub transforms: bool,
}

impl Default for RuntimeHotkeys {
    fn default() -> Self {
        Self {
            dictation: HotkeyBinding::default().runtime(),
            paste_last: Some(HotkeyBinding::paste_last_default().runtime()),
            paste_meeting: crate::DEVELOPER_FEATURES_ENABLED
                .then(|| HotkeyBinding::paste_meeting_default().runtime()),
            meeting_notes: crate::MEETINGS_ENABLED
                .then(|| HotkeyBinding::meeting_notes_default().runtime()),
            transforms: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingAudioBehavior {
    Mute,
    PauseMedia,
    #[default]
    DoNothing,
}

/// Visual style of the on-screen dictation HUD.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IndicatorStyle {
    /// A glowing red capsule that shrinks to a dot while transcribing.
    Classic,
    /// A dark pill with voice-reactive bars; the default.
    #[default]
    Wave,
    /// A glowing, color-shifting orb that pulses with the voice.
    Orb,
    /// A smooth oscilloscope line.
    Line,
    /// Five dots that bounce with the voice.
    Dots,
    /// A heartbeat trace with a travelling spike.
    Pulse,
    /// Bars standing on a baseline, like a music equalizer.
    Equalizer,
    /// Wave bars colored from blue to pink.
    Spectrum,
    /// Two colored traces moving against each other.
    Twin,
    /// A level bar that fills with loudness.
    Meter,
    /// A grid of small lights, lit from the bottom like a meter.
    Pixels,
    /// Rings that spread from the center.
    Ripple,
    /// A colored ring that thickens with the voice.
    Halo,
    /// A soft, wobbling, color-shifting shape.
    Blob,
    /// A light that circles a track, faster when louder.
    Comet,
    /// A single small dot that grows with the voice.
    Dot,
    /// Flowing bands of color.
    Aurora,
}

impl IndicatorStyle {
    /// In the order the Appearance page and the Dictation menu show them.
    pub const ALL: [Self; 17] = [
        Self::Wave,
        Self::Orb,
        Self::Line,
        Self::Dots,
        Self::Pulse,
        Self::Equalizer,
        Self::Spectrum,
        Self::Twin,
        Self::Meter,
        Self::Pixels,
        Self::Ripple,
        Self::Halo,
        Self::Blob,
        Self::Comet,
        Self::Dot,
        Self::Aurora,
        Self::Classic,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Classic => "Classic",
            Self::Wave => "Wave",
            Self::Orb => "Orb",
            Self::Line => "Line",
            Self::Dots => "Dots",
            Self::Pulse => "Pulse",
            Self::Equalizer => "Equalizer",
            Self::Spectrum => "Spectrum",
            Self::Twin => "Twin",
            Self::Meter => "Meter",
            Self::Pixels => "Pixels",
            Self::Ripple => "Ripple",
            Self::Halo => "Halo",
            Self::Blob => "Blob",
            Self::Comet => "Comet",
            Self::Dot => "Dot",
            Self::Aurora => "Aurora",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Classic => "A glowing red capsule",
            Self::Wave => "Bars that follow your voice",
            Self::Orb => "A glowing orb that pulses",
            Self::Line => "A smooth sound-wave line",
            Self::Dots => "Five dots that bounce",
            Self::Pulse => "A heartbeat line that jumps as you talk",
            Self::Equalizer => "Bars that rise from the bottom",
            Self::Spectrum => "Colorful bars, blue to pink",
            Self::Twin => "Two colored waves that weave",
            Self::Meter => "A level bar that fills as you speak",
            Self::Pixels => "A grid of lights, like a sound meter",
            Self::Ripple => "Rings that spread as you speak",
            Self::Halo => "A ring of light that grows",
            Self::Blob => "A soft shape that wobbles",
            Self::Comet => "A light that circles faster as you talk",
            Self::Dot => "One small dot that grows",
            Self::Aurora => "Colors that flow like northern lights",
        }
    }

    /// The index the indicator shader switches on. It never changes, whatever the
    /// display order in `ALL`; 0 is Classic, which the shader draws separately.
    pub(crate) const fn encoded(self) -> u8 {
        match self {
            Self::Classic => 0,
            Self::Wave => 1,
            Self::Orb => 2,
            Self::Line => 3,
            Self::Dots => 4,
            Self::Pulse => 5,
            Self::Equalizer => 6,
            Self::Spectrum => 7,
            Self::Twin => 8,
            Self::Meter => 9,
            Self::Pixels => 10,
            Self::Ripple => 11,
            Self::Halo => 12,
            Self::Blob => 13,
            Self::Comet => 14,
            Self::Dot => 15,
            Self::Aurora => 16,
        }
    }

    fn decode(value: u8) -> Self {
        let mut index = 0;
        while index < Self::ALL.len() {
            if Self::ALL[index].encoded() == value {
                return Self::ALL[index];
            }
            index += 1;
        }
        Self::Wave
    }
}

/// Where the dictation HUD appears on the screen with the pointer.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IndicatorPosition {
    /// Near the top edge, by the menu bar.
    Top,
    /// Just above the Dock.
    Bottom,
}

impl IndicatorPosition {
    pub const ALL: [Self; 2] = [Self::Top, Self::Bottom];

    /// Every style starts just above the Dock until the user picks a place.
    pub fn resolve(chosen: Option<Self>) -> Self {
        chosen.unwrap_or(Self::Bottom)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Top => "Top",
            Self::Bottom => "Bottom",
        }
    }
}

/// Where along the top or bottom edge the dictation HUD sits.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IndicatorAlignment {
    Left,
    #[default]
    Center,
    Right,
}

impl IndicatorAlignment {
    pub const ALL: [Self; 3] = [Self::Left, Self::Center, Self::Right];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Center => "Center",
            Self::Right => "Right",
        }
    }

    const fn encoded(self) -> u8 {
        match self {
            Self::Left => 0,
            Self::Center => 1,
            Self::Right => 2,
        }
    }

    const fn decode(value: u8) -> Self {
        match value {
            0 => Self::Left,
            2 => Self::Right,
            _ => Self::Center,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct DictationProcessingSettings {
    pub default_mode: DictationMode,
    pub modes: Vec<DictationMode>,
}

impl Default for DictationProcessingSettings {
    fn default() -> Self {
        Self {
            default_mode: DictationMode {
                name: "Global".into(),
                ..Default::default()
            },
            modes: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct DictationMode {
    pub name: String,
    pub applications: Vec<String>,
    pub browser_hosts: Vec<String>,
    pub replacements: Vec<TextReplacement>,
    pub transformations: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct TextReplacement {
    pub matched_phrase: String,
    pub output: String,
}

impl RecordingAudioBehavior {
    pub const ALL: [Self; 3] = [Self::Mute, Self::PauseMedia, Self::DoNothing];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Mute => "Mute",
            Self::PauseMedia => "Pause media",
            Self::DoNothing => "Do nothing",
        }
    }

    const fn encoded(self) -> u8 {
        match self {
            Self::Mute => 0,
            Self::PauseMedia => 1,
            Self::DoNothing => 2,
        }
    }

    fn decode(value: u8) -> Self {
        match value {
            1 => Self::PauseMedia,
            2 => Self::DoNothing,
            _ => Self::Mute,
        }
    }
}

/// Light or dark windows. Auto follows the macOS appearance.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorTheme {
    #[default]
    Auto,
    Light,
    Dark,
}

impl ColorTheme {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Light, Self::Dark];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct AppSettings {
    pub commands_enabled: bool,
    pub release_microphone_while_idle: bool,
    pub sound_effects: bool,
    pub sound_effect_volume: f32,
    pub sound_theme: crate::feedback::SoundTheme,
    pub microphone: Option<String>,
    pub recording_audio_behavior: RecordingAudioBehavior,
    pub indicator_style: IndicatorStyle,
    /// None keeps each style in its natural place until the user picks one.
    pub indicator_position: Option<IndicatorPosition>,
    pub indicator_alignment: IndicatorAlignment,
    pub theme: ColorTheme,
    pub smart_editing: SmartEditing,
    /// Hide Hello from the menu bar; the Dock icon then stays visible so the app remains reachable.
    pub show_menu_bar_icon: bool,
    /// Display name for the profile card. Empty uses the macOS account name.
    pub profile_name: String,
    /// The owner closed the tip banner on Home.
    pub home_tip_dismissed: bool,
    pub double_tap_lock: bool,
    pub double_tap_only: bool,
    pub dictation_hotkey: HotkeyBinding,
    pub paste_last_hotkey: Option<HotkeyBinding>,
    /// Starts meeting notes, or stops and saves them.
    pub meeting_notes_hotkey: Option<HotkeyBinding>,
    /// Add a word to the dictionary when the owner fixes it right after a dictation.
    pub learn_from_edits: bool,
    /// Use names shown in the front window as hints while dictating.
    pub screen_names: bool,
    /// ⌥1 to ⌥9 rewrite the selected text.
    pub transforms: crate::transforms::TransformSettings,
    pub show_dock_icon: bool,
    pub transcription: TranscriptionSelection,
    pub transcription_recents: Vec<TranscriptionSelection>,
    pub multilingual: MultilingualSettings,
    pub notetaker: NotetakerSettings,
    pub dictation_processing: DictationProcessingSettings,
    pub history_retention: crate::history::HistoryRetention,
    pub typing: crate::typing::TypingSettings,
    /// Optional on-device AI clean-up before pasting.
    pub polish: crate::polish::PolishSettings,
    #[serde(skip_serializing)]
    pub text_replacements: Vec<TextReplacement>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            commands_enabled: false,
            release_microphone_while_idle: false,
            sound_effects: true,
            sound_effect_volume: 0.5,
            sound_theme: crate::feedback::SoundTheme::Classic,
            microphone: None,
            recording_audio_behavior: RecordingAudioBehavior::DoNothing,
            indicator_style: IndicatorStyle::Wave,
            indicator_position: None,
            indicator_alignment: IndicatorAlignment::Center,
            theme: ColorTheme::Auto,
            smart_editing: SmartEditing::default(),
            show_menu_bar_icon: true,
            profile_name: String::new(),
            home_tip_dismissed: false,
            double_tap_lock: true,
            double_tap_only: false,
            dictation_hotkey: HotkeyBinding::default(),
            paste_last_hotkey: Some(HotkeyBinding::paste_last_default()),
            meeting_notes_hotkey: Some(HotkeyBinding::meeting_notes_default()),
            learn_from_edits: true,
            screen_names: false,
            transforms: crate::transforms::TransformSettings::default(),
            show_dock_icon: true,
            transcription: TranscriptionSelection::default(),
            transcription_recents: Vec::new(),
            multilingual: MultilingualSettings::default(),
            notetaker: NotetakerSettings::default(),
            dictation_processing: DictationProcessingSettings::default(),
            history_retention: crate::history::HistoryRetention::default(),
            typing: crate::typing::TypingSettings::default(),
            polish: crate::polish::PolishSettings::default(),
            text_replacements: Vec::new(),
        }
    }
}

impl AppSettings {
    pub fn second_language(&self) -> Option<SecondLanguage> {
        (self.multilingual.enabled
            && crate::transcription_models::validate(&self.multilingual.second).is_ok())
        .then(|| SecondLanguage {
            routing: self.multilingual.routing,
            selection: self.multilingual.second.clone(),
        })
    }

    pub fn transcription_for_model(&self, id: TranscriptionModelId) -> TranscriptionSelection {
        if self.transcription.model == id {
            return self.transcription.clone();
        }
        if let Some(selection) = self.transcription_recents.iter().rev().find(|selection| {
            selection.model == id && crate::transcription_models::validate(selection).is_ok()
        }) {
            return selection.clone();
        }
        let model = crate::transcription_models::definition(id);
        let language = if model.supports_language(&self.transcription.language) {
            self.transcription.language.clone()
        } else if model.supports_language("en") {
            "en".into()
        } else {
            model.languages[0].into()
        };
        TranscriptionSelection {
            model: id,
            language,
            recognition_hints: String::new(),
        }
    }

    pub fn remember_transcription(&mut self, selection: TranscriptionSelection) {
        self.transcription_recents.push(self.transcription.clone());
        self.transcription_recents.push(selection.clone());
        self.normalize_transcription_recents();
        self.transcription = selection;
    }

    fn normalize_transcription_recents(&mut self) {
        let mut seen = std::collections::HashSet::new();
        self.transcription_recents.reverse();
        self.transcription_recents.retain(|selection| {
            crate::transcription_models::validate(selection).is_ok() && seen.insert(selection.model)
        });
        self.transcription_recents.reverse();
    }

    pub fn save_transcription(&mut self, selection: TranscriptionSelection) -> Result<()> {
        self.save_transcription_with(selection, Self::save)
    }

    fn save_transcription_with(
        &mut self,
        selection: TranscriptionSelection,
        save: impl FnOnce(&Self) -> Result<()>,
    ) -> Result<()> {
        crate::transcription_models::validate(&selection)?;
        let mut candidate = self.clone();
        candidate.remember_transcription(selection);
        self.commit_with(candidate, save)
    }

    /// Persist the entire candidate before replacing the current editor value.
    /// The candidate may include unrelated debounced edits, which must survive
    /// both failed immediate changes and successful commits.
    pub(crate) fn commit_with(
        &mut self,
        candidate: Self,
        save: impl FnOnce(&Self) -> Result<()>,
    ) -> Result<()> {
        save(&candidate)?;
        *self = candidate;
        Ok(())
    }

    fn normalize_microphone_policy(&mut self) {
        if self.commands_enabled && self.release_microphone_while_idle {
            tracing::warn!("disabled voice commands because idle microphone release is enabled");
            self.commands_enabled = false;
        }
    }

    fn validate_microphone_policy(&self) -> Result<()> {
        if self.commands_enabled && self.release_microphone_while_idle {
            return Err(eyre!(
                "voice commands require the microphone to remain ready"
            ));
        }
        Ok(())
    }

    pub fn set_commands_enabled(&mut self, enabled: bool) -> Result<()> {
        if enabled && self.release_microphone_while_idle {
            return Err(eyre!(
                "disable idle microphone release before enabling voice commands"
            ));
        }
        self.commands_enabled = enabled;
        Ok(())
    }

    pub fn set_release_microphone_while_idle(&mut self, enabled: bool) -> Result<()> {
        if enabled && self.commands_enabled {
            return Err(eyre!(
                "disable voice commands before enabling idle microphone release"
            ));
        }
        self.release_microphone_while_idle = enabled;
        Ok(())
    }

    pub fn keep_microphone_ready_and_enable_commands(&mut self) {
        self.release_microphone_while_idle = false;
        self.commands_enabled = true;
    }

    pub fn disable_commands_and_release_microphone(&mut self) {
        self.commands_enabled = false;
        self.release_microphone_while_idle = true;
    }

    fn normalize_double_tap_settings(&mut self) {
        if !self.double_tap_lock || self.dictation_hotkey.key.is_none() {
            self.double_tap_only = false;
        }
    }

    pub fn load() -> Result<Self> {
        let settings = Self::load_from(&path()?)?;
        settings.apply_runtime();
        Ok(settings)
    }

    fn load_from(path: &std::path::Path) -> Result<Self> {
        let loaded = Self::read_from(path);
        if loaded.is_err() {
            // The window starts with default settings then, and saves those.
            crate::app_paths::keep_broken_copy(path);
        }
        loaded
    }

    fn read_from(path: &std::path::Path) -> Result<Self> {
        match fs::read(path) {
            Ok(data) => {
                let mut settings: Self = serde_json::from_slice(&data)?;
                let loaded = serde_json::to_value(&settings)?;
                settings.normalize_microphone_policy();
                settings.dictation_processing.default_mode.name = "Global".into();
                settings.normalize_double_tap_settings();
                settings.migrate_legacy_replacements();
                settings.normalize_mode_application_names();
                settings.migrate_disabled_transcription_model();
                settings.normalize_transcription_recents();
                crate::transcription_models::validate(&settings.transcription)?;
                if serde_json::to_value(&settings)? != loaded
                    && let Err(error) = settings.write_to(path)
                {
                    tracing::warn!(%error, "could not persist normalized settings");
                }
                Ok(settings)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn save(&self) -> Result<()> {
        let path = path()?;
        self.write_to(&path)?;
        self.apply_runtime();
        Ok(())
    }

    fn write_to(&self, path: &std::path::Path) -> Result<()> {
        self.validate_microphone_policy()?;
        let parent = path
            .parent()
            .ok_or_else(|| eyre!("settings path has no parent"))?;
        fs::create_dir_all(parent)?;
        if !path.exists() {
            // Saving new preferences does not imply onboarding completion.
            crate::onboarding::record_pending_at(parent)?;
        }
        let temporary = settings_temporary_path(path);
        let mut file = fs::File::create(&temporary)?;
        std::io::Write::write_all(&mut file, &serde_json::to_vec_pretty(self)?)?;
        file.sync_all()?;
        fs::rename(temporary, path)?;
        Ok(())
    }

    pub(crate) fn apply_runtime(&self) {
        let policy =
            u8::from(self.commands_enabled) | (u8::from(self.release_microphone_while_idle) << 1);
        MICROPHONE_POLICY.store(policy, Ordering::Release);
        CUSTOM_TRANSFORMATIONS_ENABLED.store(
            !self
                .dictation_processing
                .default_mode
                .transformations
                .is_empty()
                || self
                    .dictation_processing
                    .modes
                    .iter()
                    .any(|mode| !mode.transformations.is_empty()),
            Ordering::Release,
        );
        crate::feedback::set_enabled(self.sound_effects);
        crate::feedback::set_volume(self.sound_effect_volume.clamp(0.0, 1.0));
        crate::feedback::set_theme(self.sound_theme);
        MEETING_DETECTION.store(self.notetaker.detect_meetings, Ordering::Relaxed);
        ICONS_HIDDEN.store(
            !self.show_menu_bar_icon && !self.show_dock_icon,
            Ordering::Relaxed,
        );
        MEETING_CALENDAR.store(self.notetaker.use_calendar, Ordering::Relaxed);
        LANGUAGE_SAMPLES.store(self.multilingual.collect_samples, Ordering::Relaxed);
        BANGLISH.store(
            self.multilingual.enabled && self.multilingual.banglish,
            Ordering::Relaxed,
        );
        MEETING_VOICES.store(self.notetaker.recognize_voices, Ordering::Relaxed);
        MEETING_AUTO_START.store(self.notetaker.start_automatically, Ordering::Relaxed);
        if let Ok(mut name) = PROFILE_NAME.write() {
            name.clone_from(&self.profile_name);
        }
        MEETING_AUDIO_RETENTION.store(self.notetaker.audio_retention.encoded(), Ordering::Relaxed);
        RECORDING_AUDIO_BEHAVIOR.store(self.recording_audio_behavior.encoded(), Ordering::Relaxed);
        INDICATOR_STYLE.store(self.indicator_style.encoded(), Ordering::Relaxed);
        COLOR_THEME.store(
            ColorTheme::ALL
                .iter()
                .position(|theme| *theme == self.theme)
                .unwrap_or(0) as u8,
            Ordering::Relaxed,
        );
        INDICATOR_POSITION.store(
            match self.indicator_position {
                None => 0,
                Some(IndicatorPosition::Top) => 1,
                Some(IndicatorPosition::Bottom) => 2,
            },
            Ordering::Relaxed,
        );
        INDICATOR_ALIGNMENT.store(self.indicator_alignment.encoded(), Ordering::Relaxed);
        SMART_EDITING.store(smart_editing_bits(self.smart_editing), Ordering::Relaxed);
        crate::polish::apply_settings(self.polish);
        crate::corrections::apply_settings(self.learn_from_edits, self.screen_names);
        crate::transforms::apply_settings(&self.transforms);
        DOUBLE_TAP_LOCK.store(self.double_tap_lock, Ordering::Relaxed);
        DOUBLE_TAP_ONLY.store(
            self.double_tap_lock && self.double_tap_only && self.dictation_hotkey.key.is_some(),
            Ordering::Relaxed,
        );
        *HOTKEYS
            .get_or_init(Default::default)
            .write()
            .unwrap_or_else(|error| error.into_inner()) = self.runtime_hotkeys();
        set_transcription_selection(&self.transcription, self.second_language());
        set_microphone_selection(self.microphone.as_deref());
        crate::config::update_dictation_profiles(&self.dictation_processing);
        crate::typing::apply_settings(&self.typing);
    }

    /// Mode activations saved while Finder showed filename extensions carry a
    /// `.app` suffix that never matched the foreground application name.
    fn normalize_mode_application_names(&mut self) {
        let modes = std::iter::once(&mut self.dictation_processing.default_mode)
            .chain(self.dictation_processing.modes.iter_mut());
        for mode in modes {
            let mut mode_migrated = false;
            for application in &mut mode.applications {
                let normalized = crate::context::strip_bundle_extension(application).to_owned();
                if normalized != *application {
                    *application = normalized;
                    mode_migrated = true;
                }
            }
            if mode_migrated {
                mode.applications.sort_by_key(|name| name.to_lowercase());
                mode.applications.dedup();
            }
        }
    }

    fn migrate_legacy_replacements(&mut self) {
        if self.text_replacements.is_empty() {
            return;
        }
        if self
            .dictation_processing
            .default_mode
            .replacements
            .is_empty()
        {
            self.dictation_processing.default_mode.replacements = self.text_replacements.clone();
        }
        for mode in &mut self.dictation_processing.modes {
            if mode.replacements.is_empty() {
                mode.replacements = self.text_replacements.clone();
            }
        }
        self.text_replacements.clear();
    }

    fn migrate_disabled_transcription_model(&mut self) {
        if crate::transcription_models::definition(self.transcription.model).available() {
            return;
        }
        tracing::warn!(
            model = self.transcription.model.as_str(),
            "replaced a disabled transcription model"
        );
        self.transcription = TranscriptionSelection::default();
    }

    pub fn runtime_hotkeys(&self) -> RuntimeHotkeys {
        RuntimeHotkeys {
            dictation: self.dictation_hotkey.runtime(),
            paste_last: self.paste_last_hotkey.as_ref().map(HotkeyBinding::runtime),
            paste_meeting: crate::DEVELOPER_FEATURES_ENABLED
                .then(|| HotkeyBinding::paste_meeting_default().runtime()),
            meeting_notes: if crate::MEETINGS_ENABLED {
                self.meeting_notes_hotkey
                    .as_ref()
                    .map(HotkeyBinding::runtime)
            } else {
                None
            },
            transforms: self.transforms.enabled,
        }
    }
}

fn settings_temporary_path(path: &std::path::Path) -> PathBuf {
    let sequence = SETTINGS_TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    path.with_extension(format!("json.{}.{}.tmp", std::process::id(), sequence))
}

pub fn hotkey_conflicts(
    candidate: &HotkeyBinding,
    others: impl IntoIterator<Item = HotkeyBinding>,
) -> bool {
    others
        .into_iter()
        .any(|binding| candidate.overlaps(&binding))
}

fn set_microphone_selection(device: Option<&str>) {
    let device = device
        .map(str::trim)
        .filter(|device| !device.is_empty())
        .map(str::to_string);
    let state = MICROPHONE_SELECTION.get_or_init(Default::default);
    let mut state = state.write().unwrap_or_else(|error| error.into_inner());
    if state.device != device {
        state.revision = state.revision.wrapping_add(1);
        state.device = device;
    }
}

pub fn microphone_selection() -> (u64, Option<String>) {
    let state = MICROPHONE_SELECTION.get_or_init(Default::default);
    let state = state.read().unwrap_or_else(|error| error.into_inner());
    (state.revision, state.device.clone())
}

fn set_transcription_selection(
    selection: &TranscriptionSelection,
    second_language: Option<SecondLanguage>,
) {
    let state = TRANSCRIPTION_SELECTION.get_or_init(Default::default);
    let mut state = state.write().unwrap_or_else(|error| error.into_inner());
    if state.selection != *selection || state.second_language != second_language {
        state.revision = state.revision.wrapping_add(1);
        state.selection = selection.clone();
        state.second_language = second_language;
    }
}

/// Re-publish the second language so the worker reloads after a helper
/// model finishes downloading.
pub fn refresh_second_language() {
    let state = TRANSCRIPTION_SELECTION.get_or_init(Default::default);
    let mut state = state.write().unwrap_or_else(|error| error.into_inner());
    if state.second_language.is_some() {
        state.revision = state.revision.wrapping_add(1);
    }
}

/// The second dictation language, when it is switched on and valid. Shares
/// the transcription revision so the worker reloads when either changes.
pub fn second_language() -> Option<SecondLanguage> {
    let state = TRANSCRIPTION_SELECTION.get_or_init(Default::default);
    let state = state.read().unwrap_or_else(|error| error.into_inner());
    state.second_language.clone()
}

pub fn transcription_selection() -> (u64, TranscriptionSelection) {
    let state = TRANSCRIPTION_SELECTION.get_or_init(Default::default);
    let state = state.read().unwrap_or_else(|error| error.into_inner());
    (state.revision, state.selection.clone())
}

pub fn recording_audio_behavior() -> RecordingAudioBehavior {
    RecordingAudioBehavior::decode(RECORDING_AUDIO_BEHAVIOR.load(Ordering::Relaxed))
}

const fn smart_editing_bits(options: SmartEditing) -> u16 {
    (options.remove_fillers as u16)
        | ((options.scratch_that as u16) << 1)
        | ((options.spoken_line_breaks as u16) << 2)
        | ((options.numbered_lists as u16) << 3)
        | ((options.end_with_period as u16) << 4)
        | ((options.bangla_punctuation as u16) << 5)
        | ((options.bangla_digits.encoded() as u16) << 6)
        | ((options.press_enter as u16) << 8)
}

pub fn smart_editing() -> SmartEditing {
    let bits = SMART_EDITING.load(Ordering::Relaxed);
    SmartEditing {
        remove_fillers: bits & 1 != 0,
        scratch_that: bits & 2 != 0,
        spoken_line_breaks: bits & 4 != 0,
        numbered_lists: bits & 8 != 0,
        end_with_period: bits & 16 != 0,
        bangla_punctuation: bits & 32 != 0,
        bangla_digits: BanglaDigits::decode((bits >> 6 & 0b11) as u8),
        press_enter: bits & 0x100 != 0,
    }
}

pub fn color_theme() -> ColorTheme {
    ColorTheme::ALL
        .get(COLOR_THEME.load(Ordering::Relaxed) as usize)
        .copied()
        .unwrap_or_default()
}

/// Style and place forced by `hello preview dictation-hud`, so a preview never
/// changes the saved settings.
static PREVIEW_INDICATOR: OnceLock<(
    Option<IndicatorStyle>,
    Option<(IndicatorPosition, IndicatorAlignment)>,
)> = OnceLock::new();

/// Parses `style` ("pulse") and `place` ("bottom-left", "top", "right") for the HUD preview.
pub fn preview_indicator(style: Option<&str>, place: Option<&str>) -> Result<()> {
    let style = style
        .map(|name| {
            serde_json::from_value::<IndicatorStyle>(serde_json::Value::String(name.into()))
                .map_err(|_| eyre!("unknown indicator style: {name}"))
        })
        .transpose()?;
    let place = place
        .map(|place| {
            let mut position = IndicatorPosition::Bottom;
            let mut alignment = IndicatorAlignment::Center;
            for part in place.split('-') {
                match part {
                    "top" => position = IndicatorPosition::Top,
                    "bottom" => position = IndicatorPosition::Bottom,
                    "left" => alignment = IndicatorAlignment::Left,
                    "center" => alignment = IndicatorAlignment::Center,
                    "right" => alignment = IndicatorAlignment::Right,
                    _ => return Err(eyre!("unknown indicator place: {place}")),
                }
            }
            Ok((position, alignment))
        })
        .transpose()?;
    let _ = PREVIEW_INDICATOR.set((style, place));
    Ok(())
}

pub fn indicator_style() -> IndicatorStyle {
    if let Some((Some(style), _)) = PREVIEW_INDICATOR.get() {
        return *style;
    }
    IndicatorStyle::decode(INDICATOR_STYLE.load(Ordering::Relaxed))
}

pub fn indicator_position() -> IndicatorPosition {
    if let Some((_, Some((position, _)))) = PREVIEW_INDICATOR.get() {
        return *position;
    }
    let chosen = match INDICATOR_POSITION.load(Ordering::Relaxed) {
        1 => Some(IndicatorPosition::Top),
        2 => Some(IndicatorPosition::Bottom),
        _ => None,
    };
    IndicatorPosition::resolve(chosen)
}

pub fn indicator_alignment() -> IndicatorAlignment {
    if let Some((_, Some((_, alignment)))) = PREVIEW_INDICATOR.get() {
        return *alignment;
    }
    IndicatorAlignment::decode(INDICATOR_ALIGNMENT.load(Ordering::Relaxed))
}

pub fn commands_enabled() -> bool {
    microphone_policy().commands_enabled
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MicrophonePolicy {
    pub commands_enabled: bool,
    pub release_while_idle: bool,
}

pub fn microphone_policy() -> MicrophonePolicy {
    let policy = MICROPHONE_POLICY.load(Ordering::Acquire);
    MicrophonePolicy {
        commands_enabled: policy & 1 != 0,
        release_while_idle: policy & 2 != 0,
    }
}

pub fn custom_transformations_enabled() -> bool {
    CUSTOM_TRANSFORMATIONS_ENABLED.load(Ordering::Acquire)
}

pub fn double_tap_lock() -> bool {
    DOUBLE_TAP_LOCK.load(Ordering::Relaxed)
}

pub fn double_tap_only() -> bool {
    DOUBLE_TAP_ONLY.load(Ordering::Relaxed)
}

pub fn runtime_hotkeys() -> RuntimeHotkeys {
    *HOTKEYS
        .get_or_init(Default::default)
        .read()
        .unwrap_or_else(|error| error.into_inner())
}

pub fn dictation_hotkey() -> RuntimeHotkey {
    runtime_hotkeys().dictation
}

/// While a shortcut is being recorded or tested, Hello's shortcuts do nothing.
pub fn hotkey_capture_active() -> bool {
    HOTKEY_CAPTURE_ACTIVE.load(Ordering::Acquire) || shortcut_test().is_some()
}

/// The shortcut Settings is testing and when the test ends.
static SHORTCUT_TEST: std::sync::Mutex<Option<(RuntimeHotkey, std::time::Instant)>> =
    std::sync::Mutex::new(None);
static SHORTCUT_TEST_HEARD: AtomicBool = AtomicBool::new(false);
/// A test ends on its own, so Hello's shortcuts can't stay switched off.
pub const SHORTCUT_TEST_DURATION: std::time::Duration = std::time::Duration::from_secs(6);

/// Listen for `binding` for a few seconds without acting on it: does it reach Hello?
pub fn start_shortcut_test(binding: RuntimeHotkey) {
    SHORTCUT_TEST_HEARD.store(false, Ordering::Release);
    *SHORTCUT_TEST
        .lock()
        .unwrap_or_else(|error| error.into_inner()) =
        Some((binding, std::time::Instant::now() + SHORTCUT_TEST_DURATION));
}

pub fn stop_shortcut_test() {
    *SHORTCUT_TEST
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = None;
}

/// The shortcut under test, while its few seconds last.
pub fn shortcut_test() -> Option<RuntimeHotkey> {
    let test = *SHORTCUT_TEST
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    test.filter(|(_, ends)| std::time::Instant::now() < *ends)
        .map(|(binding, _)| binding)
}

/// Whether the keys under test reached Hello.
pub fn shortcut_test_heard() -> bool {
    SHORTCUT_TEST_HEARD.load(Ordering::Acquire)
}

pub fn note_shortcut_test_heard() {
    SHORTCUT_TEST_HEARD.store(true, Ordering::Release);
}

pub fn set_hotkey_capture_active(active: bool) {
    HOTKEY_CAPTURE_ACTIVE.store(active, Ordering::Release);
}

/// The Dock policy while no Settings window is open. An open window always
/// shows the icon: hiding it deactivates Hello asynchronously, which would drop
/// that window behind other applications. The user may hide both the Dock and
/// menu bar icons; only a failed menu bar install forces the Dock icon on.
pub fn dock_icon_visible(show_dock_icon: bool, status_item_available: bool) -> bool {
    show_dock_icon || !status_item_available
}

/// Whether the user turned off both the Dock and menu bar icons. Nothing on
/// screen then shows that Hello is running, so ⌘Q only closes the window and
/// the shortcut keeps working; Quit Hello on the General page really quits.
pub fn icons_hidden() -> bool {
    ICONS_HIDDEN.load(Ordering::Relaxed)
}

pub fn set_dock_icon_visible(visible: bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        tracing::warn!("Dock icon visibility must be changed on the main thread");
        return;
    };
    let application = NSApplication::sharedApplication(mtm);
    let policy = if visible {
        NSApplicationActivationPolicy::Regular
    } else {
        NSApplicationActivationPolicy::Accessory
    };
    if !application.setActivationPolicy(policy) {
        tracing::warn!(visible, "could not change Dock icon visibility");
    }
}

pub fn hide_application() {
    let Some(marker) = MainThreadMarker::new() else {
        tracing::warn!("cannot hide Hello outside the main thread");
        return;
    };
    NSApplication::sharedApplication(marker).hide(None);
}

fn path() -> Result<PathBuf> {
    Ok(crate::app_paths::support_dir()?.join("settings.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_language_defaults_to_auto_detected_bangla_and_is_off() {
        let settings: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(!settings.multilingual.enabled);
        assert_eq!(settings.multilingual.routing, LanguageRouting::Auto);
        assert_eq!(settings.multilingual.second.language, "bn");
        assert_eq!(
            settings.multilingual.second.model,
            TranscriptionModelId::WhisperLargeV3TurboBengali
        );
        assert!(settings.second_language().is_none());
        let mut enabled = settings.clone();
        enabled.multilingual.enabled = true;
        assert_eq!(
            enabled.second_language().map(|second| second.routing),
            Some(LanguageRouting::Auto)
        );
    }

    #[test]
    fn missing_fields_receive_defaults() {
        let settings: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(!settings.commands_enabled);
        assert!(!settings.release_microphone_while_idle);
        assert!(settings.sound_effects);
        assert_eq!(settings.sound_effect_volume, 0.5);
        assert_eq!(settings.microphone, None);
        assert_eq!(
            settings.recording_audio_behavior,
            RecordingAudioBehavior::DoNothing
        );
        assert!(settings.double_tap_lock);
        assert!(!settings.double_tap_only);
        assert_eq!(settings.dictation_hotkey, HotkeyBinding::default());
        assert_eq!(
            settings.paste_last_hotkey,
            Some(HotkeyBinding::paste_last_default())
        );
        assert!(settings.show_dock_icon);
        assert_eq!(settings.transcription, TranscriptionSelection::default());
        assert!(settings.text_replacements.is_empty());
    }

    #[test]
    fn concurrent_settings_writers_use_distinct_temporary_paths() {
        let path = PathBuf::from("/tmp/settings.json");

        assert_ne!(
            settings_temporary_path(&path),
            settings_temporary_path(&path)
        );
    }

    struct TestSettingsDir {
        directory: PathBuf,
        path: PathBuf,
    }

    impl TestSettingsDir {
        fn new(prefix: &str) -> Self {
            let directory = std::env::temp_dir().join(format!(
                "hello-{prefix}-{}-{}",
                std::process::id(),
                SETTINGS_TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed),
            ));
            fs::create_dir(&directory).unwrap();
            let path = directory.join("settings.json");
            Self { directory, path }
        }
    }

    impl Drop for TestSettingsDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.directory);
        }
    }

    #[test]
    fn new_settings_require_onboarding_across_reloads() {
        use crate::onboarding::{completion_recorded_at, record_completion_at};
        use std::os::unix::fs::PermissionsExt;

        let dir = TestSettingsDir::new("new-onboarding");
        assert!(!completion_recorded_at(&dir.directory));

        let mut settings = AppSettings::load_from(&dir.path).unwrap();
        assert!(!dir.path.exists());
        assert_eq!(settings.sound_effects, AppSettings::default().sound_effects);
        settings.sound_effects = false;
        settings.double_tap_lock = false;
        settings.write_to(&dir.path).unwrap();
        assert!(dir.path.is_file());
        assert!(!dir.directory.join("models").exists());
        assert!(!completion_recorded_at(&dir.directory));
        assert!(!dir.directory.join("onboarding-complete").exists());
        assert_eq!(
            fs::metadata(dir.directory.join("onboarding-pending"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600,
        );
        drop(settings);

        let reloaded = AppSettings::load_from(&dir.path).unwrap();
        assert!(!reloaded.sound_effects);
        assert!(!reloaded.double_tap_lock);
        reloaded.write_to(&dir.path).unwrap();
        assert!(!completion_recorded_at(&dir.directory));
        assert!(!dir.directory.join("onboarding-complete").exists());

        record_completion_at(&dir.directory).unwrap();
        assert!(completion_recorded_at(&dir.directory));
        drop(reloaded);
        AppSettings::load_from(&dir.path).unwrap();
        assert!(completion_recorded_at(&dir.directory));
    }

    #[test]
    fn loading_strips_finder_bundle_extensions_from_mode_applications() {
        let dir = TestSettingsDir::new("mode-applications");
        fs::write(
            &dir.path,
            br#"{"dictation_processing":{"modes":[{"name":"Code","applications":["Xcode.app","Ghostty.app","Xcode"]}]}}"#,
        )
        .unwrap();

        let settings = AppSettings::load_from(&dir.path).unwrap();
        assert_eq!(
            settings.dictation_processing.modes[0].applications,
            vec!["Ghostty".to_string(), "Xcode".to_string()]
        );
        let persisted: AppSettings = serde_json::from_slice(&fs::read(&dir.path).unwrap()).unwrap();
        assert_eq!(
            persisted.dictation_processing.modes[0].applications,
            vec!["Ghostty".to_string(), "Xcode".to_string()]
        );
    }

    #[test]
    fn loading_persists_normalizations_only_when_they_change_settings() {
        let dir = TestSettingsDir::new("normalized-settings");
        fs::write(
            &dir.path,
            br#"{"text_replacements":[{"matched_phrase":"git hub","output":"GitHub"}]}"#,
        )
        .unwrap();

        let settings = AppSettings::load_from(&dir.path).unwrap();
        assert!(settings.text_replacements.is_empty());
        let persisted = fs::read_to_string(&dir.path).unwrap();
        assert!(!persisted.contains("text_replacements"));
        assert!(persisted.contains("GitHub"));

        let written = fs::metadata(&dir.path).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        let reloaded = AppSettings::load_from(&dir.path).unwrap();
        assert_eq!(
            reloaded.dictation_processing.default_mode.replacements,
            settings.dictation_processing.default_mode.replacements
        );
        assert_eq!(
            fs::metadata(&dir.path).unwrap().modified().unwrap(),
            written
        );
    }

    #[test]
    fn rewriting_legacy_rust_settings_preserves_onboarding_migration() {
        let dir = TestSettingsDir::new("legacy-onboarding");
        fs::write(&dir.path, b"{}").unwrap();

        let settings = AppSettings::load_from(&dir.path).unwrap();
        settings.write_to(&dir.path).unwrap();
        assert!(!dir.directory.join("onboarding-pending").exists());
        assert!(crate::onboarding::completion_recorded_at(&dir.directory));
        assert!(dir.directory.join("onboarding-complete").is_file());
    }

    #[test]
    fn first_settings_write_requires_the_pending_marker() {
        let dir = TestSettingsDir::new("pending-onboarding");
        fs::create_dir(dir.directory.join("onboarding-pending")).unwrap();

        assert!(AppSettings::default().write_to(&dir.path).is_err());
        assert!(!dir.path.exists());
    }

    #[test]
    fn legacy_sleep_prevention_setting_is_ignored() {
        let settings: AppSettings =
            serde_json::from_str(r#"{"prevent_system_sleep":false}"#).unwrap();
        let serialized = serde_json::to_value(settings).unwrap();

        assert!(serialized.get("prevent_system_sleep").is_none());
    }

    #[test]
    fn microphone_policy_requires_explicit_combined_transitions() {
        let mut settings = AppSettings::default();
        settings.set_release_microphone_while_idle(true).unwrap();
        assert!(settings.set_commands_enabled(true).is_err());
        assert!(!settings.commands_enabled);
        assert!(settings.release_microphone_while_idle);

        settings.keep_microphone_ready_and_enable_commands();
        assert!(settings.commands_enabled);
        assert!(!settings.release_microphone_while_idle);
        assert!(settings.set_release_microphone_while_idle(true).is_err());

        settings.disable_commands_and_release_microphone();
        assert!(!settings.commands_enabled);
        assert!(settings.release_microphone_while_idle);
    }

    #[test]
    fn invalid_persisted_microphone_policy_prefers_idle_release() {
        let mut settings: AppSettings = serde_json::from_str(
            r#"{"commands_enabled":true,"release_microphone_while_idle":true}"#,
        )
        .unwrap();

        settings.normalize_microphone_policy();
        assert!(!settings.commands_enabled);
        assert!(settings.release_microphone_while_idle);
        assert!(settings.validate_microphone_policy().is_ok());
    }

    #[test]
    fn transcription_selection_round_trips() {
        let settings = AppSettings {
            transcription: TranscriptionSelection {
                model: crate::transcription_models::TranscriptionModelId::WhisperLargeV3Turbo,
                language: "zh".into(),
                recognition_hints: "GitHub, Effect".into(),
            },
            ..AppSettings::default()
        };

        let encoded = serde_json::to_string(&settings).unwrap();
        let decoded: AppSettings = serde_json::from_str(&encoded).unwrap();

        assert_eq!(decoded.transcription, settings.transcription);
        assert!(crate::transcription_models::validate(&decoded.transcription).is_ok());
    }

    #[test]
    fn model_switches_remember_language_and_hints_without_changing_other_settings() {
        let french = TranscriptionSelection {
            model: TranscriptionModelId::WhisperLargeV3Turbo,
            language: "fr".into(),
            recognition_hints: "Example project".into(),
        };
        let mut settings = AppSettings {
            show_dock_icon: false,
            microphone: Some("Test microphone".into()),
            ..Default::default()
        };
        settings.remember_transcription(french.clone());
        assert_eq!(
            settings
                .transcription_for_model(TranscriptionModelId::ParakeetV2)
                .language,
            "en"
        );
        assert_eq!(
            settings
                .transcription_for_model(TranscriptionModelId::CohereTranscribe)
                .language,
            "fr"
        );
        settings.remember_transcription(TranscriptionSelection::default());
        let encoded = serde_json::to_vec(&settings).unwrap();
        let mut decoded: AppSettings = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(
            decoded.transcription_for_model(TranscriptionModelId::WhisperLargeV3Turbo),
            french
        );
        for _ in 0..100 {
            decoded.remember_transcription(french.clone());
            decoded.remember_transcription(TranscriptionSelection::default());
        }
        assert_eq!(decoded.transcription_recents.len(), 2);
        assert!(!decoded.show_dock_icon);
        assert_eq!(decoded.microphone.as_deref(), Some("Test microphone"));
        let old: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(old.transcription_recents.is_empty());
    }

    #[test]
    fn indicator_style_defaults_to_wave_and_round_trips() {
        let old: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.indicator_style, IndicatorStyle::Wave);
        assert_eq!(old.indicator_position, None);
        assert_eq!(IndicatorPosition::resolve(None), IndicatorPosition::Bottom);
        assert_eq!(old.indicator_alignment, IndicatorAlignment::Center);
        let mut codes = IndicatorStyle::ALL.map(IndicatorStyle::encoded);
        codes.sort_unstable();
        assert!(
            codes
                .iter()
                .enumerate()
                .all(|(index, code)| usize::from(*code) == index)
        );
        assert!(old.show_menu_bar_icon);
        assert!(old.profile_name.is_empty());
        let settings = AppSettings {
            indicator_style: IndicatorStyle::Wave,
            ..AppSettings::default()
        };
        let encoded = serde_json::to_string(&settings).unwrap();
        assert!(
            encoded.contains("\"indicator_style\": \"wave\"")
                || encoded.contains("\"indicator_style\":\"wave\"")
        );
        let decoded: AppSettings = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.indicator_style, IndicatorStyle::Wave);
        for style in IndicatorStyle::ALL {
            assert_eq!(IndicatorStyle::decode(style.encoded()), style);
        }
    }

    #[test]
    fn smart_editing_defaults_on_and_round_trips_through_runtime_bits() {
        let old: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.smart_editing, SmartEditing::default());
        let options = SmartEditing {
            remove_fillers: true,
            scratch_that: false,
            spoken_line_breaks: true,
            numbered_lists: false,
            end_with_period: true,
            bangla_punctuation: false,
            bangla_digits: BanglaDigits::Latin,
            press_enter: false,
        };
        let bits = smart_editing_bits(options);
        SMART_EDITING.store(bits, Ordering::Relaxed);
        assert_eq!(smart_editing(), options);
        SMART_EDITING.store(
            smart_editing_bits(SmartEditing::default()),
            Ordering::Relaxed,
        );
    }

    #[test]
    fn failed_model_selection_save_preserves_selection_recents_and_unsaved_edits() {
        let mut settings = AppSettings::default();
        settings.dictation_processing.default_mode.name = "Unsaved mode".into();
        let before = serde_json::to_value(&settings).unwrap();
        let candidate = TranscriptionSelection {
            model: TranscriptionModelId::WhisperLargeV3Turbo,
            language: "fr".into(),
            recognition_hints: String::new(),
        };
        let error = settings
            .save_transcription_with(candidate.clone(), |next| {
                assert_eq!(next.transcription, candidate);
                assert_eq!(next.dictation_processing.default_mode.name, "Unsaved mode");
                Err(eyre!("fixture save failed"))
            })
            .unwrap_err();
        assert_eq!(error.to_string(), "fixture save failed");
        assert_eq!(serde_json::to_value(&settings).unwrap(), before);
        settings
            .save_transcription_with(candidate.clone(), |_| Ok(()))
            .unwrap();
        assert_eq!(settings.transcription, candidate);
        assert_eq!(
            settings.dictation_processing.default_mode.name,
            "Unsaved mode"
        );
    }

    #[test]
    fn invalid_remembered_languages_are_not_offered_by_model_switching() {
        let mut settings = AppSettings {
            transcription_recents: vec![
                TranscriptionSelection {
                    model: TranscriptionModelId::ParakeetV2,
                    language: "fr".into(),
                    recognition_hints: String::new(),
                },
                TranscriptionSelection {
                    model: TranscriptionModelId::WhisperLargeV3Turbo,
                    language: "not-a-language".into(),
                    recognition_hints: String::new(),
                },
            ],
            ..Default::default()
        };
        assert_eq!(
            settings
                .transcription_for_model(TranscriptionModelId::ParakeetV2)
                .language,
            "en"
        );
        assert_eq!(
            settings
                .transcription_for_model(TranscriptionModelId::WhisperLargeV3Turbo)
                .language,
            "en"
        );
        settings.normalize_transcription_recents();
        assert!(settings.transcription_recents.is_empty());
    }

    #[test]
    fn automatic_language_selection_round_trips_explicitly() {
        let settings = AppSettings {
            transcription: TranscriptionSelection {
                model: crate::transcription_models::TranscriptionModelId::WhisperLargeV3Turbo,
                language: crate::transcription_models::AUTO_LANGUAGE.into(),
                recognition_hints: String::new(),
            },
            ..AppSettings::default()
        };

        let encoded = serde_json::to_string(&settings).unwrap();
        let decoded: AppSettings = serde_json::from_str(&encoded).unwrap();

        assert!(encoded.contains(r#""language":"auto""#));
        assert_eq!(decoded.transcription, settings.transcription);
        assert!(crate::transcription_models::validate(&decoded.transcription).is_ok());
    }

    #[test]
    fn disabled_apple_speech_selection_migrates_to_the_default_model() {
        let mut settings: AppSettings = serde_json::from_str(
            r#"{"transcription":{"model":"apple_speech","language":"de","recognition_hints":""}}"#,
        )
        .unwrap();

        settings.migrate_disabled_transcription_model();
        assert_eq!(settings.transcription, TranscriptionSelection::default());
    }

    #[test]
    fn retired_settings_load_without_resetting_others() {
        let dir = TestSettingsDir::new("retired-ai-settings");
        fs::write(
            &dir.path,
            br#"{
                "commands_enabled": true,
                "edit_hotkey": {"modifiers": {"option": "either", "command": "either"}, "key": null},
                "transcription": {"model": "whisper_large_v3_turbo", "language": "de", "recognition_hints": "Effect"},
                "voice_action": {"enabled": true, "model": "example/model-a", "variant": "fast", "deadline_seconds": 12},
                "dictation_processing": {
                    "default_mode": {
                        "name": "Global",
                        "transformations": ["lowercase"],
                        "post_processing": {"enabled": true, "prompt": "Rewrite.", "model": "example/model-b", "variant": null, "deadline_seconds": 30}
                    },
                    "modes": [{"name": "Code", "applications": ["Xcode"], "post_processing": {"enabled": false}}]
                }
            }"#,
        )
        .unwrap();

        let settings = AppSettings::load_from(&dir.path).unwrap();

        assert!(settings.commands_enabled);
        assert_eq!(
            settings.transcription.model,
            TranscriptionModelId::WhisperLargeV3Turbo
        );
        assert_eq!(settings.transcription.language, "de");
        assert_eq!(
            settings.dictation_processing.default_mode.transformations,
            ["lowercase"]
        );
        assert_eq!(
            settings.dictation_processing.modes[0].applications,
            ["Xcode"]
        );
        settings.write_to(&dir.path).unwrap();
        let persisted = fs::read_to_string(&dir.path).unwrap();
        assert!(!persisted.contains("voice_action"));
        assert!(!persisted.contains("post_processing"));
    }

    #[test]
    fn legacy_global_replacements_migrate_into_every_mode() {
        let mut settings: AppSettings = serde_json::from_str(
            r#"{"text_replacements":[{"matched_phrase":"git hub","output":"GitHub"}]}"#,
        )
        .unwrap();
        settings.dictation_processing.modes.push(DictationMode {
            name: "Messages".into(),
            ..DictationMode::default()
        });
        settings.migrate_legacy_replacements();

        assert_eq!(
            settings.dictation_processing.default_mode.replacements,
            [TextReplacement {
                matched_phrase: "git hub".into(),
                output: "GitHub".into(),
            }]
        );
        assert_eq!(
            settings.dictation_processing.modes[0].replacements,
            settings.dictation_processing.default_mode.replacements
        );
        assert!(settings.text_replacements.is_empty());
        assert!(
            !serde_json::to_string(&settings)
                .unwrap()
                .contains("text_replacements")
        );
    }

    #[test]
    fn hotkey_runtime_preserves_modifier_sides_and_key_code() {
        let binding = HotkeyBinding {
            modifiers: HotkeyModifiers {
                control: Some(ModifierSide::Left),
                option: None,
                shift: Some(ModifierSide::Right),
                command: None,
                function: true,
            },
            key: Some(HotkeyKey {
                code: 49,
                label: "Space".into(),
            }),
        };
        let runtime = binding.runtime();

        assert_eq!(runtime.modifiers, binding.modifiers);
        assert_eq!(runtime.key_code, Some(49));
    }

    #[test]
    fn modifier_sides_round_trip_and_legacy_booleans_decode_as_either() {
        let settings = AppSettings {
            dictation_hotkey: HotkeyBinding {
                modifiers: HotkeyModifiers {
                    option: Some(ModifierSide::Right),
                    command: Some(ModifierSide::Left),
                    ..Default::default()
                },
                key: Some(HotkeyKey {
                    code: 0,
                    label: "A".into(),
                }),
            },
            paste_last_hotkey: None,
            double_tap_only: true,
            ..Default::default()
        };

        let encoded = serde_json::to_string(&settings).unwrap();
        let decoded: AppSettings = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.dictation_hotkey, settings.dictation_hotkey);
        assert_eq!(decoded.paste_last_hotkey, None);
        assert!(decoded.double_tap_only);

        let legacy: HotkeyModifiers = serde_json::from_str(
            r#"{"control":false,"option":true,"shift":false,"command":false,"function":false}"#,
        )
        .unwrap();
        assert_eq!(legacy.option, Some(ModifierSide::Either));
    }

    #[test]
    fn side_constraints_can_be_removed_from_chord_modifiers() {
        let modifiers = HotkeyModifiers {
            option: Some(ModifierSide::Left),
            command: Some(ModifierSide::Right),
            function: true,
            ..Default::default()
        };

        assert_eq!(
            modifiers.without_side_constraints(),
            HotkeyModifiers {
                option: Some(ModifierSide::Either),
                command: Some(ModifierSide::Either),
                function: true,
                ..Default::default()
            }
        );
    }

    #[test]
    fn side_aware_matching_and_conflicts_share_the_same_algebra() {
        let left = HotkeyBinding {
            modifiers: HotkeyModifiers {
                option: Some(ModifierSide::Left),
                ..Default::default()
            },
            key: Some(HotkeyKey {
                code: 0,
                label: "A".into(),
            }),
        };
        let right = HotkeyBinding {
            modifiers: HotkeyModifiers {
                option: Some(ModifierSide::Right),
                ..Default::default()
            },
            key: left.key.clone(),
        };
        let either = HotkeyBinding {
            modifiers: HotkeyModifiers {
                option: Some(ModifierSide::Either),
                ..Default::default()
            },
            key: left.key.clone(),
        };

        assert!(!left.overlaps(&right));
        assert!(left.overlaps(&either));
        assert!(
            left.runtime()
                .matches_key_press(0, OPTION_KEY_MASK | LEFT_OPTION_MASK,)
        );
        assert!(
            !left
                .runtime()
                .matches_key_press(0, OPTION_KEY_MASK | RIGHT_OPTION_MASK,)
        );
        assert!(
            either
                .runtime()
                .matches_key_press(0, OPTION_KEY_MASK | RIGHT_OPTION_MASK,)
        );
    }

    #[test]
    fn runtime_side_constraints_require_the_requested_device_flag() {
        for (modifier, general, left, right) in [
            (
                "control",
                CONTROL_KEY_MASK,
                LEFT_CONTROL_MASK,
                RIGHT_CONTROL_MASK,
            ),
            (
                "option",
                OPTION_KEY_MASK,
                LEFT_OPTION_MASK,
                RIGHT_OPTION_MASK,
            ),
            ("shift", SHIFT_KEY_MASK, LEFT_SHIFT_MASK, RIGHT_SHIFT_MASK),
            (
                "command",
                COMMAND_KEY_MASK,
                LEFT_COMMAND_MASK,
                RIGHT_COMMAND_MASK,
            ),
        ] {
            for side in ["left", "right", "either"] {
                let binding: HotkeyBinding = serde_json::from_value(serde_json::json!({
                    "modifiers": { (modifier): side },
                    "key": { "code": 0, "label": "A" },
                }))
                .unwrap();
                let binding = binding.runtime();
                for (device_flags, matches) in [
                    (0, side == "either"),
                    (left, side != "right"),
                    (right, side != "left"),
                    (left | right, true),
                ] {
                    let flags = general | device_flags;
                    assert_eq!(
                        binding.required_modifiers_down(flags),
                        matches,
                        "{side:?}, flags={flags:#x}"
                    );
                    assert_eq!(
                        binding.matches_key_press(0, flags),
                        matches,
                        "{side:?}, flags={flags:#x}"
                    );
                    assert!(!binding.exact_modifiers(flags | FUNCTION_KEY_MASK));
                    assert_eq!(
                        binding.required_modifiers_down(flags | FUNCTION_KEY_MASK),
                        matches
                    );
                }
            }
        }
    }

    #[test]
    fn default_paste_hotkeys_follow_build_capabilities() {
        for hotkeys in [
            RuntimeHotkeys::default(),
            AppSettings::default().runtime_hotkeys(),
        ] {
            assert_eq!(
                hotkeys.paste_last,
                Some(HotkeyBinding::paste_last_default().runtime())
            );
            #[cfg(debug_assertions)]
            assert_eq!(
                hotkeys.paste_meeting,
                Some(HotkeyBinding::paste_meeting_default().runtime())
            );
            #[cfg(not(debug_assertions))]
            assert_eq!(hotkeys.paste_meeting, None);
        }
    }
}
