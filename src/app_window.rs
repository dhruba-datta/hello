use std::cell::RefCell;
use std::path::PathBuf;
use std::process::Command as ProcessCommand;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread;
use std::time::{Duration, Instant};

use crate::desktop_ui::{rgb, rgba};
use gpui::{
    AnyElement, App, Bounds, Context, Div, Entity, FocusHandle, Focusable, FontWeight, IntoElement,
    KeyDownEvent, Modifiers as GpuiModifiers, ModifiersChangedEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, PathPromptOptions, Pixels, Point, Render, ScrollHandle, SharedString, Size,
    Subscription, Timer, TitlebarOptions, Window, WindowBounds, WindowHandle, WindowOptions,
    actions, deferred, div, img, linear_color_stop, linear_gradient, prelude::*, px, relative,
    size,
};

use crate::app_settings::{
    AppSettings, BanglaDigits, ColorTheme, DictationMode, HotkeyBinding, HotkeyKey,
    HotkeyModifiers, IndicatorAlignment, IndicatorPosition, IndicatorStyle, LanguageRouting,
    MeetingAudioRetention, ModifierSide, RecordingAudioBehavior, SmartEditing, TextReplacement,
};
use crate::application_catalog::InstalledApplication;
use crate::commands::{CommandConfig, CommandInfo, CommandScope};
use crate::desktop_activity::DesktopActivity;
use crate::desktop_transcription_picker::{
    ModelDeletion, TranscriptionPickerDelegate, TranscriptionPickerModel,
    TranscriptionPickerProgress, TranscriptionPickerStatus, TranscriptionPickerView,
    render_transcription_picker as render_shared_transcription_picker,
    transcription_selection_is_active,
};
use crate::desktop_ui::{
    ACCENT, ACCENT_SOFT, ACCENT_SURFACE, CANVAS, CONTROL_HEIGHT, DANGER_BORDER, DANGER_SURFACE,
    FAINT, Glyph, LINE, MUTED, NEGATIVE, NavigationIcon, ON_ACCENT, PANE_CONTENT_WIDTH,
    PANE_LIST_WIDTH, PANEL_RADIUS, POPOVER, POSITIVE, POSITIVE_SURFACE, SECTION_GAP,
    SIDEBAR_PANEL_WIDTH, SIDEBAR_WIDTH, SURFACE, SURFACE_HOVER, SURFACE_SELECTED, TEXT, TEXT_SOFT,
    TINT_BLUE, TINT_GRAY, TINT_GREEN, TINT_INDIGO, TINT_ORANGE, TINT_PINK, TINT_PURPLE, TINT_TEAL,
    canvas_button, chip, compact_button, compact_header_plus_button, compact_panel,
    compact_panel_header, compact_plus_button, disclosure_button, empty_message, error_message,
    glyph, glyph_badge, glyph_button, group_heading, header_button, hint, hint_text,
    hotkey_keycaps, icon_chip, icon_label, list_row, listener_status, menu_item, mix_color,
    navigation_item, page_row, pane_body, pane_content, pane_header, pane_header_with_action,
    pane_header_with_subtitle, pane_list, panel_title, round_row, section_label, segmented_control,
    segmented_item, settings_copy, settings_panel, settings_row, settings_section_label,
    sidebar_frame, sidebar_icon_button, sliding_segmented_control, sliding_segmented_item, tinted,
    toggle, tone, window_frame,
};
use crate::developer_control::DeveloperPane;
use crate::dictation_indicator::{DictationIndicatorEvent, DictationIndicatorSender, HudTuning};
use crate::dictionary::{Dictionary, DictionaryEntry};
use crate::events::{
    CommandOutcome, DictationPhase, EventReader, TranscriptPhase, VoiceEvent, VoiceState, now_ms,
};
use crate::history::{History, HistoryEntry, HistoryInsights, HistoryKind, HistoryRetention};
use crate::login_item::{LoginItemRequest, LoginItemResponse, LoginItemStatus, LoginItemWorker};
use crate::meeting::{self, MeetingManifest, MeetingRequest, MeetingStatus};
use crate::meeting_summary::MeetingSummary;
use crate::onboarding::{
    PermissionAction, PermissionKind, PermissionState, PermissionWarning, SetupStatus,
};
use crate::personal_commands::{HostState, StatusContext, StatusSnapshot, StatusTransformation};
use crate::recognition::CommandModelStatus;
use crate::settings_search::SearchEntry;
use crate::text_input::{
    Changed as TextChanged, Dismissed as TextDismissed, Navigate as TextNavigate,
    Submitted as TextSubmitted, TextInput,
};
use crate::transcription_models::{
    ModelDefinition, ModelRuntime, TranscriptionModelId, TranscriptionSelection, definition,
    language_name, validate,
};
use crate::transcription_preparation::{PreparationStatus, TranscriptionPreparation};

const WINDOW_WIDTH: f32 = 1040.0;
const WINDOW_HEIGHT: f32 = 700.0;
const MINIMUM_WIDTH: f32 = 860.0;
/// Low enough for a small screen, high enough for the whole sidebar.
const MINIMUM_HEIGHT: f32 = 620.0;
const HOTKEY_MIN_WIDTH: f32 = 148.0;
const HOTKEY_SIDE_SELECTOR_WIDTH: f32 = 116.0;
const PERMISSION_REFRESH_INTERVAL: Duration = Duration::from_secs(5);
const ACTIVITY_LIMIT: usize = 100;

fn sidebar_update_button(
    status: crate::sparkle::UpdateStatus,
    preview: bool,
) -> Option<gpui::Stateful<Div>> {
    (status == crate::sparkle::UpdateStatus::UpdateAvailable).then(|| {
        div()
            .id("check-for-updates-sidebar")
            .h(px(30.0))
            .px_3()
            .flex()
            .items_center()
            .rounded_sm()
            .text_size(px(12.0))
            .flex_none()
            .bg(rgb(ACCENT))
            .text_color(rgb(ON_ACCENT))
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .hover(|button| button.bg(mix_color(rgb(ACCENT), rgb(TEXT), 0.12)))
            .child(icon_label(Glyph::Download, ON_ACCENT, "Update"))
            .on_click(move |_, window, cx| {
                if !preview {
                    window.dispatch_action(Box::new(CheckForUpdates), cx);
                    window.refresh();
                }
            })
    })
}

/// General → About: check for updates by hand. Hidden when updates are off or
/// the updater could not start (for example outside the packaged app).
fn about_update_button(
    status: crate::sparkle::UpdateStatus,
    preview: bool,
) -> Option<gpui::Stateful<Div>> {
    use crate::sparkle::UpdateStatus;
    if !preview && (crate::sparkle::updates_managed() || status == UpdateStatus::Unavailable) {
        return None;
    }
    let label = match status {
        UpdateStatus::Checking => "Checking…",
        UpdateStatus::UpToDate => "Hello is up to date",
        UpdateStatus::UpdateAvailable => "Install update",
        UpdateStatus::Idle | UpdateStatus::Unavailable => "Check for Updates",
    };
    let available = status == UpdateStatus::UpdateAvailable;
    let icon = match status {
        UpdateStatus::UpdateAvailable => Glyph::Download,
        UpdateStatus::UpToDate => Glyph::Check,
        _ => Glyph::Redo,
    };
    let color = if available { ON_ACCENT } else { TEXT_SOFT };
    let button = compact_button(icon_label(icon, color, label))
        .id("check-for-updates-about")
        .bg(tone(SURFACE_HOVER))
        .cursor_pointer()
        .on_click(move |_, window, cx| {
            if !preview {
                window.dispatch_action(Box::new(CheckForUpdates), cx);
                window.refresh();
            }
        });
    Some(if available {
        button.bg(rgb(ACCENT)).text_color(rgb(ON_ACCENT))
    } else {
        button
    })
}

/// A popup menu that closes on a mouse press outside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuKey {
    Microphone,
    HistoryRetention,
    HistoryApps,
    MeetingRetention,
    HomeRow(u64),
    Meeting,
    Shortcut(HotkeyKind),
}

fn click_closed_menu(
    dismissed: Option<(MenuKey, Point<Pixels>)>,
    menu: MenuKey,
    event: &gpui::ClickEvent,
) -> bool {
    match (dismissed, event) {
        (Some((closed, at)), gpui::ClickEvent::Mouse(click)) => {
            closed == menu && click.down.position == at
        }
        _ => false,
    }
}

/// The microphone menu is deferred above the settings panel and occludes
/// everything beneath it, so hovering or choosing a device never reaches the
/// controls under the menu. A mouse-down anywhere else dismisses it.
fn microphone_picker_menu(
    choices: Vec<Option<String>>,
    selected: Option<String>,
    error: Option<String>,
    choose: impl Fn(&Option<String>, &mut Window, &mut App) + 'static,
    dismiss: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    let choose = Rc::new(choose);
    div()
        .id("microphone-picker")
        .debug_selector(|| "microphone-picker".into())
        .absolute()
        .top(px(CONTROL_HEIGHT + 4.0))
        .right_0()
        .w(px(220.0))
        .max_h(px(240.0))
        .p_2()
        .overflow_y_scroll()
        .rounded(px(12.0))
        .border_1()
        .border_color(rgba(0xffffff1f))
        .bg(rgb(POPOVER))
        .shadow_lg()
        .occlude()
        .on_mouse_down_out(dismiss)
        .children(choices.into_iter().enumerate().map(|(index, device)| {
            let is_selected = selected == device;
            let label = device.clone().unwrap_or_else(|| "Automatic".into());
            let choose = choose.clone();
            div()
                .id(("microphone-choice", index))
                .debug_selector(move || format!("microphone-choice-{index}"))
                .w_full()
                .h(px(34.0))
                .px_3()
                .flex()
                .items_center()
                .justify_between()
                .rounded_sm()
                .text_size(px(12.0))
                .text_color(if is_selected {
                    rgb(TEXT)
                } else {
                    rgb(TEXT_SOFT)
                })
                .when(is_selected, |row| row.bg(tone(SURFACE_SELECTED)))
                .hover(|row| row.bg(tone(SURFACE_HOVER)))
                .child(label)
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    choose(&device, window, cx);
                })
        }))
        .when_some(error, |picker, error| {
            picker.child(
                div()
                    .px_3()
                    .pt_2()
                    .text_size(px(11.0))
                    .text_color(rgb(NEGATIVE))
                    .child(error),
            )
        })
}

#[cfg(test)]
fn settings_pane(content: Div) -> AnyElement {
    settings_pane_titled("Settings", "settings-scroll", content)
}

/// Preview only: how far to scroll settings pages down, so a screenshot can show the end
/// of a long page. Always 0 in the app.
static PREVIEW_SCROLL: AtomicU32 = AtomicU32::new(0);

fn settings_pane_titled(title: &'static str, scroll_id: &'static str, content: Div) -> AnyElement {
    let preview_scroll = PREVIEW_SCROLL.load(Ordering::Relaxed) as f32;
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(pane_header(title))
        .child(
            div()
                .id(scroll_id)
                .flex_1()
                .overflow_y_scroll()
                .px_8()
                .pt_1()
                .pb_7()
                .child(
                    div()
                        .w_full()
                        .mt(px(-preview_scroll))
                        .flex()
                        .justify_center()
                        .child(
                            content
                                .w_full()
                                .max_w(px(PANE_CONTENT_WIDTH))
                                .min_w_0()
                                .relative()
                                .debug_selector(|| "settings-content".into()),
                        ),
                ),
        )
        .into_any_element()
}

actions!(
    hello,
    [
        CloseWindow,
        CheckForUpdates,
        IndicatorAtBottom,
        IndicatorAtTop,
        IndicatorAlignLeft,
        IndicatorAlignCenter,
        IndicatorAlignRight,
        IndicatorStyleClassic,
        IndicatorStyleDots,
        IndicatorStyleLine,
        IndicatorStyleOrb,
        IndicatorStyleWave,
        IndicatorStylePulse,
        IndicatorStyleEqualizer,
        IndicatorStyleSpectrum,
        IndicatorStyleTwin,
        IndicatorStyleMeter,
        IndicatorStylePixels,
        IndicatorStyleRipple,
        IndicatorStyleHalo,
        IndicatorStyleBlob,
        IndicatorStyleComet,
        IndicatorStyleDot,
        IndicatorStyleAurora,
        LanguageAuto,
        LanguageBangla,
        LanguageEnglish,
        PasteLastDictation,
        RetryCommands,
        ShowAppearance,
        ShowGeneral,
        ShowProfile,
        ShowHome,
        ShowSounds,
        HideApplication,
        MinimizeWindow,
        ZoomWindow,
        QuitApplication,
        ShowCommands,
        ShowDictionary,
        ShowHistory,
        ShowModes,
        ShowNotetaker,
        StartMeetingNotes,
        StopMeetingNotes,
        ToggleMeetingDetection,
        ShowSettings,
        ShowTyping,
        ToggleFullscreen,
    ]
);

/// Opens the app shell, or focuses and refreshes an existing shell window.
#[allow(clippy::too_many_arguments)]
pub fn open_or_focus(
    app_window: &Rc<RefCell<Option<WindowHandle<AppWindow>>>>,
    event_path: PathBuf,
    commands: CommandConfig,
    meeting_requests: SyncSender<MeetingRequest>,
    indicator: DictationIndicatorSender,
    recognition_start: Option<SyncSender<()>>,
    history: Option<History>,
    cx: &mut App,
) -> gpui::Result<WindowHandle<AppWindow>> {
    if let Some(handle) = app_window.borrow().as_ref().copied()
        && handle
            .update(cx, |this, window, cx| {
                if this.event_reader.path() != event_path {
                    this.event_reader = EventReader::open(event_path.clone());
                }
                this.meeting_requests = meeting_requests.clone();
                this.indicator = indicator.clone();
                this.recognition_start = recognition_start.clone();
                this.history = history.clone();
                this.refresh(cx);
                window.activate_window();
            })
            .is_ok()
    {
        cx.activate(true);
        return Ok(handle);
    }

    open_new(
        app_window,
        event_path,
        commands,
        meeting_requests,
        indicator,
        recognition_start,
        history,
        None,
        cx,
    )
}

/// Commit through the live editor when present, preserving its unsaved settings.
/// Quiet startup does not require creating or focusing a Settings window.
pub fn commit_transcription_selection(
    app_window: &Rc<RefCell<Option<WindowHandle<AppWindow>>>>,
    selection: TranscriptionSelection,
    cx: &mut App,
) -> Result<AppSettings, String> {
    let handle = app_window.borrow().as_ref().copied();
    if let Some(handle) = handle
        && let Ok(result) = handle.update(cx, |this, _, cx| {
            this.apply_transcription_selection(selection.clone(), cx)?;
            cx.notify();
            Ok(this.settings.clone())
        })
    {
        return result;
    }
    let mut settings = AppSettings::load().map_err(|error| error.to_string())?;
    settings
        .save_transcription(selection)
        .map_err(|error| error.to_string())?;
    Ok(settings)
}

pub fn menu_transcription_selection(
    app_window: &Rc<RefCell<Option<WindowHandle<AppWindow>>>>,
    model: TranscriptionModelId,
    fallback: &AppSettings,
    cx: &mut App,
) -> TranscriptionSelection {
    let handle = app_window.borrow().as_ref().copied();
    handle
        .and_then(|handle| {
            handle
                .update(cx, |this, _, _| {
                    this.settings.transcription_for_model(model)
                })
                .ok()
        })
        .unwrap_or_else(|| fallback.transcription_for_model(model))
}

/// The open window's settings, the freshest copy when it exists.
pub fn current_settings(
    app_window: &Rc<RefCell<Option<WindowHandle<AppWindow>>>>,
    cx: &mut App,
) -> Option<AppSettings> {
    let handle = app_window.borrow().as_ref().copied()?;
    handle.update(cx, |this, _, _| this.settings.clone()).ok()
}

/// Applies a menu-bar settings change through the window when it exists so
/// its controls stay in sync, else straight to disk.
pub fn apply_menu_settings(
    app_window: &Rc<RefCell<Option<WindowHandle<AppWindow>>>>,
    cx: &mut App,
    update: impl Fn(&mut AppSettings),
) {
    let handle = app_window.borrow().as_ref().copied();
    if let Some(handle) = handle
        && handle
            .update(cx, |this, _, cx| {
                if this.update_settings(cx, &update) {
                    this.sync_menu_controls();
                }
            })
            .is_ok()
    {
        return;
    }
    let result = AppSettings::load().and_then(|mut settings| {
        update(&mut settings);
        settings.save()
    });
    if let Err(error) = result {
        tracing::error!(%error, "could not save menu bar setting");
    }
}

/// Menu bar language choice: switches the second language on when needed.
pub fn menu_choose_language(
    app_window: &Rc<RefCell<Option<WindowHandle<AppWindow>>>>,
    routing: LanguageRouting,
    cx: &mut App,
) {
    let handle = app_window.borrow().as_ref().copied();
    if let Some(handle) = handle
        && handle
            .update(cx, |this, _, cx| this.choose_language(routing, cx))
            .is_ok()
    {
        return;
    }
    apply_menu_settings(app_window, cx, |settings| {
        settings.multilingual.enabled = true;
        settings.multilingual.routing = routing;
    });
}

pub fn refresh_transcription_menu(
    app_window: &Rc<RefCell<Option<WindowHandle<AppWindow>>>>,
    fallback: &AppSettings,
    status: &PreparationStatus,
    cx: &mut App,
) {
    let handle = app_window.borrow().as_ref().copied();
    if handle.is_some_and(|handle| {
        handle
            .update(cx, |this, _, _| {
                crate::status_item::update_transcription(&this.settings, status);
            })
            .is_ok()
    }) {
        return;
    }
    crate::status_item::update_transcription(fallback, status);
}

pub fn open_preview(
    app_window: &Rc<RefCell<Option<WindowHandle<AppWindow>>>>,
    event_path: PathBuf,
    commands: CommandConfig,
    meeting_requests: SyncSender<MeetingRequest>,
    indicator: DictationIndicatorSender,
    preview: AppWindowPreview,
    cx: &mut App,
) -> gpui::Result<WindowHandle<AppWindow>> {
    if let Some(handle) = app_window.borrow().as_ref().copied()
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        cx.activate(true);
        return Ok(handle);
    }
    open_new(
        app_window,
        event_path,
        commands,
        meeting_requests,
        indicator,
        None,
        None,
        Some(preview),
        cx,
    )
}

#[allow(clippy::too_many_arguments)]
/// Height of the strip at the top of the window that acts as the title bar.
const TITLE_BAR_HEIGHT: f32 = 28.0;
/// Space above a page. Its buttons stay below the title bar strip.
const PAGE_TOP: f32 = 12.0;
/// Puts the title of a page without a header where the other pages have theirs.
const PAGE_TITLE_TOP: f32 = 14.0;
/// Height of the profile row at the bottom of the sidebar.
const SIDEBAR_FOOTER_HEIGHT: f32 = 36.0;
/// Room for the name there, between the avatar and the Help and Settings buttons.
const SIDEBAR_NAME_WIDTH: f32 = 82.0;

fn open_new(
    app_window: &Rc<RefCell<Option<WindowHandle<AppWindow>>>>,
    event_path: PathBuf,
    commands: CommandConfig,
    meeting_requests: SyncSender<MeetingRequest>,
    indicator: DictationIndicatorSender,
    recognition_start: Option<SyncSender<()>>,
    history: Option<History>,
    preview: Option<AppWindowPreview>,
    cx: &mut App,
) -> gpui::Result<WindowHandle<AppWindow>> {
    let preview_mode = preview.is_some();
    let bounds = Bounds::centered(None, size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), cx);
    let handle = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Hello".into()),
                appears_transparent: true,
                // Inside the raised sidebar panel.
                traffic_light_position: Some(gpui::point(px(20.0), px(20.0))),
                ..Default::default()
            }),
            is_resizable: !preview_mode,
            is_minimizable: true,
            window_min_size: Some(size(px(MINIMUM_WIDTH), px(MINIMUM_HEIGHT))),
            tabbing_identifier: preview_mode.then(|| "hello-preview".into()),
            ..Default::default()
        },
        |window, cx| {
            cx.new(|cx| {
                AppWindow::new(
                    event_path,
                    commands,
                    meeting_requests,
                    indicator,
                    recognition_start,
                    history,
                    preview,
                    window,
                    cx,
                )
            })
        },
    )?;
    *app_window.borrow_mut() = Some(handle);
    cx.activate(true);
    Ok(handle)
}

#[derive(Clone, Copy)]
pub enum PreviewModelState {
    Actual,
    Installed,
    Missing,
    Downloading,
    Error,
}

#[derive(Clone)]
pub struct AppWindowPreview {
    pub pane: DeveloperPane,
    pub transcription_picker: Option<(String, PreviewModelState)>,
    pub onboarding: bool,
    pub confirm_model_deletion: bool,
    pub open_transformation_picker: bool,
    pub select_global_mode: bool,
    pub permissions_missing: bool,
    pub model_missing: bool,
    pub command_model_missing: bool,
    pub open_history_retention: bool,
    pub confirm_release_microphone: bool,
    pub update_available: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Pane {
    #[default]
    Home,
    HudLab,
    Meetings,
    Commands,
    Dictionary,
    Snippets,
    Transforms,
    Typing,
    Activity,
    History,
    Modes,
    Settings,
    Advanced,
    General,
    Appearance,
    Sounds,
    Profile,
    Account,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HudDemoState {
    Recording,
    Transcribing,
    Processing,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HudControl {
    LineCount,
    Curvature,
    Speed,
    Blur,
    Glow,
    Depth,
    LightAngle,
    Outline,
}

const HUD_MAX_SPEED: f32 = 24.0;

impl Pane {
    fn on_reopen(self, status: SetupStatus) -> Self {
        if crate::onboarding::permission_warnings(status).is_empty() {
            self
        } else {
            Self::Settings
        }
    }

    const ALL: [Self; 18] = [
        Self::Home,
        Self::Meetings,
        Self::History,
        Self::Profile,
        Self::Dictionary,
        Self::Snippets,
        Self::Modes,
        Self::Transforms,
        Self::Typing,
        Self::Commands,
        Self::General,
        Self::Settings,
        Self::Appearance,
        Self::Sounds,
        Self::Advanced,
        Self::Account,
        Self::HudLab,
        Self::Activity,
    ];

    /// The sidebar page this one belongs to: Snippets is a tab of Dictionary, and Typing
    /// suggestions a tab of Writing.
    fn sidebar_page(self) -> Self {
        match self {
            Self::Snippets => Self::Dictionary,
            Self::Typing => Self::Transforms,
            page => page,
        }
    }

    /// Settings pages open in the Settings sheet over the last page instead of in the
    /// sidebar.
    fn is_sheet(self) -> bool {
        matches!(
            self,
            Self::General
                | Self::Settings
                | Self::Appearance
                | Self::Sounds
                | Self::Advanced
                | Self::Account
        )
    }

    /// The Settings sheet's tabs, in order, with the heading each starts (if any).
    const SHEET_TABS: [(Self, Option<&'static str>); 6] = [
        (Self::General, Some("Settings")),
        (Self::Settings, None),
        (Self::Appearance, None),
        (Self::Sounds, None),
        (Self::Advanced, None),
        (Self::Account, Some("Account")),
    ];

    fn all(developer_features: bool) -> Vec<Self> {
        Self::ALL
            .into_iter()
            .filter(|pane| match pane {
                Self::Home
                | Self::Profile
                | Self::General
                | Self::Settings
                | Self::Advanced
                | Self::Typing
                | Self::Appearance
                | Self::Sounds
                | Self::Modes
                | Self::Commands
                | Self::Dictionary
                | Self::Snippets
                | Self::Transforms
                | Self::Account
                | Self::History => true,
                Self::Meetings => crate::MEETINGS_ENABLED,
                Self::HudLab | Self::Activity => developer_features,
            })
            .collect()
    }

    fn label(self) -> &'static str {
        match self {
            Self::HudLab => "HUD Lab",
            Self::Meetings => "Notetaker",
            Self::Commands => "Voice commands",
            Self::Dictionary => "Dictionary",
            Self::Snippets => "Snippets",
            Self::Transforms => "Transforms",
            Self::Activity => "Activity",
            Self::History => "History",
            Self::Modes => "Modes",
            Self::Settings => "Dictation",
            Self::Advanced => "Advanced",
            Self::Typing => "Typing suggestions",
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Sounds => "Sounds",
            Self::Home => "Home",
            Self::Profile => "Insights",
            Self::Account => "Account",
        }
    }

    /// The name and icon in the sidebar. Transforms stands for the whole Writing page.
    fn sidebar_item(self) -> (&'static str, NavigationIcon) {
        match self {
            Self::Transforms => ("Writing", NavigationIcon::Writing),
            page => (page.label(), page.icon()),
        }
    }

    /// The sidebar heading each pane is listed under, if any.
    fn group(self) -> &'static str {
        match self {
            Self::Home | Self::Meetings | Self::History | Self::Profile => "Overview",
            Self::Dictionary | Self::Snippets | Self::Modes => "Your words",
            Self::Transforms | Self::Typing | Self::Commands => "Tools",
            Self::HudLab | Self::Activity => "Developer",
            _ => "",
        }
    }

    fn icon(self) -> NavigationIcon {
        match self {
            Self::Settings => NavigationIcon::Settings,
            Self::Advanced => NavigationIcon::Advanced,
            Self::Typing => NavigationIcon::Typing,
            Self::General => NavigationIcon::General,
            Self::Appearance => NavigationIcon::Appearance,
            Self::Sounds => NavigationIcon::Sounds,
            Self::Home => NavigationIcon::Home,
            Self::Profile => NavigationIcon::Insights,
            Self::Account => NavigationIcon::Account,
            Self::Modes => NavigationIcon::Modes,
            Self::History => NavigationIcon::History,
            Self::Commands => NavigationIcon::Commands,
            Self::Dictionary => NavigationIcon::Dictionary,
            Self::Snippets => NavigationIcon::Snippets,
            Self::Transforms => NavigationIcon::Transforms,
            Self::Meetings => NavigationIcon::Meetings,
            Self::Activity => NavigationIcon::Activity,
            Self::HudLab => NavigationIcon::HudLab,
        }
    }

    fn from_developer(pane: DeveloperPane) -> Self {
        match pane {
            DeveloperPane::Settings => Self::Settings,
            DeveloperPane::Advanced => Self::Advanced,
            DeveloperPane::General => Self::General,
            DeveloperPane::Appearance => Self::Appearance,
            DeveloperPane::Sounds => Self::Sounds,
            DeveloperPane::Home => Self::Home,
            DeveloperPane::Profile => Self::Profile,
            DeveloperPane::Account => Self::Account,
            DeveloperPane::Modes => Self::Modes,
            DeveloperPane::History => Self::History,
            DeveloperPane::HudLab => Self::HudLab,
            DeveloperPane::Commands => Self::Commands,
            DeveloperPane::Dictionary => Self::Dictionary,
            DeveloperPane::Snippets => Self::Snippets,
            DeveloperPane::Transforms => Self::Transforms,
            DeveloperPane::Typing => Self::Typing,
            DeveloperPane::Meetings => Self::Meetings,
            DeveloperPane::Activity => Self::Activity,
        }
    }

    fn developer(self) -> DeveloperPane {
        match self {
            Self::Settings => DeveloperPane::Settings,
            Self::Advanced => DeveloperPane::Advanced,
            Self::General => DeveloperPane::General,
            Self::Appearance => DeveloperPane::Appearance,
            Self::Sounds => DeveloperPane::Sounds,
            Self::Home => DeveloperPane::Home,
            Self::Profile => DeveloperPane::Profile,
            Self::Account => DeveloperPane::Account,
            Self::Modes => DeveloperPane::Modes,
            Self::History => DeveloperPane::History,
            Self::HudLab => DeveloperPane::HudLab,
            Self::Commands => DeveloperPane::Commands,
            Self::Dictionary => DeveloperPane::Dictionary,
            Self::Snippets => DeveloperPane::Snippets,
            Self::Transforms => DeveloperPane::Transforms,
            Self::Typing => DeveloperPane::Typing,
            Self::Meetings => DeveloperPane::Meetings,
            Self::Activity => DeveloperPane::Activity,
        }
    }
}

#[derive(Clone)]
struct CatalogCommand {
    task: String,
    scope: CommandScope,
    phrase: String,
    aliases: Vec<String>,
    description: String,
    id: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PersonalWorkspaceState {
    Missing,
    Creating,
    Ready,
    Error,
}

fn personal_workspace_state(
    config_exists: bool,
    creating: bool,
    status: &StatusSnapshot,
) -> PersonalWorkspaceState {
    if creating {
        PersonalWorkspaceState::Creating
    } else if config_exists {
        if status.host_state == HostState::Unavailable && status.active_generation.is_none() {
            PersonalWorkspaceState::Error
        } else {
            PersonalWorkspaceState::Ready
        }
    } else {
        PersonalWorkspaceState::Missing
    }
}

#[derive(Clone, PartialEq)]
struct TranscriptLine {
    speaker: meeting::MeetingSource,
    /// Which of the other people spoke (speakers.json), when known.
    speaker_id: Option<u32>,
    name: String,
    at: String,
    text: String,
    pause_before_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MeetingTab {
    Transcript,
    Overview,
    Notes,
    Summary,
}

#[derive(Clone)]
enum MeetingTranscript {
    Empty,
    Loaded(Vec<TranscriptLine>),
    Unavailable(String),
}

struct ToggleSpring {
    position: f32,
    velocity: f32,
    target: f32,
    last_frame: Instant,
}

struct ProcessingInput {
    entity: Entity<TextInput>,
    _subscriptions: Vec<Subscription>,
}

struct ModeInputs {
    name: ProcessingInput,
    browser_hosts: ProcessingInput,
    replacements: Vec<ReplacementInputs>,
}

struct ModeEditor {
    // Authoritative editor draft; AppSettings receives a projection only when
    // constructing a save candidate, never by keeping parallel indices in sync.
    settings: DictationMode,
    inputs: ModeInputs,
}

struct ModeEditors {
    default_mode: ModeEditor,
    modes: Vec<ModeEditor>,
}

impl ModeEditors {
    fn project(&self, settings: &mut AppSettings) {
        settings.dictation_processing.default_mode = self.default_mode.settings.clone();
        settings.dictation_processing.modes =
            self.modes.iter().map(|row| row.settings.clone()).collect();
    }
}

struct ReplacementInputs {
    matched_phrase: ProcessingInput,
    output: ProcessingInput,
}

/// The Dictionary page: the saved entries and the add/edit form.
struct DictionaryEditor {
    dictionary: Dictionary,
    /// The file as this page last read or saved it.
    saved: Dictionary,
    error: Option<String>,
    search: ProcessingInput,
    phrase: ProcessingInput,
    heard_as: ProcessingInput,
    body: ProcessingInput,
    snippet: bool,
    snippet_toggle: ToggleSpring,
    /// The form is open; `editing` is the entry it changes, else it adds one.
    form_open: bool,
    editing: Option<usize>,
    /// Shown under the form when Save was pressed with a missing field.
    form_error: Option<&'static str>,
    /// Which words the Dictionary page lists.
    tab: DictionaryTab,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum DictionaryTab {
    #[default]
    All,
    Learned,
}

#[derive(Clone)]
struct TransformationDrag {
    selection: ModeSelection,
    id: String,
    name: String,
    position: Point<Pixels>,
}

impl TransformationDrag {
    fn at(mut self, position: Point<Pixels>) -> Self {
        self.position = position;
        self
    }
}

impl Render for TransformationDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .pl(self.position.x - px(90.0))
            .pt(self.position.y - px(17.0))
            .child(
                div()
                    .w(px(180.0))
                    .h(px(34.0))
                    .px_3()
                    .flex()
                    .items_center()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(rgb(0x505050))
                    .bg(tone(SURFACE_SELECTED))
                    .text_size(px(11.0))
                    .text_color(rgb(TEXT))
                    .child(self.name.clone()),
            )
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ModeSelection {
    Default,
    Custom(usize),
}

enum ApplicationCatalogState {
    Loading,
    Loaded(Vec<InstalledApplication>),
}

impl ApplicationCatalogState {
    fn application_named(&self, name: &str) -> Option<&InstalledApplication> {
        let Self::Loaded(applications) = self else {
            return None;
        };
        applications
            .iter()
            .find(|application| application.name == name)
    }
}

/// A helper model download started from the Languages settings.
/// The AI polish model being fetched in the background.
/// "Polish again" on one History entry: running, then its result.
/// A question about a meeting and, once the model replies, its answer.
struct MeetingQuestion {
    question: String,
    answer: Option<std::result::Result<String, String>>,
}

struct HistoryRepolish {
    id: u64,
    running: Option<Receiver<std::result::Result<String, String>>>,
    result: Option<std::result::Result<String, String>>,
}

struct PolishDownload {
    bytes: Arc<AtomicU64>,
    canceled: Arc<AtomicBool>,
    done: Receiver<std::result::Result<(), String>>,
}

struct LanguageDownload {
    model: TranscriptionModelId,
    bytes: Arc<AtomicU64>,
    done: Receiver<std::result::Result<(), String>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HotkeyKind {
    Dictation,
    PasteLast,
    MeetingNotes,
}

fn set_hotkey_binding(settings: &mut AppSettings, kind: HotkeyKind, binding: HotkeyBinding) {
    match kind {
        HotkeyKind::Dictation => {
            if binding.key.is_none() {
                settings.double_tap_only = false;
            }
            settings.dictation_hotkey = binding;
        }
        HotkeyKind::PasteLast => settings.paste_last_hotkey = Some(binding),
        HotkeyKind::MeetingNotes => settings.meeting_notes_hotkey = Some(binding),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MicrophonePolicyChange {
    SetCommands(bool),
    SetReleaseWhileIdle(bool),
    KeepReadyAndEnableCommands,
    DisableCommandsAndRelease,
}

enum HotkeyCaptureState {
    Idle,
    Listening {
        kind: HotkeyKind,
        modifiers: HotkeyModifiers,
        message: Option<&'static str>,
        started_at: Instant,
    },
    Saved {
        kind: HotkeyKind,
        saved_at: Instant,
    },
}

impl HotkeyCaptureState {
    fn is_listening(&self) -> bool {
        matches!(self, Self::Listening { .. })
    }
}

impl ToggleSpring {
    fn new(enabled: bool) -> Self {
        let position = if enabled { 1.0 } else { 0.0 };
        Self::at(position)
    }

    fn at(position: f32) -> Self {
        Self {
            position,
            velocity: 0.0,
            target: position,
            last_frame: Instant::now(),
        }
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.set_target(if enabled { 1.0 } else { 0.0 });
    }

    fn set_target(&mut self, target: f32) {
        if self.target == target {
            return;
        }
        self.target = target;
        self.last_frame = Instant::now();
    }

    fn advance(&mut self, elapsed: Duration) {
        /// Critically damped spring stiffness in rad/s; higher settles faster.
        const STIFFNESS: f32 = 40.0;
        let mut remaining = elapsed.as_secs_f32().min(0.1);
        while remaining > 0.0 {
            let dt = remaining.min(1.0 / 240.0);
            let acceleration = -STIFFNESS.powi(2) * (self.position - self.target)
                - 2.0 * STIFFNESS * self.velocity;
            self.velocity += acceleration * dt;
            self.position += self.velocity * dt;
            remaining -= dt;
        }
        if self.is_settled() {
            self.position = self.target;
            self.velocity = 0.0;
        }
    }

    fn render_position(&mut self, window: &mut Window) -> f32 {
        let now = Instant::now();
        self.advance(now.duration_since(self.last_frame));
        self.last_frame = now;
        if !self.is_settled() {
            window.request_animation_frame();
        }
        self.position
    }

    fn is_settled(&self) -> bool {
        (self.position - self.target).abs() < 0.001 && self.velocity.abs() < 0.01
    }

    fn enabled(&self) -> bool {
        self.target >= 0.5
    }
}

/// Root GPUI entity for the production app shell.
pub struct AppWindow {
    preview: bool,
    pane: Pane,
    event_reader: EventReader,
    activity: DesktopActivity,
    meeting_requests: SyncSender<MeetingRequest>,
    indicator: DictationIndicatorSender,
    hud_tuning: HudTuning,
    hud_demo: HudDemoState,
    hud_queued: usize,
    hud_dragging: Option<HudControl>,
    hud_copied: bool,
    recognition_start: Option<SyncSender<()>>,
    setup_status: SetupStatus,
    setup_visible: bool,
    onboarding_completed: bool,
    permission_refresh_at: Instant,
    settings: AppSettings,
    settings_load_error: Option<String>,
    #[cfg(test)]
    settings_save_override: Option<fn(&AppSettings) -> color_eyre::Result<()>>,
    microphone_devices: Vec<String>,
    microphone_picker_open: bool,
    microphone_picker_error: Option<String>,
    launch_at_login_status: Option<LoginItemStatus>,
    login_item_worker: Option<LoginItemWorker>,
    launch_at_login_error: Option<String>,
    launch_at_login_toggle: ToggleSpring,
    update_status: crate::sparkle::UpdateStatus,
    update_status_changed_at: Instant,
    commands_toggle: ToggleSpring,
    command_model_status: CommandModelStatus,
    release_microphone_toggle: ToggleSpring,
    pending_microphone_policy: Option<MicrophonePolicyChange>,
    double_tap_toggle: ToggleSpring,
    double_tap_only_visibility: ToggleSpring,
    dock_icon_toggle: ToggleSpring,
    multilingual_toggle: ToggleSpring,
    language_download: Option<LanguageDownload>,
    language_download_error: Option<String>,
    sound_volume_spring: ToggleSpring,
    recording_audio_spring: ToggleSpring,
    indicator_position_spring: ToggleSpring,
    indicator_alignment_spring: ToggleSpring,
    theme_spring: ToggleSpring,
    menu_bar_icon_toggle: ToggleSpring,
    typing_suggest_toggle: ToggleSpring,
    typing_learn_toggle: ToggleSpring,
    typing_grammar_toggle: ToggleSpring,
    typing_finish_toggle: ToggleSpring,
    typing_forget_armed: bool,
    profile_name: ProcessingInput,
    appearance_clock: Instant,
    smart_editing_toggles: [ToggleSpring; SMART_EDITING_ROWS.len()],
    bangla_digits_spring: ToggleSpring,
    polish_toggle: ToggleSpring,
    polish_length_spring: ToggleSpring,
    polish_style_spring: ToggleSpring,
    polish_ready_spring: ToggleSpring,
    history_copied_original: Option<u64>,
    mcp_setup_copied: bool,
    polish_download: Option<PolishDownload>,
    polish_download_error: Option<String>,
    transcription_hints: ProcessingInput,
    transcription_picker_language: Option<String>,
    transcription_status: PreparationStatus,
    transcription_preparation: TranscriptionPreparation,
    transcription_preview_installed: Option<bool>,
    transcription_deletion: Option<TranscriptionModelId>,
    transcription_deletion_error: Option<String>,
    mode_editors: ModeEditors,
    selected_mode: ModeSelection,
    application_catalog: ApplicationCatalogState,
    application_catalog_receiver: Option<Receiver<Vec<InstalledApplication>>>,
    application_search: ProcessingInput,
    application_picker_open: bool,
    application_picker_error: Option<String>,
    transformation_picker_open: bool,
    application_picker_highlight: usize,
    mode_delete_armed: bool,
    mode_context_menu: Option<Point<Pixels>>,
    settings_save_generation: u64,
    settings_dirty: bool,
    hotkey_capture: HotkeyCaptureState,
    hotkey_capture_animation: ToggleSpring,
    hotkey_width_spring: ToggleSpring,
    hotkey_side_animations: [ToggleSpring; 3],
    hotkey_side_selection_springs: [ToggleSpring; 3],
    window_focus: FocusHandle,
    hotkey_focus: FocusHandle,
    _hotkey_blur_subscription: Subscription,
    _activation_subscription: Subscription,
    _appearance_subscription: Subscription,
    meetings: Vec<MeetingManifest>,
    meetings_error: Option<String>,
    meeting_runtime_error: Option<String>,
    meeting_refresh_started_ms: Option<u64>,
    meeting_stop_pending: bool,
    selected_meeting: Option<String>,
    meeting_transcript: MeetingTranscript,
    meeting_transcript_id: Option<String>,
    meeting_transcript_reader: meeting::TranscriptReader,
    meeting_transcript_scroll: ScrollHandle,
    /// The Summary tab, scrolled down to show a question and its answer.
    meeting_summary_scroll: ScrollHandle,
    meeting_tab: MeetingTab,
    meeting_notes: ProcessingInput,
    meeting_notes_id: Option<String>,
    /// The last save of the typed notes failed.
    meeting_notes_unsaved: bool,
    meeting_retention_open: bool,
    /// The Notetaker's options panel above the notes list.
    meeting_options_open: bool,
    meeting_detect_toggle: ToggleSpring,
    meeting_calendar_toggle: ToggleSpring,
    meeting_auto_toggle: ToggleSpring,
    language_samples_toggle: ToggleSpring,
    meeting_copied: bool,
    /// The notes row whose Copy was just pressed.
    meeting_row_copied: Option<String>,
    /// Filters the notes list by title, summary and transcript.
    meeting_search: ProcessingInput,
    /// Lower-case transcript text per meeting, read once for search.
    meeting_search_text: std::collections::HashMap<String, String>,
    /// The question box under a meeting.
    meeting_ask: ProcessingInput,
    /// Summaries read from disk or just written, per meeting (None: none yet).
    meeting_summaries: std::collections::HashMap<String, Option<MeetingSummary>>,
    /// The meeting being summarized and where the result arrives.
    /// The meeting being transcribed again from its saved audio.
    meeting_transcription_job: Option<(String, Receiver<Result<(), String>>)>,
    meeting_summary_job: Option<(
        String,
        Receiver<std::result::Result<MeetingSummary, String>>,
    )>,
    /// Why the last summary failed, per meeting.
    meeting_summary_error: Option<(String, String)>,
    /// Questions asked about `meeting_chat_id`, newest last.
    meeting_chat: Vec<MeetingQuestion>,
    meeting_chat_id: Option<String>,
    meeting_ask_job: Option<Receiver<std::result::Result<String, String>>>,
    /// Where the last export went, per meeting.
    meeting_exported: Option<(String, std::result::Result<String, String>)>,
    /// The transform being edited on the Transforms page, and its two fields.
    transform_editing: Option<usize>,
    /// ⌥-number keys that a macOS shortcut on this Mac also uses, read when the page opens.
    transform_clashes: [bool; crate::transforms::SLOTS],
    transform_name: ProcessingInput,
    transform_instruction: ProcessingInput,
    /// Today's calendar events and when they were read.
    meeting_today: (u64, Vec<crate::calendar::CalendarEvent>),
    /// The meeting whose delete button was pressed once (asks to confirm).
    meeting_delete_armed: Option<String>,
    /// How long you spoke in the selected meeting.
    meeting_you_talk_ms: u64,
    /// The speaker being named in the Overview tab.
    meeting_speaker_editing: Option<u32>,
    meeting_speaker_input: ProcessingInput,
    speaker_download: Option<(Arc<AtomicU64>, Receiver<Result<(), String>>)>,
    speaker_download_error: Option<String>,
    screen_capture_allowed: Option<bool>,
    compiled_commands: Vec<CatalogCommand>,
    commands: Vec<CatalogCommand>,
    personal_commands_status: StatusSnapshot,
    personal_workspace: PathBuf,
    personal_workspace_receiver: Option<Receiver<Result<PathBuf, String>>>,
    personal_workspace_error: Option<String>,
    personal_commands_prompt_copied: bool,
    command_search: ProcessingInput,
    selected_command: Option<String>,
    events: Vec<VoiceEvent>,
    current_context: (Option<String>, Option<String>),
    selected_event: Option<usize>,
    history: Option<History>,
    history_search: ProcessingInput,
    /// The search field at the top of the sidebar, and the result the keyboard is on.
    settings_search: ProcessingInput,
    settings_search_selected: usize,
    history_entries: Vec<HistoryEntry>,
    history_insights: HistoryInsights,
    /// The Insights calendar: the last year, or one month.
    activity_view: ActivityView,
    /// How many months back the month calendar shows (0: this month).
    activity_months_back: u32,
    /// The newest dictations, shown on Home.
    home_entries: Vec<HistoryEntry>,
    /// The Home row whose text was just copied.
    home_copied: Option<u64>,
    /// The Home row whose ⋯ menu is open.
    home_menu: Option<u64>,
    /// The page shows its chosen item (a dictation or note), not its list.
    detail_open: bool,
    /// The same for the Settings sheet (a mode or command).
    sheet_detail_open: bool,
    /// The open note's ⋯ menu.
    meeting_menu_open: bool,
    /// The shortcut whose ⋯ menu is open.
    shortcut_menu: Option<HotkeyKind>,
    /// The popup the last mouse press closed, and where that press was. A popup closes
    /// on a press outside it and its own button counts as outside, so without this the
    /// release of that same click would open it again.
    menu_dismissed_by: Option<(MenuKey, Point<Pixels>)>,
    /// Search on Home: open, and its field.
    home_search_open: bool,
    home_search: ProcessingInput,
    /// The Home meetings card shows past notes instead of today's events.
    home_meetings_past: bool,
    /// The page behind the Settings sheet: the last page that is not a settings page.
    main_pane: Pane,
    /// The Settings tab shown when the sheet opens: the last one used.
    sheet_tab: Pane,
    /// The Help menu above the Help item is open.
    help_menu_open: bool,
    /// What else uses each shortcut (dictation, paste last, meeting notes): macOS
    /// shortcuts and menu shortcuts of open apps. Read only.
    shortcut_clashes: [Vec<crate::shortcut_clashes::Clash>; 3],
    /// The shortcuts `shortcut_clashes` was worked out for; `None` checks again.
    shortcut_clashes_for: Option<[Option<HotkeyBinding>; 3]>,
    /// The shortcut Settings is testing ("does it reach Hello?") and when the test began.
    shortcut_test_running: Option<(HotkeyKind, Instant)>,
    /// The last test's answer for each shortcut: heard or not.
    shortcut_test_results: [Option<bool>; 3],
    shortcut_clash_receiver: Option<
        Receiver<(
            [Option<HotkeyBinding>; 3],
            [Vec<crate::shortcut_clashes::Clash>; 3],
        )>,
    >,
    selected_history: Option<u64>,
    history_error: Option<String>,
    history_clear_armed: bool,
    /// The dictation deleted last, offered back for a few seconds.
    history_deleted: Option<(HistoryEntry, Instant)>,
    history_retention_open: bool,
    /// History shows only dictations into this app when set.
    history_app_filter: Option<String>,
    history_app_menu_open: bool,
    /// Apps in the retained history, most used first, for the filter menu.
    history_apps: Vec<(String, usize)>,
    history_repolish: Option<HistoryRepolish>,
    history_copied: Option<u64>,
    dictionary: DictionaryEditor,
}

impl AppWindow {
    #[allow(clippy::too_many_arguments)]
    fn new(
        event_path: PathBuf,
        commands: CommandConfig,
        meeting_requests: SyncSender<MeetingRequest>,
        indicator: DictationIndicatorSender,
        recognition_start: Option<SyncSender<()>>,
        history: Option<History>,
        preview: Option<AppWindowPreview>,
        native_window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.spawn(async move |window, cx| {
            loop {
                Timer::after(Duration::from_millis(500)).await;
                if window
                    .update(cx, |window, cx| {
                        let application_catalog_changed =
                            window.poll_application_catalog() | window.poll_shortcut_clashes();
                        let transcription_changed = window.poll_transcription_download()
                            | window.poll_language_download()
                            | window.poll_polish_download()
                            | window.poll_history_repolish()
                            | window.expire_history_undo()
                            | window.poll_meeting_transcription()
                            | window.poll_meeting_ai()
                            | window.poll_speaker_download();
                        let setup_changed = window.poll_setup(false);
                        let command_model_status = if window.preview {
                            window.command_model_status
                        } else {
                            crate::recognition::command_model_status()
                        };
                        let command_model_changed =
                            window.command_model_status != command_model_status;
                        window.command_model_status = command_model_status;
                        let login_item_changed = window.poll_login_item();
                        let personal_commands_changed = window.poll_personal_commands();
                        let personal_workspace_changed = window.poll_personal_workspace();
                        let history_changed = window.poll_history(cx);
                        let update_status = if window.preview {
                            window.update_status
                        } else {
                            crate::sparkle::status()
                        };
                        let update_status_changed = window.update_status != update_status;
                        if update_status_changed {
                            window.update_status = update_status;
                            window.update_status_changed_at = Instant::now();
                        }
                        let update_confirmation_expired = window.update_status
                            == crate::sparkle::UpdateStatus::UpToDate
                            && window.update_status_changed_at.elapsed() >= Duration::from_secs(4);
                        if update_confirmation_expired {
                            window.update_status = crate::sparkle::UpdateStatus::Idle;
                            crate::sparkle::clear_confirmation();
                        }
                        if crate::MEETINGS_ENABLED
                            && (window.meeting_refresh_started_ms.is_some()
                                || meeting::active(&window.meetings).is_some())
                        {
                            window.reload_meetings();
                            cx.notify();
                        }
                        if application_catalog_changed
                            || transcription_changed
                            || setup_changed
                            || command_model_changed
                            || login_item_changed
                            || personal_commands_changed
                            || personal_workspace_changed
                            || history_changed
                            || update_status_changed
                            || update_confirmation_expired
                        {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        let preview_mode = preview.is_some();
        let preview_choices = crate::transcription_models::choices_for_runtime;
        let (settings, settings_load_error) = if let Some(preview) = &preview {
            let mut settings = AppSettings {
                commands_enabled: preview.command_model_missing
                    || preview.confirm_release_microphone,
                ..AppSettings::default()
            };
            // Screenshots for the public README use a made-up name.
            if let Ok(name) = std::env::var("HELLO_PREVIEW_NAME") {
                settings.profile_name = name;
            }
            if let Some(scroll) = std::env::var("HELLO_PREVIEW_SCROLL")
                .ok()
                .and_then(|value| value.parse().ok())
            {
                PREVIEW_SCROLL.store(scroll, Ordering::Relaxed);
            }
            settings.polish.enabled = std::env::var_os("HELLO_PREVIEW_POLISH").is_some();
            // `HELLO_PREVIEW_BANGLISH` turns on Bangla + English with Banglish for a picture.
            if std::env::var_os("HELLO_PREVIEW_BANGLISH").is_some() {
                settings.multilingual.enabled = true;
                settings.multilingual.routing = LanguageRouting::Auto;
                settings.multilingual.banglish = true;
            }
            crate::polish::refresh_model_state();
            // Lets a preview show either theme without touching the real settings.
            match std::env::var("HELLO_PREVIEW_THEME").as_deref() {
                Ok("light") => settings.theme = crate::app_settings::ColorTheme::Light,
                Ok("dark") => settings.theme = crate::app_settings::ColorTheme::Dark,
                _ => {}
            }
            if let Some((language, _)) = &preview.transcription_picker
                && let Some(choice) = preview_choices(language).first()
            {
                settings.transcription.model = choice.model.id;
                settings.transcription.language = language.clone();
            }
            if matches!(preview.pane, DeveloperPane::Modes) {
                let mode = DictationMode {
                    name: "Work notes".into(),
                    applications: vec!["Xcode".into()],
                    browser_hosts: vec!["github.com".into()],
                    replacements: vec![TextReplacement {
                        matched_phrase: "git hub".into(),
                        output: "GitHub".into(),
                    }],
                    transformations: vec!["smart-punctuation".into(), "normalize-links".into()],
                    ..DictationMode::default()
                };
                settings.dictation_processing.modes.push(mode);
            }
            (settings, None)
        } else {
            match AppSettings::load() {
                Ok(settings) => (settings, None),
                Err(error) => {
                    tracing::error!(%error, "could not load app settings");
                    (
                        AppSettings::default(),
                        Some(format!(
                            "Could not read your settings, so Hello uses the standard ones. The old file is kept as settings.json.corrupt. ({error:#})"
                        )),
                    )
                }
            }
        };
        let transcription_hints =
            Self::transcription_hints_input(&settings.transcription.recognition_hints, cx);
        let profile_name = Self::profile_name_input(&settings.profile_name, cx);
        let mode_editors = Self::mode_editors(&settings, cx);
        let application_catalog = if preview_mode {
            // The Insights preview shows real app logos next to its made-up dictations.
            ApplicationCatalogState::Loaded(
                if std::env::var_os("HELLO_PREVIEW_ACTIVITY").is_some() {
                    crate::application_catalog::discover()
                } else {
                    Vec::new()
                },
            )
        } else {
            ApplicationCatalogState::Loading
        };
        let application_search = Self::application_search_input(cx);
        if !preview_mode {
            crate::app_settings::set_dock_icon_visible(true);
        }
        let window_focus = cx.focus_handle();
        window_focus.focus(native_window);
        let hotkey_focus = cx.focus_handle();
        let hotkey_blur_subscription = cx.on_blur(&hotkey_focus, native_window, |this, _, cx| {
            this.cancel_hotkey_capture(cx)
        });
        let activation_subscription =
            cx.observe_window_activation(native_window, |this, window, cx| {
                if window.is_window_active() {
                    this.permission_refresh_at = Instant::now();
                    if this.poll_setup(true) {
                        cx.notify();
                    }
                }
            });
        // Auto follows the Mac, so redraw when it switches between light and dark.
        let appearance_subscription =
            cx.observe_window_appearance(native_window, |_, _, cx| cx.notify());
        let compiled_commands = commands
            .catalog()
            .into_iter()
            .map(|command| CatalogCommand {
                task: command_task(&command),
                scope: command.scope,
                phrase: command.phrase,
                aliases: command.aliases,
                description: command.description,
                id: command.id,
            })
            .collect::<Vec<_>>();
        let personal_workspace = if preview_mode {
            PathBuf::from("~/.config/hello")
        } else {
            crate::app_paths::personal_commands_workspace()
                .unwrap_or_else(|_| PathBuf::from("~/.config/hello"))
        };
        let mut personal_commands_status = if preview_mode {
            StatusSnapshot {
                transformations: vec![
                    StatusTransformation {
                        id: "smart-punctuation".into(),
                        name: "Smart punctuation".into(),
                        description: None,
                    },
                    StatusTransformation {
                        id: "normalize-links".into(),
                        name: "Normalize links".into(),
                        description: None,
                    },
                ],
                ..StatusSnapshot::default()
            }
        } else {
            crate::personal_commands::load_status().unwrap_or_else(|error| StatusSnapshot {
                host_state: HostState::Unavailable,
                last_reload_error: Some(error.to_string()),
                ..StatusSnapshot::default()
            })
        };
        crate::personal_commands::include_builtin_transformations(&mut personal_commands_status);
        let commands = merged_catalog(&compiled_commands, &personal_commands_status);
        let preview_picker = preview
            .as_ref()
            .and_then(|preview| preview.transcription_picker.as_ref());
        let preview_model_missing = preview
            .as_ref()
            .is_some_and(|preview| preview.model_missing);
        let preview_model_state = preview_picker.map(|(_, state)| *state);
        let preview_downloading = preview_picker.and_then(|(language, state)| {
            matches!(state, PreviewModelState::Downloading)
                .then(|| preview_choices(language)[0].model.id)
        });
        let selected_model = validate(&settings.transcription).ok();
        let setup_status = if preview.as_ref().is_some_and(|preview| preview.onboarding) {
            SetupStatus {
                microphone: PermissionState::NeedsRequest,
                input_monitoring: PermissionState::NeedsRequest,
                accessibility: PermissionState::NeedsRequest,
                transcription_model: false,
            }
        } else if preview
            .as_ref()
            .is_some_and(|preview| preview.permissions_missing)
        {
            SetupStatus {
                microphone: PermissionState::NeedsRequest,
                input_monitoring: PermissionState::NeedsSettings,
                accessibility: PermissionState::NeedsSettings,
                transcription_model: !preview_model_missing,
            }
        } else if preview_mode {
            SetupStatus {
                microphone: PermissionState::Ready,
                input_monitoring: PermissionState::Ready,
                accessibility: PermissionState::Ready,
                transcription_model: !preview_model_missing,
            }
        } else {
            crate::onboarding::status_with_transcription_model(selected_model.is_some_and(
                |model| {
                    crate::transcription_models::is_installed(
                        model,
                        &settings.transcription.language,
                    )
                },
            ))
        };
        let onboarding_completed = preview_mode || crate::onboarding::completion_recorded();
        let setup_visible = preview.as_ref().is_some_and(|preview| preview.onboarding)
            || !onboarding_completed && !setup_status.ready();
        let microphone_devices = if preview_mode {
            vec!["Built-in Microphone".into()]
        } else {
            crate::audio::input_device_names().unwrap_or_else(|error| {
                tracing::warn!(%error, "could not list microphones for settings");
                Vec::new()
            })
        };
        let launch_at_login_status = preview_mode.then_some(LoginItemStatus::Disabled);
        let (login_item_worker, launch_at_login_error) = if preview_mode {
            (None, None)
        } else {
            match LoginItemWorker::new() {
                Ok(worker) => (Some(worker), None),
                Err(error) => (None, Some(error)),
            }
        };
        let history = if preview_mode {
            preview
                .as_ref()
                .is_some_and(|preview| {
                    matches!(
                        preview.pane,
                        DeveloperPane::History | DeveloperPane::Home | DeveloperPane::Profile
                    )
                })
                .then(preview_history)
                .flatten()
        } else {
            history
        };
        let history_search = Self::history_search_input(cx);
        // A preview can start with a search typed, to show the results.
        let initial_search = preview
            .is_some()
            .then(|| std::env::var("HELLO_PREVIEW_SEARCH").ok())
            .flatten()
            .unwrap_or_default();
        let settings_search = Self::settings_search_input(&initial_search, cx);
        let mut dictionary = Self::dictionary_editor(cx);
        if preview.is_some() {
            dictionary.dictionary = sample_dictionary();
            dictionary.form_open = std::env::var_os("HELLO_PREVIEW_FORM").is_some();
        }
        let meeting_notes = Self::meeting_notes_input(cx);
        let meeting_speaker_input = Self::processing_input("Their name", "", cx);
        let detect_meetings = settings.notetaker.detect_meetings;
        let use_calendar = settings.notetaker.use_calendar;
        let start_automatically = settings.notetaker.start_automatically;
        let collect_samples = settings.multilingual.collect_samples;
        let command_search = Self::command_search_input(cx);
        let mut window = Self {
            preview: preview_mode,
            pane: preview.as_ref().map_or(Pane::default(), |preview| {
                Pane::from_developer(preview.pane)
            }),
            event_reader: EventReader::open(event_path),
            activity: DesktopActivity::default(),
            meeting_requests,
            indicator,
            hud_tuning: HudTuning::default(),
            hud_demo: HudDemoState::Transcribing,
            hud_queued: 1,
            hud_dragging: None,
            hud_copied: false,
            recognition_start,
            setup_status,
            setup_visible,
            onboarding_completed,
            permission_refresh_at: Instant::now() + PERMISSION_REFRESH_INTERVAL,
            microphone_devices,
            microphone_picker_open: false,
            microphone_picker_error: None,
            launch_at_login_status,
            login_item_worker,
            launch_at_login_error,
            launch_at_login_toggle: ToggleSpring::new(
                launch_at_login_status == Some(LoginItemStatus::Enabled),
            ),
            update_status: if let Some(preview) = &preview {
                if preview.update_available {
                    crate::sparkle::UpdateStatus::UpdateAvailable
                } else {
                    crate::sparkle::UpdateStatus::Idle
                }
            } else {
                crate::sparkle::status()
            },
            update_status_changed_at: Instant::now(),
            commands_toggle: ToggleSpring::new(settings.commands_enabled),
            command_model_status: if preview
                .as_ref()
                .is_some_and(|preview| preview.command_model_missing)
            {
                CommandModelStatus::Failed
            } else if preview_mode {
                CommandModelStatus::Disabled
            } else {
                crate::recognition::command_model_status()
            },
            release_microphone_toggle: ToggleSpring::new(settings.release_microphone_while_idle),
            pending_microphone_policy: preview
                .as_ref()
                .filter(|preview| preview.confirm_release_microphone)
                .map(|_| MicrophonePolicyChange::DisableCommandsAndRelease),
            double_tap_toggle: ToggleSpring::new(settings.double_tap_lock),
            double_tap_only_visibility: ToggleSpring::new(
                settings.double_tap_lock && settings.dictation_hotkey.key.is_some(),
            ),
            dock_icon_toggle: ToggleSpring::new(settings.show_dock_icon),
            multilingual_toggle: ToggleSpring::new(settings.multilingual.enabled),
            language_download: None,
            language_download_error: None,
            sound_volume_spring: ToggleSpring::at(sound_volume_index(&settings) as f32),
            recording_audio_spring: ToggleSpring::at(recording_audio_index(
                settings.recording_audio_behavior,
            ) as f32),
            indicator_position_spring: ToggleSpring::at(indicator_position_index(
                IndicatorPosition::resolve(settings.indicator_position),
            ) as f32),
            indicator_alignment_spring: ToggleSpring::at(indicator_alignment_index(
                settings.indicator_alignment,
            ) as f32),
            theme_spring: ToggleSpring::at(theme_index(settings.theme) as f32),
            menu_bar_icon_toggle: ToggleSpring::new(settings.show_menu_bar_icon),
            typing_suggest_toggle: ToggleSpring::new(settings.typing.enabled),
            typing_learn_toggle: ToggleSpring::new(settings.typing.learn_from_typing),
            typing_grammar_toggle: ToggleSpring::new(settings.typing.check_grammar),
            typing_finish_toggle: ToggleSpring::new(settings.typing.finish_sentence),
            typing_forget_armed: false,
            profile_name,
            appearance_clock: Instant::now(),
            bangla_digits_spring: ToggleSpring::at(bangla_digits_index(
                settings.smart_editing.bangla_digits,
            ) as f32),
            smart_editing_toggles: smart_editing_flags(settings.smart_editing)
                .map(ToggleSpring::new),
            polish_toggle: ToggleSpring::new(settings.polish.enabled),
            polish_length_spring: ToggleSpring::at(
                polish_length_index(settings.polish.length) as f32
            ),
            polish_style_spring: ToggleSpring::at(
                crate::polish::PolishStyle::ALL
                    .iter()
                    .position(|style| *style == settings.polish.style)
                    .unwrap_or(0) as f32,
            ),
            polish_ready_spring: ToggleSpring::at(
                crate::polish::PolishKeepReady::ALL
                    .iter()
                    .position(|keep| *keep == settings.polish.keep_ready)
                    .unwrap_or(0) as f32,
            ),
            history_copied_original: None,
            mcp_setup_copied: false,
            polish_download: None,
            polish_download_error: None,
            transcription_hints,
            transcription_picker_language: preview_picker.map(|(language, _)| language.clone()),
            transcription_status: PreparationStatus {
                model: preview_downloading,
                downloaded_bytes: preview_downloading
                    .and_then(|model| definition(model).download_bytes())
                    .map_or(0, |bytes| bytes * 37 / 100),
                error: matches!(preview_model_state, Some(PreviewModelState::Error))
                    .then(|| "Preview download failed while verifying the model checksum.".into()),
                ..Default::default()
            },
            transcription_preparation: if preview.is_some() {
                TranscriptionPreparation::default()
            } else {
                cx.default_global::<TranscriptionPreparation>().clone()
            },
            transcription_preview_installed: match preview_model_state {
                Some(PreviewModelState::Installed) => Some(true),
                Some(
                    PreviewModelState::Missing
                    | PreviewModelState::Downloading
                    | PreviewModelState::Error,
                ) => Some(false),
                Some(PreviewModelState::Actual) | None => preview_model_missing.then_some(false),
            },
            transcription_deletion: preview_picker
                .filter(|_| {
                    preview
                        .as_ref()
                        .is_some_and(|preview| preview.confirm_model_deletion)
                })
                .and_then(|(language, _)| {
                    crate::transcription_models::choices_for_runtime(language)
                        .into_iter()
                        .map(|choice| choice.model)
                        .find(|model| {
                            matches!(model.runtime, ModelRuntime::Gguf(_))
                                && model.id != settings.transcription.model
                        })
                        .map(|model| model.id)
                }),
            transcription_deletion_error: None,
            mode_editors,
            selected_mode: if preview
                .as_ref()
                .is_some_and(|preview| preview.select_global_mode)
            {
                ModeSelection::Default
            } else if preview
                .as_ref()
                .is_some_and(|preview| matches!(preview.pane, DeveloperPane::Modes))
            {
                ModeSelection::Custom(0)
            } else {
                ModeSelection::Default
            },
            application_catalog,
            application_catalog_receiver: None,
            application_search,
            application_picker_open: false,
            application_picker_error: None,
            transformation_picker_open: preview
                .as_ref()
                .is_some_and(|preview| preview.open_transformation_picker),
            application_picker_highlight: 0,
            mode_delete_armed: false,
            mode_context_menu: None,
            settings_save_generation: 0,
            settings_dirty: false,
            hotkey_capture: HotkeyCaptureState::Idle,
            hotkey_capture_animation: ToggleSpring::new(false),
            hotkey_width_spring: ToggleSpring::at(HOTKEY_MIN_WIDTH),
            hotkey_side_animations: [
                HotkeyKind::Dictation,
                HotkeyKind::PasteLast,
                HotkeyKind::MeetingNotes,
            ]
            .map(|kind| {
                ToggleSpring::new(
                    hotkey_binding(&settings, kind)
                        .and_then(standalone_modifier_side)
                        .is_some(),
                )
            }),
            hotkey_side_selection_springs: [
                HotkeyKind::Dictation,
                HotkeyKind::PasteLast,
                HotkeyKind::MeetingNotes,
            ]
            .map(|kind| {
                ToggleSpring::at(hotkey_side_index(
                    hotkey_binding(&settings, kind)
                        .and_then(standalone_modifier_side)
                        .unwrap_or(ModifierSide::Either),
                ) as f32)
            }),
            window_focus,
            hotkey_focus,
            _hotkey_blur_subscription: hotkey_blur_subscription,
            _activation_subscription: activation_subscription,
            _appearance_subscription: appearance_subscription,
            settings,
            settings_load_error,
            #[cfg(test)]
            settings_save_override: None,
            meetings: Vec::new(),
            meetings_error: None,
            meeting_runtime_error: None,
            meeting_refresh_started_ms: None,
            meeting_stop_pending: false,
            selected_meeting: None,
            meeting_transcript: MeetingTranscript::Empty,
            meeting_transcript_id: None,
            meeting_transcript_reader: meeting::TranscriptReader::default(),
            meeting_transcript_scroll: ScrollHandle::new(),
            meeting_summary_scroll: ScrollHandle::new(),
            compiled_commands,
            commands,
            personal_commands_status,
            personal_workspace,
            personal_workspace_receiver: None,
            personal_workspace_error: None,
            personal_commands_prompt_copied: false,
            command_search,
            selected_command: None,
            events: Vec::new(),
            current_context: (None, None),
            selected_event: None,
            history,
            history_search,
            settings_search,
            settings_search_selected: 0,
            history_entries: Vec::new(),
            history_insights: HistoryInsights::default(),
            // Previews can open the month calendar.
            activity_view: if std::env::var("HELLO_PREVIEW_ACTIVITY").as_deref() == Ok("month") {
                ActivityView::Month
            } else {
                ActivityView::Year
            },
            activity_months_back: 0,
            home_entries: Vec::new(),
            home_copied: None,
            home_menu: None,
            detail_open: preview_mode && std::env::var_os("HELLO_PREVIEW_DETAIL").is_some(),
            sheet_detail_open: preview_mode && std::env::var_os("HELLO_PREVIEW_DETAIL").is_some(),
            meeting_menu_open: preview_mode && std::env::var_os("HELLO_PREVIEW_MENU").is_some(),
            shortcut_menu: (preview_mode && std::env::var_os("HELLO_PREVIEW_MENU").is_some())
                .then_some(HotkeyKind::PasteLast),
            menu_dismissed_by: None,
            home_search_open: false,
            home_search: {
                let entity = cx.new(|cx| TextInput::picker(cx, "Search your dictations", ""));
                let changed = cx.subscribe(&entity, |_, _, _: &TextChanged, cx| cx.notify());
                ProcessingInput {
                    entity,
                    _subscriptions: vec![changed],
                }
            },
            home_meetings_past: false,
            main_pane: Pane::Home,
            sheet_tab: Pane::General,
            help_menu_open: preview_mode && std::env::var_os("HELLO_PREVIEW_HELP").is_some(),
            shortcut_clashes: if preview_mode
                && std::env::var_os("HELLO_PREVIEW_SHORTCUT_CLASHES").is_some()
            {
                sample_shortcut_clashes()
            } else {
                Default::default()
            },
            shortcut_clashes_for: None,
            shortcut_clash_receiver: None,
            shortcut_test_running: None,
            shortcut_test_results: [None; 3],
            selected_history: None,
            history_error: None,
            history_clear_armed: false,
            history_deleted: None,
            history_retention_open: preview
                .as_ref()
                .is_some_and(|preview| preview.open_history_retention),
            history_app_filter: None,
            // `HELLO_PREVIEW_APP_MENU` opens the History app menu for a picture.
            history_app_menu_open: preview_mode
                && std::env::var_os("HELLO_PREVIEW_APP_MENU").is_some(),
            history_apps: Vec::new(),
            history_repolish: None,
            history_copied: None,
            dictionary,
            meeting_tab: MeetingTab::Transcript,
            meeting_notes,
            meeting_notes_id: None,
            meeting_notes_unsaved: false,
            meeting_retention_open: false,
            // `HELLO_PREVIEW_MEETING_OPTIONS` opens the Notetaker options for a picture.
            meeting_options_open: preview_mode
                && std::env::var_os("HELLO_PREVIEW_MEETING_OPTIONS").is_some(),
            meeting_detect_toggle: ToggleSpring::new(detect_meetings),
            meeting_calendar_toggle: ToggleSpring::new(use_calendar),
            meeting_auto_toggle: ToggleSpring::new(start_automatically),
            language_samples_toggle: ToggleSpring::new(collect_samples),
            meeting_copied: false,
            meeting_row_copied: None,
            meeting_search: Self::meeting_search_input(cx),
            meeting_search_text: std::collections::HashMap::new(),
            meeting_ask: Self::meeting_ask_input(cx),
            meeting_summaries: std::collections::HashMap::new(),
            meeting_transcription_job: None,
            meeting_summary_job: None,
            meeting_summary_error: None,
            meeting_chat: Vec::new(),
            meeting_chat_id: None,
            meeting_ask_job: None,
            meeting_exported: None,
            meeting_today: (0, Vec::new()),
            transform_editing: None,
            transform_clashes: [false; crate::transforms::SLOTS],
            transform_name: ProcessingInput {
                entity: cx.new(|cx| TextInput::new(cx, "Name, e.g. Shorter", "")),
                _subscriptions: Vec::new(),
            },
            transform_instruction: ProcessingInput {
                entity: cx.new(|cx| {
                    TextInput::multiline(cx, "What the AI should do with the selected text", "")
                }),
                _subscriptions: Vec::new(),
            },
            meeting_delete_armed: None,
            meeting_you_talk_ms: 0,
            meeting_speaker_editing: None,
            meeting_speaker_input,
            speaker_download: None,
            speaker_download_error: None,
            screen_capture_allowed: None,
        };
        if window.preview && window.pane == Pane::Meetings && preview_meetings().is_some() {
            window.reload_meetings();
            window.selected_meeting = window.meetings.first().map(|meeting| meeting.id.clone());
            if std::env::var_os("HELLO_PREVIEW_SUMMARY").is_some() {
                window.meeting_tab = MeetingTab::Summary;
            }
            window.load_selected_meeting();
        }
        if !window.preview {
            if crate::MEETINGS_ENABLED {
                window.reload_meetings();
                if meeting::active(&window.meetings).is_some() {
                    window.pane = Pane::Meetings;
                }
            }
            window.reload_events();
        }
        if window.pane.is_sheet() {
            window.sheet_tab = window.pane;
        } else {
            window.main_pane = window.pane;
        }
        window.reload_history(cx);
        window.reload_home();
        if window.preview {
            if window.detail_open {
                window.selected_command = window.commands.first().map(|command| command.id.clone());
            }
            window.selected_history = window.history_entries.first().map(|entry| entry.id);
        }
        if matches!(
            window.pane,
            Pane::Modes | Pane::History | Pane::Home | Pane::Profile | Pane::Commands
        ) {
            window.ensure_application_catalog_load();
        }
        if window.pane == Pane::HudLab {
            window.apply_hud_lab();
        }
        window
    }

    /// Refreshes disk-backed meeting and activity data while retaining valid
    /// selections. This is also called whenever an existing shell is reopened.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.preview {
            if crate::MEETINGS_ENABLED {
                self.reload_meetings();
            }
            self.reload_events();
        }
        self.reload_history(cx);
        self.reload_home();
        if matches!(self.pane, Pane::Modes | Pane::History | Pane::Home) {
            self.ensure_application_catalog_load();
        }
        self.permission_refresh_at = Instant::now();
        self.poll_setup(true);
        let pane = self.pane.on_reopen(self.setup_status);
        if pane != self.pane {
            self.select_pane(pane, cx);
        }
        cx.notify();
    }

    fn select_pane(&mut self, pane: Pane, cx: &mut Context<Self>) {
        let reopened = self.pane != pane;
        self.pane = pane;
        if pane.is_sheet() {
            self.sheet_tab = pane;
            if reopened {
                self.sheet_detail_open = false;
            }
        } else {
            if self.main_pane != pane {
                self.detail_open = false;
            }
            self.main_pane = pane;
        }
        self.mode_context_menu = None;
        self.history_retention_open = false;
        self.history_app_menu_open = false;
        self.history_clear_armed = false;
        self.meeting_menu_open = false;
        self.shortcut_menu = None;
        self.pending_microphone_policy = None;
        match pane {
            Pane::HudLab => self.apply_hud_lab(),
            Pane::Meetings => {
                self.screen_capture_allowed = None;
                self.meeting_copied = false;
                self.meeting_retention_open = false;
                self.reload_meetings();
            }
            Pane::Commands => {
                self.reload_events();
                // App icons for commands that work in one app.
                self.ensure_application_catalog_load();
            }
            Pane::Activity => self.reload_events(),
            Pane::History => {
                self.reload_history(cx);
                self.ensure_application_catalog_load();
            }
            Pane::Modes => self.ensure_application_catalog_load(),
            Pane::Dictionary | Pane::Snippets => self.reload_dictionary(cx),
            Pane::Typing => self.typing_forget_armed = false,
            Pane::Transforms => {
                self.transform_editing = None;
                self.transform_clashes = crate::transforms::keys_used_by_macos();
            }
            Pane::Settings => {
                self.permission_refresh_at = Instant::now();
                // Apps may have opened or closed since the last look.
                self.shortcut_clashes_for = None;
            }
            Pane::Appearance => self.appearance_clock = Instant::now(),
            Pane::General | Pane::Sounds | Pane::Advanced | Pane::Account => {}
            Pane::Profile => {
                self.reload_history(cx);
                // The app logos under "Where you dictate".
                self.ensure_application_catalog_load();
            }
            Pane::Home => {
                self.reload_home();
                self.ensure_application_catalog_load();
            }
        }
        cx.notify();
    }

    pub(crate) fn show_settings(&mut self, cx: &mut Context<Self>) {
        self.select_pane(Pane::Settings, cx);
    }

    pub(crate) fn show_notetaker(&mut self, meeting: Option<String>, cx: &mut Context<Self>) {
        self.select_pane(Pane::Meetings, cx);
        if meeting.is_some() {
            self.selected_meeting = meeting;
            self.detail_open = true;
            self.meeting_tab = MeetingTab::Transcript;
            self.load_selected_meeting();
        }
        cx.notify();
    }

    /// Re-aligns animated switches after settings changed outside the window.
    fn sync_menu_controls(&mut self) {
        self.multilingual_toggle
            .set_enabled(self.settings.multilingual.enabled);
        self.meeting_detect_toggle
            .set_enabled(self.settings.notetaker.detect_meetings);
        self.meeting_calendar_toggle
            .set_enabled(self.settings.notetaker.use_calendar);
        self.meeting_auto_toggle
            .set_enabled(self.settings.notetaker.start_automatically);
        self.language_samples_toggle
            .set_enabled(self.settings.multilingual.collect_samples);
    }

    pub(crate) fn show_transcription_models(&mut self, cx: &mut Context<Self>) {
        self.show_settings(cx);
        self.transcription_picker_language = Some(self.settings.transcription.language.clone());
        self.poll_transcription_download();
        cx.notify();
    }

    pub(crate) fn developer_select_pane(&mut self, pane: DeveloperPane, cx: &mut Context<Self>) {
        self.select_pane(Pane::from_developer(pane), cx);
    }

    pub(crate) fn developer_pane(&self) -> DeveloperPane {
        self.pane.developer()
    }

    pub(crate) fn developer_set_commands_enabled(
        &mut self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.update_microphone_policy(MicrophonePolicyChange::SetCommands(enabled), cx)
            .map_err(|error| error.to_string())
    }

    fn update_microphone_policy(
        &mut self,
        change: MicrophonePolicyChange,
        cx: &mut Context<Self>,
    ) -> color_eyre::Result<()> {
        let mut candidate = self.settings_candidate();
        match change {
            MicrophonePolicyChange::SetCommands(enabled) => {
                candidate.set_commands_enabled(enabled)?
            }
            MicrophonePolicyChange::SetReleaseWhileIdle(enabled) => {
                candidate.set_release_microphone_while_idle(enabled)?
            }
            MicrophonePolicyChange::KeepReadyAndEnableCommands => {
                candidate.keep_microphone_ready_and_enable_commands()
            }
            MicrophonePolicyChange::DisableCommandsAndRelease => {
                candidate.disable_commands_and_release_microphone()
            }
        }
        let result = self.commit_settings(candidate);
        cx.notify();
        result?;
        self.commands_toggle
            .set_enabled(self.settings.commands_enabled);
        self.release_microphone_toggle
            .set_enabled(self.settings.release_microphone_while_idle);
        self.pending_microphone_policy = None;
        cx.notify();
        Ok(())
    }

    fn poll_application_catalog(&mut self) -> bool {
        let Some(receiver) = &self.application_catalog_receiver else {
            return false;
        };
        let Ok(result) = receiver.try_recv() else {
            return false;
        };
        let mut applications = result;
        if let ApplicationCatalogState::Loaded(existing) = &self.application_catalog {
            for application in existing.iter().cloned() {
                crate::application_catalog::insert(&mut applications, application);
            }
        }
        self.application_catalog = ApplicationCatalogState::Loaded(applications);
        self.application_catalog_receiver = None;
        true
    }

    /// Works out what else uses the three shortcuts while Settings is open, again after a
    /// shortcut changes. Returns true when new results arrived.
    /// Notes that a mouse press outside `menu` closed it.
    fn note_menu_dismissed(&mut self, menu: MenuKey, event: &MouseDownEvent) {
        self.menu_dismissed_by = Some((menu, event.position));
    }

    /// Whether this click on `menu`'s button is the press that just closed it, so the
    /// button must leave it closed instead of opening it again.
    fn click_closed_menu(&mut self, menu: MenuKey, event: &gpui::ClickEvent) -> bool {
        let dismissed = self.menu_dismissed_by.take();
        click_closed_menu(dismissed, menu, event)
    }

    fn poll_shortcut_clashes(&mut self) -> bool {
        let mut changed = false;
        if let Some(receiver) = &self.shortcut_clash_receiver
            && let Ok((checked, clashes)) = receiver.try_recv()
        {
            self.shortcut_clash_receiver = None;
            self.shortcut_clashes = clashes;
            self.shortcut_clashes_for = Some(checked);
            changed = true;
        }
        let bindings = [
            HotkeyKind::Dictation,
            HotkeyKind::PasteLast,
            HotkeyKind::MeetingNotes,
        ]
        .map(|kind| hotkey_binding(&self.settings, kind).cloned());
        if self.preview
            || self.pane != Pane::Settings
            || self.shortcut_clash_receiver.is_some()
            || self.shortcut_clashes_for.as_ref() == Some(&bindings)
        {
            return changed;
        }
        let (sender, receiver) = sync_channel(1);
        thread::spawn(move || {
            let started = Instant::now();
            let clashes = bindings.clone().map(|binding| {
                binding
                    .as_ref()
                    .map(crate::shortcut_clashes::find)
                    .unwrap_or_default()
            });
            tracing::info!(
                elapsed_ms = started.elapsed().as_millis() as u64,
                ?clashes,
                "checked what else uses Hello's shortcuts"
            );
            let _ = sender.send((bindings, clashes));
        });
        self.shortcut_clash_receiver = Some(receiver);
        changed
    }

    fn ensure_application_catalog_load(&mut self) {
        if !application_catalog_load_needed(
            self.preview,
            &self.application_catalog,
            self.application_catalog_receiver.is_some(),
        ) {
            return;
        }
        let (sender, receiver) = sync_channel(1);
        thread::spawn(move || {
            let _ = sender.send(crate::application_catalog::discover());
        });
        self.application_catalog_receiver = Some(receiver);
    }

    fn poll_transcription_download(&mut self) -> bool {
        if self.preview {
            return false;
        }
        let status = self.transcription_preparation.status();
        let changed = self.transcription_status != status;
        self.transcription_status = status;
        changed || self.transcription_status.model.is_some()
    }

    fn poll_setup(&mut self, force: bool) -> bool {
        if self.preview
            || !force
                && (Instant::now() < self.permission_refresh_at
                    || !self.setup_visible
                        && self.recognition_start.is_none()
                        && self.pane != Pane::Settings
                        && self.setup_status.transcription_model)
        {
            return false;
        }
        self.permission_refresh_at = Instant::now() + PERMISSION_REFRESH_INTERVAL;
        let mut changed = false;
        let transcription_model = validate(&self.settings.transcription).is_ok_and(|model| {
            crate::transcription_models::is_installed(model, &self.settings.transcription.language)
        });
        let status = crate::onboarding::status_with_transcription_model(transcription_model);
        if status != self.setup_status {
            self.setup_status = status;
            changed = true;
        }
        if self.setup_status.ready() {
            if !self.onboarding_completed {
                if let Err(error) = crate::onboarding::record_completion() {
                    tracing::warn!(%error, "could not record onboarding completion");
                }
                self.onboarding_completed = true;
            }
            if let Some(start) = self.recognition_start.take() {
                let _ = start.try_send(());
            }
            if self.setup_visible {
                self.setup_visible = false;
                changed = true;
            }
        }
        changed
    }

    fn poll_login_item(&mut self) -> bool {
        let Some(worker) = &mut self.login_item_worker else {
            return false;
        };
        let response = worker.poll();
        let changed = match response {
            Ok(Some(response)) => self.apply_login_item_response(response),
            Ok(None) => false,
            Err(error) => {
                self.login_item_worker_failed(error);
                return true;
            }
        };
        let request_changed = self.request_login_item(LoginItemRequest::Status);
        changed || request_changed
    }

    fn apply_login_item_response(&mut self, response: LoginItemResponse) -> bool {
        let before = (
            self.launch_at_login_status,
            self.launch_at_login_toggle.enabled(),
        );
        let error_changed = match response.result {
            Ok(status) => {
                let clear_error = self.launch_at_login_status.is_none()
                    || matches!(response.request, LoginItemRequest::SetEnabled(_))
                    || self.launch_at_login_status != Some(status)
                        && status == LoginItemStatus::Enabled;
                self.launch_at_login_status = Some(status);
                clear_error && self.launch_at_login_error.take().is_some()
            }
            Err(error) => {
                if let Some(status) = error.status {
                    self.launch_at_login_status = Some(status);
                }
                let changed = self.launch_at_login_error.as_deref() != Some(error.message.as_str());
                self.launch_at_login_error = Some(error.message);
                changed
            }
        };
        let enabled = self
            .login_item_worker
            .as_ref()
            .and_then(LoginItemWorker::desired_enabled)
            .unwrap_or(self.launch_at_login_status == Some(LoginItemStatus::Enabled));
        self.launch_at_login_toggle.set_enabled(enabled);
        error_changed
            || before
                != (
                    self.launch_at_login_status,
                    self.launch_at_login_toggle.enabled(),
                )
    }

    fn request_login_item(&mut self, request: LoginItemRequest) -> bool {
        let Some(worker) = &mut self.login_item_worker else {
            return false;
        };
        if let Err(error) = worker.request(request) {
            self.login_item_worker_failed(error);
            return true;
        }
        false
    }

    fn login_item_worker_failed(&mut self, error: String) {
        self.login_item_worker = None;
        self.launch_at_login_error = Some(error);
        self.launch_at_login_toggle
            .set_enabled(self.launch_at_login_status == Some(LoginItemStatus::Enabled));
    }

    fn poll_personal_commands(&mut self) -> bool {
        if self.preview {
            return false;
        }
        let Ok(mut status) = crate::personal_commands::load_status() else {
            return false;
        };
        crate::personal_commands::include_builtin_transformations(&mut status);
        if status == self.personal_commands_status {
            return false;
        }
        self.personal_commands_status = status;
        self.commands = merged_catalog(&self.compiled_commands, &self.personal_commands_status);
        if self
            .selected_command
            .as_ref()
            .is_some_and(|id| !self.commands.iter().any(|command| &command.id == id))
        {
            self.selected_command = None;
        }
        true
    }

    fn poll_personal_workspace(&mut self) -> bool {
        let Some(receiver) = &self.personal_workspace_receiver else {
            return false;
        };
        let Ok(result) = receiver.try_recv() else {
            return false;
        };
        self.personal_workspace_receiver = None;
        match result {
            Ok(workspace) => {
                self.personal_workspace = workspace;
                self.personal_workspace_error = None;
            }
            Err(error) => self.personal_workspace_error = Some(error),
        }
        true
    }

    fn provision_personal_workspace(&mut self) {
        if self.preview || self.personal_workspace_receiver.is_some() {
            return;
        }
        let (sender, receiver) = sync_channel(1);
        thread::spawn(move || {
            let result =
                crate::personal_commands::initialize_workspace().map_err(|error| error.to_string());
            let _ = sender.send(result);
        });
        self.personal_workspace_error = None;
        self.personal_workspace_receiver = Some(receiver);
    }

    fn apply_transcription_selection(
        &mut self,
        selection: TranscriptionSelection,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        validate(&selection).map_err(|error| error.to_string())?;
        let mut candidate = self.settings_candidate();
        candidate.remember_transcription(selection);
        self.commit_settings(candidate)
            .map_err(|error| error.to_string())?;
        if self.preview {
            self.transcription_preview_installed = Some(true);
            self.setup_status.transcription_model = true;
        }
        self.transcription_hints.entity.update(cx, |input, cx| {
            input.set_text(&self.settings.transcription.recognition_hints, cx);
        });
        self.permission_refresh_at = Instant::now();
        self.transcription_picker_language = None;
        self.clear_transcription_error();
        Ok(())
    }

    fn choose_transcription_model(
        &mut self,
        model: &'static ModelDefinition,
        language: String,
        cx: &mut Context<Self>,
    ) {
        self.cancel_transcription_download();
        let selection = TranscriptionSelection {
            model: model.id,
            language,
            recognition_hints: if model.supports_recognition_hints {
                self.transcription_hints.entity.read(cx).text().to_string()
            } else {
                String::new()
            },
        };
        self.clear_transcription_error();
        if self.preview {
            self.apply_transcription_selection(selection, cx)
                .expect("preview selections do not write settings");
            return;
        }
        if transcription_selection_is_active(
            &self.settings.transcription,
            model,
            &selection.language,
            self.transcription_model_installed(model, &selection.language),
        ) {
            self.transcription_picker_language = None;
            return;
        }
        self.transcription_preparation.start(selection, false);
        self.poll_transcription_download();
    }

    fn cancel_transcription_download(&mut self) {
        self.transcription_preparation.cancel();
        self.transcription_status = self.transcription_preparation.status();
    }

    fn clear_transcription_error(&mut self) {
        self.transcription_preparation.set_error(None);
        self.transcription_status = self.transcription_preparation.status();
        self.transcription_deletion = None;
        self.transcription_deletion_error = None;
    }

    /// Downloaded local models other than the dictation model can be deleted,
    /// whatever language the picker shows, unless they are being prepared.
    fn transcription_model_deletion(
        &self,
        model: &ModelDefinition,
        installed: bool,
    ) -> ModelDeletion {
        if !installed
            || !matches!(model.runtime, ModelRuntime::Gguf(_))
            || self.settings.transcription.model == model.id
            || self.transcription_status.model == Some(model.id)
        {
            ModelDeletion::Unavailable
        } else if self.transcription_deletion == Some(model.id) {
            ModelDeletion::Confirming
        } else {
            ModelDeletion::Offered
        }
    }

    fn delete_transcription_model(&mut self, model: &'static ModelDefinition) {
        self.transcription_deletion_error = None;
        let language = self
            .transcription_picker_language
            .clone()
            .unwrap_or_default();
        let installed = self.transcription_model_installed(model, &language);
        match self.transcription_model_deletion(model, installed) {
            ModelDeletion::Unavailable => self.transcription_deletion = None,
            ModelDeletion::Offered => self.transcription_deletion = Some(model.id),
            ModelDeletion::Confirming => {
                self.transcription_deletion = None;
                if self.preview {
                    return;
                }
                match crate::transcription_models::remove_installed(model) {
                    Ok(()) => tracing::info!(model = ?model.id, "deleted transcription model"),
                    Err(error) => {
                        tracing::warn!(model = ?model.id, %error, "could not delete transcription model");
                        self.transcription_deletion_error = Some(error.to_string());
                    }
                }
            }
        }
    }

    fn transcription_model_installed(&self, model: &ModelDefinition, language: &str) -> bool {
        self.transcription_preview_installed
            .unwrap_or_else(|| crate::transcription_models::is_installed(model, language))
    }

    pub fn meeting_starting(&mut self, cx: &mut Context<Self>) {
        self.meeting_runtime_error = None;
        self.meeting_refresh_started_ms = Some(now_ms());
        self.meeting_stop_pending = false;
        self.pane = Pane::Meetings;
        self.reload_meetings();
        cx.notify();
    }

    pub fn meeting_started(&mut self, cx: &mut Context<Self>) {
        self.meeting_refresh_started_ms = None;
        self.reload_meetings();
        cx.notify();
    }

    pub fn meeting_updated(&mut self, cx: &mut Context<Self>) {
        self.meeting_stop_pending = true;
        self.reload_meetings();
        cx.notify();
    }

    pub fn meeting_finished(&mut self, cx: &mut Context<Self>) {
        self.meeting_refresh_started_ms = None;
        self.meeting_stop_pending = false;
        self.reload_meetings();
        cx.notify();
    }

    pub fn meeting_failed(&mut self, title: String, error: String, cx: &mut Context<Self>) {
        self.meeting_runtime_error = Some(format!("{title}: {error}"));
        self.meeting_refresh_started_ms = None;
        self.meeting_stop_pending = false;
        self.pane = Pane::Meetings;
        self.reload_meetings();
        if let Some(failed) = self
            .meetings
            .iter()
            .find(|meeting| meeting.status == MeetingStatus::Failed && meeting.title == title)
        {
            self.selected_meeting = Some(failed.id.clone());
            self.load_selected_meeting();
        }
        cx.notify();
    }

    fn reload_meetings(&mut self) {
        match meeting::list() {
            Ok(meetings) => {
                let previous_active = meeting::active(&self.meetings).map(|meeting| &meeting.id);
                let next_active = meeting::active(&meetings).map(|meeting| meeting.id.clone());
                if next_active.as_deref() != previous_active.map(String::as_str)
                    && next_active.is_some()
                {
                    self.selected_meeting = next_active;
                    // Notes that just started open by themselves.
                    if self.main_pane == Pane::Meetings {
                        self.detail_open = true;
                    }
                }
                if meeting::active(&meetings).is_none()
                    && (previous_active.is_some()
                        || self.meeting_refresh_started_ms.is_some_and(|started| {
                            meetings.iter().any(|meeting| {
                                meeting.created_at_ms >= started
                                    && matches!(
                                        meeting.status,
                                        MeetingStatus::Complete
                                            | MeetingStatus::Interrupted
                                            | MeetingStatus::Failed
                                    )
                            })
                        }))
                {
                    self.meeting_refresh_started_ms = None;
                }
                // Notes that just finished get their summary written by themselves.
                let finished: Vec<String> = meetings
                    .iter()
                    .filter(|meeting| {
                        meeting.status == MeetingStatus::Complete
                            && self.meetings.iter().any(|previous| {
                                previous.id == meeting.id && previous.status.is_active()
                            })
                    })
                    .map(|meeting| meeting.id.clone())
                    .collect();
                self.meetings = meetings;
                for id in finished {
                    self.auto_summarize(id);
                }
                if meeting::active(&self.meetings)
                    .is_none_or(|meeting| meeting.status == MeetingStatus::Transcribing)
                {
                    self.meeting_stop_pending = false;
                }
                self.meetings_error = None;
                if self
                    .selected_meeting
                    .as_ref()
                    .is_some_and(|selected| !self.meetings.iter().any(|item| &item.id == selected))
                {
                    self.selected_meeting = None;
                    self.meeting_transcript = MeetingTranscript::Empty;
                } else if self.selected_meeting.is_some() {
                    self.load_selected_meeting();
                }
            }
            Err(error) => {
                tracing::error!(%error, "could not list meetings");
                self.meetings_error = Some(error.to_string());
            }
        }
    }

    fn load_selected_meeting(&mut self) {
        let Some(id) = self.selected_meeting.clone() else {
            self.meeting_transcript = MeetingTranscript::Empty;
            self.meeting_transcript_id = None;
            return;
        };
        let selection_changed = self.meeting_transcript_id.as_deref() != Some(&id);
        if selection_changed {
            self.meeting_transcript_id = Some(id.clone());
            self.meeting_transcript_scroll = ScrollHandle::new();
        }
        let previous_lines = match &self.meeting_transcript {
            MeetingTranscript::Loaded(lines) if !selection_changed => Some(lines.clone()),
            MeetingTranscript::Empty
            | MeetingTranscript::Loaded(_)
            | MeetingTranscript::Unavailable(_) => None,
        };
        let was_following = previous_lines.as_ref().is_none_or(|lines| {
            lines.is_empty()
                || self.meeting_transcript_scroll.max_offset().height
                    + self.meeting_transcript_scroll.offset().y
                    <= px(48.0)
        });
        let selected = self.meetings.iter().find(|meeting| meeting.id == id);
        let speakers = selected.and_then(|meeting| meeting.speakers.clone());
        let you = selected
            .and_then(|meeting| meeting.details.as_ref())
            .and_then(|details| details.you.clone())
            .or_else(|| Some(profile_display_name(&self.settings)));
        self.meeting_transcript = match self.meeting_transcript_reader.read(&id) {
            Ok(entries) => MeetingTranscript::Loaded({
                self.meeting_you_talk_ms = entries
                    .iter()
                    .filter(|entry| entry.source == meeting::MeetingSource::Microphone)
                    .map(|entry| entry.end_ms.saturating_sub(entry.start_ms))
                    .sum();
                meeting::coalesce_transcript(entries)
                    .into_iter()
                    .scan(None, |previous_end, entry| {
                        let pause_before_ms = previous_end
                            .map(|end| entry.start_ms.saturating_sub(end))
                            .filter(|pause| *pause >= 8_000);
                        *previous_end =
                            Some(previous_end.map_or(entry.end_ms, |end| end.max(entry.end_ms)));
                        Some(TranscriptLine {
                            speaker: entry.source,
                            speaker_id: entry.speaker,
                            name: meeting::speaker_name(&entry, speakers.as_ref(), you.as_deref()),
                            at: meeting::format_duration(entry.start_ms),
                            text: entry.text,
                            pause_before_ms,
                        })
                    })
                    .collect()
            }),
            Err(error) => MeetingTranscript::Unavailable(error.to_string()),
        };
        if !selection_changed
            && matches!(
                &self.meeting_transcript,
                MeetingTranscript::Loaded(lines) if was_following && previous_lines.as_ref() != Some(lines)
            )
        {
            self.meeting_transcript_scroll.scroll_to_bottom();
        }
    }

    fn reload_events(&mut self) {
        if !matches!(self.pane, Pane::Commands | Pane::Activity) {
            return;
        }
        let selected = self
            .selected_event
            .and_then(|index| self.events.get(index))
            .cloned();
        self.activity.refresh(&mut self.event_reader);
        if self.activity.error.is_some() {
            return;
        }
        self.events = self.event_reader.recent(ACTIVITY_LIMIT);
        self.current_context = activity_context(&self.event_reader);
        self.selected_event =
            selected.and_then(|selected| self.events.iter().position(|event| event == &selected));
    }

    fn settings_search_input(initial: &str, cx: &mut Context<Self>) -> ProcessingInput {
        let entity = cx.new(|cx| TextInput::picker(cx, "Search settings", initial));
        let changed = cx.subscribe(&entity, |this, _, _: &TextChanged, cx| {
            this.settings_search_selected = 0;
            cx.notify();
        });
        let navigate = cx.subscribe(&entity, |this, _, event: &TextNavigate, cx| {
            let count = this.settings_search_results(cx).len();
            if count > 0 {
                let next = this.settings_search_selected as i32 + event.0;
                this.settings_search_selected = next.clamp(0, count as i32 - 1) as usize;
                cx.notify();
            }
        });
        let submitted = cx.subscribe(&entity, |this, _, _: &TextSubmitted, cx| {
            let results = this.settings_search_results(cx);
            if let Some(page) = results
                .get(this.settings_search_selected)
                .or(results.first())
                .map(|entry| entry.page)
            {
                this.open_settings_search_result(page, cx);
            }
        });
        let dismissed = cx.subscribe(&entity, |this, _, _: &TextDismissed, cx| {
            this.clear_settings_search(cx);
        });
        ProcessingInput {
            entity,
            _subscriptions: vec![changed, navigate, submitted, dismissed],
        }
    }

    /// The settings matching the sidebar search, on pages this build shows.
    fn settings_search_results(&self, cx: &App) -> Vec<&'static SearchEntry<Pane>> {
        let query = self.settings_search.entity.read(cx).text().to_string();
        let panes = Pane::all(crate::DEVELOPER_FEATURES_ENABLED);
        crate::settings_search::search(SETTINGS_INDEX, &query)
            .into_iter()
            .filter(|entry| panes.contains(&entry.page))
            .collect()
    }

    fn open_settings_search_result(&mut self, page: Pane, cx: &mut Context<Self>) {
        self.clear_settings_search(cx);
        self.select_pane(page, cx);
    }

    fn clear_settings_search(&mut self, cx: &mut Context<Self>) {
        self.settings_search_selected = 0;
        self.settings_search
            .entity
            .update(cx, |input, cx| input.set_text("", cx));
        cx.notify();
    }

    fn history_search_input(cx: &mut Context<Self>) -> ProcessingInput {
        let entity = cx.new(|cx| TextInput::picker(cx, "Search history", ""));
        let changed = cx.subscribe(&entity, |this, _, _: &TextChanged, cx| {
            this.reload_history(cx);
            cx.notify();
        });
        ProcessingInput {
            entity,
            _subscriptions: vec![changed],
        }
    }

    /// Refresh the newest dictations and the totals shown on Home. True when either changed.
    fn reload_home(&mut self) -> bool {
        let Some(history) = &self.history else {
            return false;
        };
        let mut entries = history.search_in_app("", None);
        entries.truncate(HOME_RECENT_ENTRIES);
        let insights = history.insights();
        let changed = entries != self.home_entries || insights != self.history_insights;
        self.home_entries = entries;
        self.history_insights = insights;
        changed
    }

    /// Refresh the bounded history snapshot for the current search query.
    fn reload_history(&mut self, cx: &App) {
        let Some(history) = &self.history else {
            self.history_entries.clear();
            self.history_insights = HistoryInsights::default();
            self.selected_history = None;
            return;
        };
        let query = self.history_search.entity.read(cx).text().to_string();
        self.history_apps = history.applications();
        if self
            .history_app_filter
            .as_ref()
            .is_some_and(|wanted| !self.history_apps.iter().any(|(name, _)| name == wanted))
        {
            self.history_app_filter = None;
        }
        self.history_entries = history.search_in_app(&query, self.history_app_filter.as_deref());
        self.history_insights = history.insights();
        if self
            .selected_history
            .is_some_and(|id| !self.history_entries.iter().any(|entry| entry.id == id))
        {
            self.selected_history = None;
        }
    }

    /// Refresh the visible history while the pane is open so entries recorded
    /// by the recognition side appear without reopening the pane.
    fn poll_history(&mut self, cx: &App) -> bool {
        if !self.preview && self.pane == Pane::Home {
            return self.reload_home();
        }
        if self.preview || self.pane != Pane::History || self.history.is_none() {
            return false;
        }
        let previous = std::mem::take(&mut self.history_entries);
        self.reload_history(cx);
        self.history_entries != previous
    }

    fn set_history_retention(&mut self, retention: HistoryRetention, cx: &mut Context<Self>) {
        if self.settings.history_retention == retention {
            return;
        }
        if !self.update_settings(cx, |settings| settings.history_retention = retention) {
            return;
        }
        if let Some(history) = &self.history
            && let Err(error) = history.set_retention(retention)
        {
            self.history_error = Some(error.to_string());
        }
        self.reload_history(cx);
        cx.notify();
    }

    fn copy_history_entry(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(entry) = self.history_entries.iter().find(|entry| entry.id == id) else {
            return;
        };
        match arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.set_text(entry.final_text.clone()))
        {
            Ok(()) => {
                self.history_copied = Some(id);
                self.history_copied_original = None;
                self.history_error = None;
            }
            Err(error) => self.history_error = Some(error.to_string()),
        }
        cx.notify();
    }

    /// Copy the MCP server entry an AI app needs to reach `Hello mcp`.
    fn copy_mcp_setup(&mut self, cx: &mut Context<Self>) {
        let command = std::env::current_exe()
            .ok()
            .filter(|path| path.ends_with("Contents/MacOS/Hello"))
            .unwrap_or_else(|| "/Applications/Hello.app/Contents/MacOS/Hello".into());
        let setup = serde_json::json!({
            "mcpServers": {"hello": {"command": command, "args": ["mcp"]}}
        });
        let text = serde_json::to_string_pretty(&setup).unwrap_or_default();
        if arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.set_text(text))
            .is_ok()
        {
            self.mcp_setup_copied = true;
        }
        cx.notify();
    }

    /// Copy what was said, before smart editing and AI polish, to undo their changes.
    fn copy_history_original(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(entry) = self.history_entries.iter().find(|entry| entry.id == id) else {
            return;
        };
        match arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.set_text(entry.raw_text.clone()))
        {
            Ok(()) => {
                self.history_copied_original = Some(id);
                self.history_copied = None;
                self.history_error = None;
            }
            Err(error) => self.history_error = Some(error.to_string()),
        }
        cx.notify();
    }

    fn set_history_app_filter(&mut self, application: Option<String>, cx: &mut Context<Self>) {
        self.history_app_menu_open = false;
        if self.history_app_filter != application {
            self.history_app_filter = application;
            self.selected_history = None;
            self.reload_history(cx);
        }
        cx.notify();
    }

    /// Run AI polish again on what was said, as the dictation pipeline would (smart editing
    /// first, the dictionary after), and copy the result.
    fn repolish_history_entry(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(entry) = self.history_entries.iter().find(|entry| entry.id == id) else {
            return;
        };
        if self
            .history_repolish
            .as_ref()
            .is_some_and(|repolish| repolish.running.is_some())
        {
            return;
        }
        let spoken = crate::smart_editing::strip_press_enter(&entry.raw_text)
            .filter(|rest| !rest.is_empty())
            .unwrap_or_else(|| entry.raw_text.clone());
        let text = crate::smart_editing::apply(&spoken, crate::app_settings::smart_editing());
        let context = crate::context::ContextSnapshot {
            application: entry.application.clone(),
            ..Default::default()
        };
        let (sender, receiver) = sync_channel(1);
        thread::spawn(move || {
            let result = crate::polish::repolish(&text, &context)
                .map(|polished| crate::dictionary::apply(&polished, true));
            let _ = sender.send(result);
        });
        self.history_repolish = Some(HistoryRepolish {
            id,
            running: Some(receiver),
            result: None,
        });
        cx.notify();
    }

    fn poll_history_repolish(&mut self) -> bool {
        let Some(repolish) = self.history_repolish.as_mut() else {
            return false;
        };
        let Some(running) = &repolish.running else {
            return false;
        };
        let result = match running.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("AI polish stopped unexpectedly.".to_string())
            }
        };
        let result = result.and_then(|text| {
            arboard::Clipboard::new()
                .and_then(|mut clipboard| clipboard.set_text(text.clone()))
                .map(|()| text)
                .map_err(|error| format!("Polished, but copying failed: {error}"))
        });
        repolish.running = None;
        repolish.result = Some(result);
        true
    }

    fn delete_history_entry(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(history) = &self.history {
            match history.delete(id) {
                Ok(deleted) => self.history_deleted = deleted.map(|entry| (entry, Instant::now())),
                Err(error) => self.history_error = Some(error.to_string()),
            }
            self.reload_history(cx);
        }
        cx.notify();
    }

    fn undo_history_delete(&mut self, cx: &mut Context<Self>) {
        if let Some((entry, _)) = self.history_deleted.take()
            && let Some(history) = &self.history
        {
            if let Err(error) = history.restore(entry) {
                self.history_error = Some(error.to_string());
            }
            self.reload_history(cx);
            self.reload_home();
        }
        cx.notify();
    }

    /// The offer to undo a delete goes away by itself.
    fn expire_history_undo(&mut self) -> bool {
        const OFFERED: Duration = Duration::from_secs(8);
        self.history_deleted
            .take_if(|(_, deleted)| deleted.elapsed() >= OFFERED)
            .is_some()
    }

    /// "Dictation deleted. Undo", at the bottom of the window.
    fn render_history_undo(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let sample = self.preview && std::env::var_os("HELLO_PREVIEW_UNDO").is_some();
        (self.history_deleted.is_some() || sample).then(|| {
            deferred(
                div()
                    .absolute()
                    .bottom(px(24.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .id("history-undo")
                            .occlude()
                            .pl_4()
                            .pr_2()
                            .py_2()
                            .flex()
                            .items_center()
                            .gap_3()
                            .rounded(px(12.0))
                            .border_1()
                            .border_color(rgba(0xffffff1f))
                            .bg(rgb(POPOVER))
                            .shadow_lg()
                            .text_size(px(12.5))
                            .text_color(rgb(TEXT))
                            .child("Dictation deleted")
                            .child(
                                glyph_button(Glyph::Undo, "Undo")
                                    .id("history-undo-button")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.undo_history_delete(cx)
                                    })),
                            ),
                    ),
            )
            .into_any_element()
        })
    }

    fn clear_history(&mut self, cx: &mut Context<Self>) {
        if !self.history_clear_armed {
            self.history_clear_armed = true;
            cx.notify();
            return;
        }
        self.history_clear_armed = false;
        self.history_deleted = None;
        if let Some(history) = &self.history {
            if let Err(error) = history.clear() {
                self.history_error = Some(error.to_string());
            }
            self.reload_history(cx);
        }
        cx.notify();
    }

    fn render_history(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if self.shows_detail(Pane::History) {
            let detail = self.render_history_detail(cx);
            return self.detail_page("History", None, detail, cx);
        }
        let retention = self.settings.history_retention;
        let search = div().w(px(130.0)).child(self.history_search.entity.clone());
        let clear_armed = self.history_clear_armed;
        let more = more_button(self.history_retention_open)
            .id("history-more")
            .on_click(cx.listener(|this, event, _, cx| {
                if !this.click_closed_menu(MenuKey::HistoryRetention, event) {
                    this.history_retention_open = !this.history_retention_open;
                }
                this.history_app_menu_open = false;
                cx.notify();
            }));
        let more = div()
            .relative()
            .child(more)
            .when(self.history_retention_open, |control| {
                control.child(deferred(
                    more_menu(190.0)
                        .right_0()
                        .id("history-more-menu")
                        .on_mouse_down_out(cx.listener(|this, event, _, cx| {
                            this.note_menu_dismissed(MenuKey::HistoryRetention, event);
                            this.history_retention_open = false;
                            this.history_clear_armed = false;
                            cx.notify();
                        }))
                        .child(
                            div()
                                .px(px(8.0))
                                .py(px(5.0))
                                .child(small_caps("Keep dictations".into())),
                        )
                        .children(HistoryRetention::ALL.into_iter().enumerate().map(
                            |(index, choice)| {
                                compact_button(choice.label())
                                    .id(("history-retention-choice", index))
                                    .w_full()
                                    .when(choice == retention, |item| {
                                        item.bg(tone(SURFACE_SELECTED))
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.history_retention_open = false;
                                        this.history_clear_armed = false;
                                        this.set_history_retention(choice, cx);
                                        cx.notify();
                                    }))
                            },
                        ))
                        .child(menu_line())
                        .child(
                            menu_item(
                                Glyph::Trash,
                                if clear_armed {
                                    "Delete everything?"
                                } else {
                                    "Clear history"
                                },
                                true,
                            )
                            .id("history-clear")
                            .cursor_pointer()
                            .when(clear_armed, |item| item.bg(rgb(DANGER_SURFACE)))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    // The first click asks, the second clears.
                                    this.history_retention_open = !clear_armed;
                                    this.clear_history(cx);
                                },
                            )),
                        ),
                ))
            });
        let app_label = match &self.history_app_filter {
            Some(name) if name.chars().count() > 12 => {
                format!("{}\u{2026}", name.chars().take(11).collect::<String>())
            }
            Some(name) => name.clone(),
            None => "All apps".into(),
        };
        // The chosen app's own icon on the button, or the apps glyph for all apps.
        let app_button = match &self.history_app_filter {
            Some(name) => header_button(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(application_icon(
                        self.application_catalog.application_named(name),
                        Some(name),
                        16.0,
                    ))
                    .child(app_label),
            ),
            None => glyph_button(Glyph::Apps, app_label),
        }
        .id("history-app-filter")
        .when(self.history_app_filter.is_some(), |button| {
            button.bg(tone(SURFACE_SELECTED))
        })
        .on_click(cx.listener(|this, event, _, cx| {
            if !this.click_closed_menu(MenuKey::HistoryApps, event) {
                this.history_app_menu_open = !this.history_app_menu_open;
            }
            this.history_retention_open = false;
            cx.notify();
        }));
        // Each choice: the filter, its icon, its name and how many dictations it has.
        let app_choices: Vec<(Option<String>, AnyElement, String, Option<usize>)> =
            std::iter::once((
                None,
                glyph(Glyph::Apps, 15.0, TEXT_SOFT).into_any_element(),
                "All apps".to_string(),
                None,
            ))
            .chain(
                self.history_apps
                    .iter()
                    .take(HISTORY_FILTER_APPS)
                    .map(|(name, count)| {
                        (
                            Some(name.clone()),
                            application_icon(
                                self.application_catalog.application_named(name),
                                Some(name),
                                18.0,
                            ),
                            name.clone(),
                            Some(*count),
                        )
                    }),
            )
            .collect();
        let current_app = self.history_app_filter.clone();
        let app_control =
            div()
                .relative()
                .child(app_button)
                .when(self.history_app_menu_open, |control| {
                    control.child(deferred(
                        div()
                            .id("history-app-menu")
                            .absolute()
                            .top(px(36.0))
                            .right_0()
                            .w(px(240.0))
                            .p_1()
                            .rounded(px(12.0))
                            .border_1()
                            .border_color(rgba(0xffffff1f))
                            .bg(rgb(POPOVER))
                            .shadow_lg()
                            .occlude()
                            .on_mouse_down_out(cx.listener(|this, event, _, cx| {
                                this.note_menu_dismissed(MenuKey::HistoryApps, event);
                                this.history_app_menu_open = false;
                                cx.notify();
                            }))
                            .children(app_choices.into_iter().enumerate().map(
                                |(index, (choice, icon, name, count))| {
                                    let selected = choice == current_app;
                                    compact_button(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(9.0))
                                            .child(
                                                div()
                                                    .w(px(18.0))
                                                    .flex_none()
                                                    .flex()
                                                    .justify_center()
                                                    .child(icon),
                                            )
                                            .child(div().flex_1().min_w_0().truncate().child(name))
                                            .when_some(count, |row, count| {
                                                row.child(
                                                    div()
                                                        .flex_none()
                                                        .text_color(rgb(MUTED))
                                                        .child(format_count(count)),
                                                )
                                            }),
                                    )
                                    .id(("history-app-choice", index))
                                    .w_full()
                                    .px(px(8.0))
                                    .when(selected, |item| item.bg(tone(SURFACE_SELECTED)))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.set_history_app_filter(choice.clone(), cx);
                                        },
                                    ))
                                },
                            )),
                    ))
                });
        let header_action = div()
            .flex()
            .items_center()
            .gap_2()
            .child(search)
            .child(app_control)
            .child(more)
            .into_any_element();
        // Row: padding, time, text, app, arrow, and the gaps between them.
        let text_width =
            (page_width(window) - 2.0 - 36.0 - 66.0 - HISTORY_APP_WIDTH - 14.0 - 42.0).max(160.0);
        let preview_chars = history_preview_chars(text_width);
        let mut sections: Vec<AnyElement> = Vec::new();
        let mut rows: Vec<AnyElement> = Vec::new();
        for (index, entry) in self.history_entries.iter().enumerate() {
            let day = history_day_label(entry.timestamp_ms);
            let same_day = |other: Option<&HistoryEntry>| {
                other.is_some_and(|other| history_day_label(other.timestamp_ms) == day)
            };
            let first = rows.is_empty();
            let last = !same_day(self.history_entries.get(index + 1));
            let id = entry.id;
            let preview = history_preview(&entry.final_text, preview_chars);
            let application = entry.application.clone();
            let app_icon = application.as_deref().map(|name| {
                application_icon(
                    self.application_catalog.application_named(name),
                    Some(name),
                    16.0,
                )
            });
            let group: SharedString = format!("history-row-{index}").into();
            let copied = self.history_copied == Some(id);
            let hover = hover_bar(group.clone(), copied)
                .child(
                    hover_icon(
                        ("history-row-copy", index),
                        if copied { Glyph::Check } else { Glyph::Copy },
                        if copied { POSITIVE } else { TEXT_SOFT },
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.copy_history_entry(id, cx);
                    })),
                )
                .child(
                    hover_icon(("history-row-delete", index), Glyph::Trash, TEXT_SOFT).on_click(
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.delete_history_entry(id, cx);
                        }),
                    ),
                );
            rows.push(
                page_row(first, last)
                    .id(("history-entry", index))
                    .relative()
                    .group(group)
                    .child(
                        div()
                            .w(px(66.0))
                            .flex_none()
                            .text_size(px(12.5))
                            .text_color(rgb(MUTED))
                            .child(clock_time(entry.timestamp_ms)),
                    )
                    .child(
                        div()
                            .w(px(text_width))
                            .flex_none()
                            .text_size(px(13.5))
                            .line_height(px(20.0))
                            .text_color(rgb(TEXT))
                            .line_clamp(2)
                            .text_ellipsis()
                            .child(preview),
                    )
                    .child(
                        div()
                            .w(px(HISTORY_APP_WIDTH))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .children(app_icon)
                            .child(
                                one_line(application.unwrap_or_default(), HISTORY_APP_WIDTH - 23.0)
                                    .text_size(px(12.0))
                                    .text_color(rgb(MUTED)),
                            ),
                    )
                    .child(glyph(Glyph::ChevronRight, 14.0, FAINT))
                    .child(hover)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_history = Some(id);
                        this.history_clear_armed = false;
                        this.detail_open = true;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
            if last {
                sections.push(small_caps_label(format!("{day} \u{b7} {}", rows.len())));
                sections.push(
                    plain_list()
                        .children(std::mem::take(&mut rows))
                        .into_any_element(),
                );
            }
        }
        let empty = if retention.is_off() {
            Some("History is off. New dictations are not retained.")
        } else if !self.history_entries.is_empty() || self.history_error.is_some() {
            None
        } else if self.history_app_filter.is_some() {
            Some("No dictations into this app match.")
        } else {
            Some("No dictations retained yet.")
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(pane_header_with_action("History", Some(header_action)))
            .child(page_list(
                "history-list",
                div()
                    .w_full()
                    .when_some(empty, |list, message| list.child(empty_card(message)))
                    .when_some(self.history_error.clone(), |list, error| {
                        list.child(
                            compact_panel()
                                .child(error_message("History could not be loaded.", error)),
                        )
                    })
                    .children(sections),
            ))
            .into_any_element()
    }

    /// The dictation that was opened, while it is still in the list.
    fn chosen_history(&self) -> Option<u64> {
        self.selected_history
            .filter(|id| self.history_entries.iter().any(|entry| entry.id == *id))
    }

    fn render_history_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(entry) = self
            .chosen_history()
            .and_then(|id| self.history_entries.iter().find(|entry| entry.id == id))
        else {
            return detail_placeholder("Your dictations will appear here.");
        };
        let id = entry.id;
        let copied = self.history_copied == Some(id);
        let show_raw = entry.raw_text.trim() != entry.final_text.trim();
        let can_repolish = self.settings.polish.enabled
            && matches!(entry.kind, HistoryKind::Dictation | HistoryKind::Send);
        let repolish = self
            .history_repolish
            .as_ref()
            .filter(|repolish| repolish.id == id);
        let repolishing = repolish.is_some_and(|repolish| repolish.running.is_some());
        let repolished = repolish.and_then(|repolish| repolish.result.clone());
        let words = entry.final_text.split_whitespace().count();
        let when = format!(
            "{} at {}",
            history_day_label(entry.timestamp_ms),
            clock_time(entry.timestamp_ms)
        );
        let app_chip = entry.application.clone().map(|name| {
            icon_chip(
                application_icon(
                    self.application_catalog.application_named(&name),
                    Some(&name),
                    15.0,
                ),
                name.clone(),
            )
        });
        let mut stats: Vec<(Glyph, String)> = vec![(
            Glyph::Text,
            format!("{words} word{}", if words == 1 { "" } else { "s" }),
        )];
        if entry.audio_ms > 0 {
            stats.push((Glyph::Mic, format_duration_ms(entry.audio_ms)));
        }
        if entry.inference_ms > 0 {
            stats.push((
                Glyph::Bolt,
                format!("Transcribed in {}", format_duration_ms(entry.inference_ms)),
            ));
        }
        if let Some(processing) = &entry.processing {
            let mut summary = format!(
                "{} · {}",
                processing.profile,
                format_duration_ms(processing.latency_ms)
            );
            if let Some(fallback) = &processing.fallback {
                summary.push_str(&format!(" · fell back: {fallback}"));
            }
            stats.push((Glyph::Wand, summary));
        }
        let detail_button = |icon: Glyph, label: &'static str, id_suffix: &'static str| {
            glyph_button(icon, label).id(SharedString::from(format!("history-action-{id_suffix}")))
        };
        let text_card = |label: &'static str, text: String, primary: bool| {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(MUTED))
                        .child(label),
                )
                .child(
                    div()
                        .w_full()
                        .px_4()
                        .py(px(14.0))
                        .rounded(px(12.0))
                        .border_1()
                        .border_color(rgb(0x303037))
                        .bg(tone(CANVAS))
                        .text_size(px(if primary { 14.0 } else { 12.5 }))
                        .line_height(px(if primary { 22.0 } else { 19.0 }))
                        .text_color(rgb(if primary { TEXT } else { MUTED }))
                        .child(text),
                )
        };
        div()
            .id("history-detail")
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .overflow_y_scroll()
            .pb_8()
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap_3()
                            .child(
                                div().flex().items_center().gap_3().child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.0))
                                        .child(
                                            div()
                                                .text_size(px(16.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(entry.kind.label()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(rgb(MUTED))
                                                .child(when),
                                        ),
                                ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        detail_button(
                                            Glyph::Copy,
                                            if copied { "Copied" } else { "Copy" },
                                            "copy",
                                        )
                                        .when(copied, |button| {
                                            button
                                                .border_color(rgb(0x2a5a3a))
                                                .text_color(rgb(POSITIVE))
                                        })
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.copy_history_entry(id, cx)
                                            }),
                                        ),
                                    )
                                    .when(can_repolish, |actions| {
                                        actions.child(
                                            detail_button(
                                                Glyph::Wand,
                                                if repolishing {
                                                    "Polishing\u{2026}"
                                                } else {
                                                    "Polish again"
                                                },
                                                "polish-again",
                                            )
                                            .on_click(
                                                cx.listener(move |this, _, _, cx| {
                                                    this.repolish_history_entry(id, cx)
                                                }),
                                            ),
                                        )
                                    })
                                    .child(
                                        detail_button(
                                            Glyph::Book,
                                            "Add to Dictionary",
                                            "add-to-dictionary",
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.add_history_entry_to_dictionary(id, window, cx)
                                            }),
                                        ),
                                    )
                                    .child(
                                        detail_button(Glyph::Trash, "Delete", "delete")
                                            .hover(|button| {
                                                button
                                                    .bg(rgb(DANGER_SURFACE))
                                                    .text_color(rgb(NEGATIVE))
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.delete_history_entry(id, cx)
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .when_some(app_chip, |chips, chip| chips.child(chip))
                            .children(stats.into_iter().map(|(icon, label)| {
                                icon_chip(glyph(icon, 12.0, 0x98989d), label)
                            })),
                    )
                    .child(text_card("Final text", entry.final_text.clone(), true))
                    .when_some(repolished, |detail, result| match result {
                        Ok(text) => detail.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(text_card("Polished again", text, false))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(rgb(POSITIVE))
                                        .child("Copied. Paste it where you need it."),
                                ),
                        ),
                        Err(error) => detail.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(NEGATIVE))
                                .child(error),
                        ),
                    })
                    .when(show_raw, |detail| {
                        let copied_original = self.history_copied_original == Some(id);
                        detail.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(text_card("What you said", entry.raw_text.clone(), false))
                                .child(
                                    div().flex().child(
                                        detail_button(
                                            Glyph::Copy,
                                            if copied_original {
                                                "Copied"
                                            } else {
                                                "Copy what you said"
                                            },
                                            "copy-original",
                                        )
                                        .when(copied_original, |button| {
                                            button
                                                .border_color(rgb(0x2a5a3a))
                                                .text_color(rgb(POSITIVE))
                                        })
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.copy_history_original(id, cx)
                                            }),
                                        ),
                                    ),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_navigation(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut groups: Vec<(&'static str, Vec<AnyElement>)> = Vec::new();
        for (index, pane) in Pane::all(crate::DEVELOPER_FEATURES_ENABLED)
            .into_iter()
            .enumerate()
        {
            // Settings pages open in the Settings sheet, and some pages belong to another.
            if pane.is_sheet() || pane.sidebar_page() != pane {
                continue;
            }
            let selected = self.main_pane.sidebar_page() == pane;
            let (label, icon) = pane.sidebar_item();
            let item = navigation_item(icon, selected)
                .id(("app-nav", index))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.detail_open = false;
                    this.select_pane(pane, cx);
                }))
                .into_any_element();
            match groups.last_mut() {
                Some((group, items)) if *group == pane.group() => items.push(item),
                _ => groups.push((pane.group(), vec![item])),
            }
        }
        let help_button = sidebar_icon_button(NavigationIcon::Help, self.help_menu_open)
            .id("sidebar-help")
            .when(!self.help_menu_open, |button| button.tooltip(hint("Help")))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.help_menu_open = !this.help_menu_open;
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
        let help_menu = self.help_menu_open.then(|| self.render_help_menu(cx));
        let account_open = self.pane == Pane::Account;
        let settings_open = self.pane.is_sheet() && !account_open;
        let settings_button = sidebar_icon_button(NavigationIcon::Preferences, settings_open)
            .id("sidebar-settings")
            .when(!self.pane.is_sheet(), |button| {
                button.tooltip(hint("Settings"))
            })
            .on_click(cx.listener(|this, _, _, cx| {
                let tab = this.sheet_tab;
                this.select_pane(tab, cx);
            }));
        let name = profile_display_name(&self.settings);
        let profile = div()
            .id("sidebar-profile")
            .h(px(SIDEBAR_FOOTER_HEIGHT))
            .flex_1()
            .min_w_0()
            .px(px(6.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .rounded(px(8.0))
            .when(account_open, |row| {
                row.bg(rgb(crate::desktop_ui::NAV_SELECTED))
            })
            .when(!account_open, |row| {
                row.hover(|row| row.bg(rgb(crate::desktop_ui::NAV_HOVER)))
            })
            .child(profile_avatar(&name, 24.0))
            .child(
                // A fixed width, so that a long name ends in "…".
                div()
                    .w(px(SIDEBAR_NAME_WIDTH))
                    .flex_none()
                    .overflow_hidden()
                    .line_clamp(1)
                    .text_ellipsis()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(TEXT))
                    .child(name),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.select_pane(Pane::Account, cx);
            }));
        let footer = div()
            .flex_none()
            .pt(px(8.0))
            .border_t_1()
            .border_color(tone(LINE))
            .flex()
            .items_center()
            .gap(px(2.0))
            .child(profile)
            .child(help_button)
            .child(settings_button);
        let brand = div()
            .px(px(8.0))
            .pt(px(8.0))
            .pb(px(2.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(9.0))
            .child(img(app_mark()).size(px(26.0)).flex_none())
            .child(
                div()
                    .font_family("Avenir Next")
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(21.0))
                    .line_height(px(30.0))
                    .text_color(rgb(TEXT))
                    .child("Hello"),
            );
        let panel = sidebar_frame()
            .relative()
            .w(px(SIDEBAR_PANEL_WIDTH))
            .h_full()
            .px(px(8.0))
            .pt(px(6.0))
            .pb(px(10.0))
            .flex()
            .flex_col()
            // Room for the window buttons.
            .child(div().h(px(TITLE_BAR_HEIGHT)).flex_none())
            .child(brand)
            .child(
                // In a low window only the pages scroll; the profile, Help and Settings stay in view.
                div()
                    .id("sidebar-pages")
                    .flex_1()
                    .min_h_0()
                    .mb(px(8.0))
                    .overflow_y_scroll()
                    .children(groups.into_iter().map(|(group, items)| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .when(!group.is_empty(), |section| {
                                section.child(
                                    div()
                                        .px(px(8.0))
                                        .pt(px(14.0))
                                        .pb(px(4.0))
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(FAINT))
                                        .child(group.to_uppercase()),
                                )
                            })
                            .children(items)
                    })),
            )
            // The version lives in Settings → General; the sidebar only flags an update.
            .children(
                sidebar_update_button(self.update_status, self.preview)
                    .map(|button| button.mb_2().justify_center()),
            )
            .child(footer)
            .children(help_menu);
        div()
            .flex_none()
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .p(px(crate::desktop_ui::SIDEBAR_GAP))
            .child(panel)
            .into_any_element()
    }

    /// Help: what's new, shortcuts, reporting a problem and the log folder.
    fn render_help_menu(&mut self, cx: &mut Context<Self>) -> AnyElement {
        const RELEASES: &str = "https://github.com/dhruba-datta/hello/releases";
        const ISSUES: &str = "https://github.com/dhruba-datta/hello/issues/new";
        const WEBSITE: &str = "https://hello.minutecampus.com";
        let item = |id: &'static str, icon: Glyph, label: &'static str| {
            menu_item(icon, label, false).id(id)
        };
        // Like the other menus: act on mouse down, before the window's own mouse-down
        // handler closes the menu.
        let open = |target: &'static str| {
            move |this: &mut Self, _: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.help_menu_open = false;
                open_externally(target);
                cx.stop_propagation();
                cx.notify();
            }
        };
        div()
            .id("help-menu")
            .absolute()
            .left(px(8.0))
            .bottom(px(SIDEBAR_FOOTER_HEIGHT + 16.0))
            .w(px(SIDEBAR_PANEL_WIDTH - 18.0))
            .p(px(5.0))
            .flex()
            .flex_col()
            .rounded(px(10.0))
            .border_1()
            .border_color(tone(LINE))
            .bg(rgb(POPOVER))
            .shadow_lg()
            .child(
                item("help-whats-new", Glyph::Gift, "What's new")
                    .on_mouse_down(MouseButton::Left, cx.listener(open(RELEASES))),
            )
            .child(
                item("help-shortcuts", Glyph::Keyboard, "Keyboard shortcuts").on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.help_menu_open = false;
                        cx.stop_propagation();
                        this.select_pane(Pane::Settings, cx);
                    }),
                ),
            )
            .child(
                item("help-website", Glyph::Globe, "Hello website")
                    .on_mouse_down(MouseButton::Left, cx.listener(open(WEBSITE))),
            )
            .child(div().my(px(4.0)).h(px(1.0)).bg(tone(LINE)))
            .child(
                item("help-report", Glyph::Bug, "Report a problem")
                    .on_mouse_down(MouseButton::Left, cx.listener(open(ISSUES))),
            )
            .child(
                item("help-logs", Glyph::Folder, "Open the log folder").on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.help_menu_open = false;
                        if let Ok(logs) = crate::app_paths::logs_dir() {
                            open_externally(&logs.to_string_lossy());
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }),
                ),
            )
            .into_any_element()
    }

    fn close_settings_sheet(&mut self, cx: &mut Context<Self>) {
        let page = self.main_pane;
        self.select_pane(page, cx);
    }

    /// Settings as a sheet over the current page: tabs and the settings search on the
    /// left, the chosen settings page on the right.
    fn render_settings_sheet(
        &mut self,
        body: AnyElement,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // While searching, matching settings take the place of the tabs.
        let searching = !self
            .settings_search
            .entity
            .read(cx)
            .text()
            .trim()
            .is_empty();
        let mut nav: Vec<AnyElement> = Vec::new();
        if searching {
            let results = self.settings_search_results(cx);
            let selected = self
                .settings_search_selected
                .min(results.len().saturating_sub(1));
            if results.is_empty() {
                nav.push(
                    div()
                        .px_2()
                        .pt_3()
                        .text_size(px(12.0))
                        .text_color(rgb(MUTED))
                        .child("No settings match.")
                        .into_any_element(),
                );
            }
            for (index, entry) in results.into_iter().enumerate() {
                let page = entry.page;
                nav.push(
                    navigation_item(page.icon(), index == selected)
                        .id(("settings-search-result", index))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(entry.title),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(10.5))
                                .text_color(rgb(FAINT))
                                .child(page.label()),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_settings_search_result(page, cx);
                        }))
                        .into_any_element(),
                );
            }
        } else {
            for (index, (tab, heading)) in Pane::SHEET_TABS.into_iter().enumerate() {
                if let Some(heading) = heading {
                    nav.push(
                        div()
                            .px(px(8.0))
                            .pt(px(if index == 0 { 8.0 } else { 16.0 }))
                            .pb(px(4.0))
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(FAINT))
                            .child(heading.to_uppercase())
                            .into_any_element(),
                    );
                }
                nav.push(
                    navigation_item(tab.icon(), self.pane == tab)
                        .id(("settings-tab", index))
                        .child(tab.label())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.sheet_detail_open = false;
                            this.select_pane(tab, cx);
                        }))
                        .into_any_element(),
                );
            }
        }
        let width = settings_sheet_width(viewport);
        let height = (f32::from(viewport.height) - 88.0).clamp(420.0, 680.0);
        div()
            .id("settings-sheet-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x00000080))
            .on_click(cx.listener(|this, _, _, cx| this.close_settings_sheet(cx)))
            .child(
                div()
                    .id("settings-sheet")
                    .relative()
                    .w(px(width))
                    .h(px(height))
                    .flex()
                    .rounded(px(16.0))
                    .border_1()
                    .border_color(tone(LINE))
                    .bg(tone(crate::desktop_ui::CONTENT))
                    .shadow_lg()
                    .overflow_hidden()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .w(px(SETTINGS_TABS_WIDTH))
                            .h_full()
                            .flex_none()
                            .px(px(10.0))
                            .pt(px(16.0))
                            .pb(px(12.0))
                            .flex()
                            .flex_col()
                            .bg(tone(crate::desktop_ui::WINDOW))
                            .child(div().pb_1().child(self.settings_search.entity.clone()))
                            .child(
                                div()
                                    .id("settings-sheet-tabs")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.0))
                                    .children(nav),
                            )
                            .child(
                                div()
                                    .px(px(8.0))
                                    .pt_2()
                                    .text_size(px(11.0))
                                    .text_color(rgb(FAINT))
                                    .child(format!("Hello {APP_VERSION} · Minute Campus")),
                            ),
                    )
                    .child(div().flex_1().min_w_0().h_full().child(body))
                    .child(
                        div()
                            .id("settings-sheet-close")
                            .absolute()
                            .top(px(12.0))
                            .right(px(12.0))
                            .size(px(26.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .text_size(px(12.0))
                            .text_color(rgb(MUTED))
                            .cursor_pointer()
                            .hover(|button| button.bg(tone(SURFACE_HOVER)).text_color(rgb(TEXT)))
                            .child("\u{2715}")
                            .on_click(cx.listener(|this, _, _, cx| this.close_settings_sheet(cx))),
                    ),
            )
            .into_any_element()
    }

    fn render_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // The style previews are live miniatures, so keep frames coming while visible.
        window.request_animation_frame();
        let time = self.appearance_clock.elapsed().as_secs_f32();
        let position = IndicatorPosition::resolve(self.settings.indicator_position);
        let position_spring = self.indicator_position_spring.render_position(window);
        let position_widths = [64.0, 76.0];
        let position_control = sliding_segmented_control(position_spring, &position_widths)
            .children(
                IndicatorPosition::ALL
                    .into_iter()
                    .enumerate()
                    .map(|(index, option)| {
                        sliding_segmented_item(position_widths[index], position == option)
                            .id(("indicator-position", index))
                            .child(option.label())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_indicator_position(option, cx)
                            }))
                    }),
            );
        let theme = self.settings.theme;
        let theme_spring = self.theme_spring.render_position(window);
        let theme_widths = [64.0, 64.0, 64.0];
        let theme_control = sliding_segmented_control(theme_spring, &theme_widths).children(
            ColorTheme::ALL
                .into_iter()
                .enumerate()
                .map(|(index, option)| {
                    sliding_segmented_item(theme_widths[index], theme == option)
                        .id(("color-theme", index))
                        .child(option.label())
                        .on_click(cx.listener(move |this, _, _, cx| this.set_theme(option, cx)))
                }),
        );
        let cards = IndicatorStyle::ALL
            .into_iter()
            .enumerate()
            .map(|(index, style)| {
                let selected = self.settings.indicator_style == style;
                div()
                    .id(("indicator-style-card", index))
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .rounded(px(PANEL_RADIUS))
                    .border_1()
                    .border_color(if selected {
                        rgb(ACCENT_SOFT)
                    } else {
                        tone(LINE)
                    })
                    .bg(tone(if selected { ACCENT_SURFACE } else { SURFACE }))
                    .overflow_hidden()
                    .when(!selected, |card| {
                        card.hover(|card| card.border_color(rgb(0x3a3a3a)))
                    })
                    .child(
                        // overflow_hidden clips to a rectangle, so the preview
                        // rounds its own top corners to stay inside the border.
                        div()
                            .h(px(92.0))
                            .rounded_t(px(PANEL_RADIUS - 1.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(if selected {
                                linear_gradient(
                                    180.0,
                                    linear_color_stop(rgb(0x1b2c47), 0.0),
                                    linear_color_stop(rgb(0x0e1522), 1.0),
                                )
                            } else {
                                linear_gradient(
                                    180.0,
                                    linear_color_stop(rgb(0x1d1d21), 0.0),
                                    linear_color_stop(rgb(0x111113), 1.0),
                                )
                            })
                            .border_b_1()
                            .border_color(if selected {
                                rgba(0x64b0ff40)
                            } else {
                                tone(LINE)
                            })
                            .child(indicator_preview(style, time)),
                    )
                    .child(
                        div()
                            .px_3()
                            .py_2p5()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(style.label()),
                                    )
                                    .when(selected, |row| {
                                        row.child(
                                            div().size(px(8.0)).rounded_full().bg(rgb(ACCENT_SOFT)),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(rgb(MUTED))
                                    .child(style.description()),
                            ),
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.set_indicator_style(style, cx)),
                    )
                    .into_any_element()
            });
        let mut cards = cards.peekable();
        let mut style_grid = div().flex().flex_col().gap_3();
        while cards.peek().is_some() {
            let mut row = cards.by_ref().take(STYLE_COLUMNS).collect::<Vec<_>>();
            while row.len() < STYLE_COLUMNS {
                row.push(div().flex_1().min_w(px(0.0)).into_any_element());
            }
            style_grid = style_grid.child(div().flex().flex_row().gap_3().children(row));
        }
        let alignment = self.settings.indicator_alignment;
        let alignment_spring = self.indicator_alignment_spring.render_position(window);
        let alignment_widths = [64.0, 72.0, 64.0];
        let alignment_control = sliding_segmented_control(alignment_spring, &alignment_widths)
            .children(
                IndicatorAlignment::ALL
                    .into_iter()
                    .enumerate()
                    .map(|(index, option)| {
                        sliding_segmented_item(alignment_widths[index], alignment == option)
                            .id(("indicator-alignment", index))
                            .child(option.label())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_indicator_alignment(option, cx)
                            }))
                    }),
            );
        let position_map = indicator_position_map(position, alignment, cx);
        settings_pane_titled(
            "Appearance",
            "appearance-scroll",
            div()
                .child(
                    settings_panel().child(
                        settings_row(
                            "Theme",
                            match theme {
                                ColorTheme::Auto => "Matches your Mac's light or dark setting",
                                ColorTheme::Light => "Light windows",
                                ColorTheme::Dark => "Dark windows",
                            },
                            theme_control,
                        )
                        .border_b_0()
                        .id("color-theme-setting"),
                    ),
                )
                .child(settings_section_label("INDICATOR POSITION"))
                .child(
                    settings_panel()
                        .id("indicator-position-setting")
                        .p_4()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_5()
                        .child(position_map)
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .gap_4()
                                .child(position_choice(
                                    "Top or bottom",
                                    match position {
                                        IndicatorPosition::Top => {
                                            "Near the top of the screen, by the menu bar"
                                        }
                                        IndicatorPosition::Bottom => "Just above the Dock",
                                    },
                                    position_control,
                                ))
                                .child(position_choice(
                                    "Side",
                                    match alignment {
                                        IndicatorAlignment::Left => "By the left edge",
                                        IndicatorAlignment::Center => "In the middle",
                                        IndicatorAlignment::Right => "By the right edge",
                                    },
                                    alignment_control,
                                )),
                        ),
                )
                .child(
                    div()
                        .pt_3()
                        .px_1()
                        .text_size(px(11.0))
                        .text_color(rgb(FAINT))
                        .child("Click a spot on the screen to move the indicator there. It appears on whichever display your pointer is on. You can also change it from the Dictation menu."),
                )
                .child(settings_section_label("INDICATOR STYLE"))
                .child(style_grid),
        )
    }

    fn open_history_entry(&mut self, id: u64, cx: &mut Context<Self>) {
        self.history_app_filter = None;
        self.select_pane(Pane::History, cx);
        if self.history_entries.iter().any(|entry| entry.id == id) {
            self.selected_history = Some(id);
            self.detail_open = true;
        }
        cx.notify();
    }

    /// Whether `pane` shows its chosen item instead of its list.
    fn shows_detail(&self, pane: Pane) -> bool {
        let open = if pane.is_sheet() {
            self.sheet_detail_open
        } else {
            self.detail_open
        };
        open && match pane {
            Pane::History => self.chosen_history().is_some(),
            Pane::Meetings => self
                .selected_meeting
                .as_ref()
                .is_some_and(|id| self.meetings.iter().any(|meeting| &meeting.id == id)),
            Pane::Modes => true,
            Pane::Commands => self
                .selected_command
                .as_ref()
                .is_some_and(|id| self.commands.iter().any(|command| &command.id == id)),
            _ => false,
        }
    }

    fn close_detail(&mut self, cx: &mut Context<Self>) {
        if self.pane.is_sheet() {
            self.sheet_detail_open = false;
        } else {
            self.detail_open = false;
        }
        self.meeting_delete_armed = None;
        self.meeting_menu_open = false;
        self.mode_delete_armed = false;
        cx.notify();
    }

    /// The line at the top of a page that was opened from another: a way back, and maybe an
    /// action.
    fn back_row(
        &self,
        back: &'static str,
        action: Option<AnyElement>,
        cx: &mut Context<Self>,
        go_back: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        div()
            .h(px(64.0))
            .flex_none()
            .px_8()
            .flex()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .max_w(px(PANE_CONTENT_WIDTH))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        glyph_button(Glyph::Back, back)
                            .id("page-back")
                            .on_click(cx.listener(move |this, _, _, cx| go_back(this, cx))),
                    )
                    .children(action),
            )
            .into_any_element()
    }

    /// One item on a page of its own: a way back to the list, then the item.
    fn detail_page(
        &self,
        back: &'static str,
        action: Option<AnyElement>,
        body: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.back_row(back, action, cx, Self::close_detail))
            .child(
                pane_body()
                    .px_8()
                    .child(pane_content().h_full().child(body)),
            )
            .into_any_element()
    }

    /// Home, in one column: a welcome, a banner, meetings and the newest dictations by
    /// day.
    fn render_home(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        // GPUI's flex sizing lets long text push the page wider than the window, so the column
        // gets an explicit width.
        let left_width = page_width(window);
        // Row: padding, time column, gap, text, gap, actions.
        let text_width = (left_width - 2.0 - 36.0 - 76.0 - 16.0 - 66.0).max(140.0);
        let name = profile_display_name(&self.settings);
        let first_name = name
            .split_whitespace()
            .next()
            .unwrap_or("there")
            .to_string();
        let shortcut = hotkey_binding(&self.settings, HotkeyKind::Dictation)
            .map(|binding| binding.keycaps().join(" "))
            .unwrap_or_else(|| "your shortcut".into());
        let how_to = if self.settings.double_tap_lock {
            format!(
                "Hold {shortcut} and speak in any app. Press it twice to keep listening hands-free."
            )
        } else {
            format!("Hold {shortcut} and speak in any app.")
        };
        let banner =
            (!self.settings.home_tip_dismissed).then(|| self.render_home_banner(how_to, cx));
        let meetings_card = crate::MEETINGS_ENABLED.then(|| self.render_home_meetings(cx));

        // The dictations: the newest, or what the search finds in all of History.
        let query = self.home_search.entity.read(cx).text().trim().to_string();
        let searching = self.home_search_open && !query.is_empty();
        let entries: Vec<HistoryEntry> = if searching {
            self.history
                .as_ref()
                .map(|history| {
                    let mut found = history.search_in_app(&query, None);
                    found.truncate(50);
                    found
                })
                .unwrap_or_default()
        } else {
            self.home_entries.clone()
        };
        let preview_hover = self.preview && std::env::var_os("HELLO_PREVIEW_HOVER").is_some();
        let mut sections: Vec<AnyElement> = Vec::new();
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut current_day: Option<String> = None;
        let flush = |rows: &mut Vec<AnyElement>, sections: &mut Vec<AnyElement>| {
            if !rows.is_empty() {
                sections.push(
                    plain_list()
                        .children(std::mem::take(rows))
                        .into_any_element(),
                );
            }
        };
        let search_toggle = div()
            .id("home-search-toggle")
            .size(px(26.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .cursor_pointer()
            .hover(|button| button.bg(rgb(crate::desktop_ui::NAV_HOVER)))
            .child(glyph(
                if self.home_search_open {
                    Glyph::Close
                } else {
                    Glyph::Search
                },
                15.0,
                MUTED,
            ))
            .on_click(cx.listener(|this, _, window, cx| {
                this.home_search_open = !this.home_search_open;
                if this.home_search_open {
                    this.home_search.entity.focus_handle(cx).focus(window);
                } else {
                    this.home_search
                        .entity
                        .update(cx, |input, cx| input.set_text("", cx));
                }
                cx.notify();
            }));
        let mut search_toggle = Some(search_toggle);
        let mut header = |label: String, sections: &mut Vec<AnyElement>| {
            sections.push(
                div()
                    .pt(px(22.0))
                    .pb(px(10.0))
                    .px(px(2.0))
                    .flex()
                    .items_center()
                    .child(div().flex_1().child(small_caps(label)))
                    .children(search_toggle.take())
                    .into_any_element(),
            );
        };
        if self.home_search_open {
            header(
                if searching {
                    format!("{} found", entries.len())
                } else {
                    "Search".into()
                },
                &mut sections,
            );
            sections.push(
                div()
                    .pb(px(10.0))
                    .child(self.home_search.entity.clone())
                    .into_any_element(),
            );
        }
        for (index, entry) in entries.iter().enumerate() {
            let day = history_day_label(entry.timestamp_ms);
            if current_day.as_deref() != Some(day.as_str()) {
                flush(&mut rows, &mut sections);
                if !self.home_search_open {
                    let label = if current_day.is_none() && day == "Today" {
                        "Today's dictations".to_string()
                    } else {
                        day.clone()
                    };
                    header(label, &mut sections);
                } else {
                    sections.push(small_caps_label(day.clone()));
                }
                current_day = Some(day.clone());
            }
            rows.push(
                self.render_home_row(
                    entry,
                    index,
                    text_width,
                    preview_hover && index == 0,
                    rows.is_empty(),
                    entries
                        .get(index + 1)
                        .is_none_or(|next| history_day_label(next.timestamp_ms) != day),
                    cx,
                ),
            );
        }
        flush(&mut rows, &mut sections);
        if entries.is_empty() {
            if !self.home_search_open {
                header("Today's dictations".into(), &mut sections);
            }
            sections.push(
                plain_list()
                    .px_4()
                    .py(px(28.0))
                    .flex()
                    .justify_center()
                    .text_size(px(13.0))
                    .text_color(rgb(MUTED))
                    .child(if searching {
                        "Nothing you dictated matches."
                    } else {
                        "Your dictations will show up here, newest first."
                    })
                    .into_any_element(),
            );
        } else if !searching {
            sections.push(
                div()
                    .id("home-see-all")
                    .pt_3()
                    .px(px(2.0))
                    .text_size(px(12.5))
                    .text_color(rgb(MUTED))
                    .cursor_pointer()
                    .hover(|link| link.text_color(rgb(TEXT)))
                    .child("See all in History \u{2192}")
                    .on_click(cx.listener(|this, _, _, cx| this.select_pane(Pane::History, cx)))
                    .into_any_element(),
            );
        }
        div()
            .id("home-scroll")
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .px_8()
                    .pt(px(PAGE_TITLE_TOP))
                    .pb(px(60.0))
                    .child(
                        div()
                            .w(px(left_width))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(26.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(TEXT))
                                    .child(format!("Welcome back, {first_name}")),
                            )
                            .child(
                                div()
                                    .pt(px(4.0))
                                    .pb(px(20.0))
                                    .text_size(px(13.0))
                                    .text_color(rgb(MUTED))
                                    .child(
                                        "No word limit and no account. Speech, AI polish and \
                                         history stay on this Mac.",
                                    ),
                            )
                            .children(banner)
                            .children(meetings_card)
                            .children(sections),
                    ),
            )
            .into_any_element()
    }

    /// One dictation on Home: the time, the whole text, and on hover Copy and ⋯.
    fn render_home_row(
        &self,
        entry: &HistoryEntry,
        index: usize,
        text_width: f32,
        force_actions: bool,
        first: bool,
        last: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = entry.id;
        let group: SharedString = format!("home-row-{index}").into();
        let copied = self.home_copied == Some(id);
        let sample_menu = self.preview && first && std::env::var_os("HELLO_PREVIEW_MENU").is_some();
        let menu_open = self.home_menu == Some(id) || sample_menu;
        let action_button = |key: &'static str, icon: Glyph, color: u32| {
            div()
                .id((key, index))
                .size(px(30.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(7.0))
                .cursor_pointer()
                .hover(|button| button.bg(rgb(0x34343a)))
                .child(glyph(icon, 16.0, color))
        };
        let text = entry.final_text.clone();
        let copy = action_button(
            "home-copy",
            if copied { Glyph::Check } else { Glyph::Copy },
            if copied { POSITIVE } else { TEXT_SOFT },
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            if arboard::Clipboard::new()
                .and_then(|mut clipboard| clipboard.set_text(text.clone()))
                .is_ok()
            {
                this.home_copied = Some(id);
                cx.notify();
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(1_600))
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        if this.home_copied == Some(id) {
                            this.home_copied = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }));
        let more = action_button("home-more", Glyph::More, TEXT_SOFT)
            .when(menu_open, |button| button.bg(rgb(0x34343a)))
            .on_click(cx.listener(move |this, event, _, cx| {
                cx.stop_propagation();
                this.home_menu = if this.home_menu == Some(id)
                    || this.click_closed_menu(MenuKey::HomeRow(id), event)
                {
                    None
                } else {
                    Some(id)
                };
                cx.notify();
            }));
        let menu =
            menu_open.then(|| {
                let item = |key: &'static str, icon: Glyph, label: &'static str, danger: bool| {
                    menu_item(icon, label, danger).id(key).cursor_pointer()
                };
                deferred(
                div()
                    .id("home-row-menu")
                    .absolute()
                    .top(px(34.0))
                    .right_0()
                    .w(px(190.0))
                    .p_1()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(rgba(0xffffff1f))
                    .bg(rgb(POPOVER))
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down_out(cx.listener(move |this, event, _, cx| {
                        this.note_menu_dismissed(MenuKey::HomeRow(id), event);
                        this.home_menu = None;
                        cx.notify();
                    }))
                    .child(item("home-menu-open", Glyph::History, "Open in History", false).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.home_menu = None;
                            this.open_history_entry(id, cx);
                        }),
                    ))
                    .child(item("home-menu-dictionary", Glyph::Book, "Add to Dictionary", false).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.home_menu = None;
                            this.open_history_entry(id, cx);
                            this.add_history_entry_to_dictionary(id, window, cx);
                        }),
                    ))
                    .child(item("home-menu-delete", Glyph::Trash, "Delete", true).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.home_menu = None;
                            match this.history.as_ref().map(|history| history.delete(id)) {
                                Some(Ok(deleted)) => {
                                    this.history_deleted =
                                        deleted.map(|entry| (entry, Instant::now()));
                                }
                                Some(Err(error)) => {
                                    tracing::warn!(%error, "could not delete a dictation from Home");
                                }
                                None => {}
                            }
                            this.reload_home();
                            cx.notify();
                        },
                    ))),
            )
            .with_priority(1)
            });
        let keep_actions = force_actions || copied || menu_open;
        let actions = div()
            .relative()
            .w(px(66.0))
            .flex_none()
            .flex()
            .justify_end()
            .gap(px(2.0))
            .when(!keep_actions, |actions| {
                actions
                    .invisible()
                    .group_hover(group.clone(), |style| style.visible())
            })
            .child(copy)
            .child(more)
            .children(menu);
        let empty = entry.final_text.trim().is_empty();
        div()
            .id(("home-entry", index))
            .group(group.clone())
            .w_full()
            .px(px(18.0))
            .py(px(14.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .when(!first, |row| row.border_t_1().border_color(tone(LINE)))
            .map(|row| round_row(row, first, last))
            .hover(|row| row.bg(rgb(crate::desktop_ui::NAV_HOVER)))
            .when(keep_actions, |row| {
                row.bg(rgb(crate::desktop_ui::NAV_HOVER))
            })
            .child(
                div()
                    .w(px(76.0))
                    .flex_none()
                    .text_size(px(13.0))
                    .text_color(rgb(MUTED))
                    .child(
                        clock_time(entry.timestamp_ms)
                            .to_lowercase()
                            .replace(' ', ""),
                    ),
            )
            .child(
                div()
                    .w(px(text_width))
                    .flex_none()
                    .text_size(px(14.5))
                    .line_height(px(22.0))
                    .text_color(rgb(if empty { FAINT } else { TEXT }))
                    .child(if empty {
                        "Nothing was heard".to_string()
                    } else {
                        entry.final_text.clone()
                    }),
            )
            .child(actions)
            .into_any_element()
    }

    /// The closable tip at the top of Home.
    fn render_home_banner(&self, how_to: String, cx: &mut Context<Self>) -> AnyElement {
        div()
            .relative()
            .mb(px(16.0))
            .rounded(px(14.0))
            .px(px(26.0))
            .py(px(22.0))
            .bg(linear_gradient(
                110.0,
                linear_color_stop(gpui::rgb(0x161214), 0.0),
                linear_color_stop(gpui::rgb(0x7a3a2c), 1.0),
            ))
            .flex()
            .items_center()
            .gap_4()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .font_family("Georgia")
                            .text_size(px(25.0))
                            .text_color(gpui::rgb(0xffffff))
                            .child("Bangla and English, together"),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .line_height(px(19.0))
                            .text_color(gpui::rgba(0xffffffcc))
                            .child(how_to),
                    ),
            )
            .child(
                div()
                    .id("home-banner-action")
                    .flex_none()
                    .px(px(14.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .bg(gpui::rgb(0xf2efe9))
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(gpui::rgb(0x111111))
                    .cursor_pointer()
                    .child(icon_label(Glyph::Gear, 0x000000, "Set up"))
                    .on_click(cx.listener(|this, _, _, cx| this.select_pane(Pane::Settings, cx))),
            )
            .child(
                div()
                    .id("home-banner-close")
                    .absolute()
                    .top(px(10.0))
                    .right(px(10.0))
                    .size(px(22.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|button| button.bg(gpui::rgba(0xffffff26)))
                    .child(glyph_white(Glyph::Close, 13.0))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.update_settings(cx, |settings| settings.home_tip_dismissed = true);
                    })),
            )
            .into_any_element()
    }

    /// The Notetaker strip on Home: today's meetings or the last notes, and Start.
    fn render_home_meetings(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let past = self.home_meetings_past;
        let active = meeting::active(&self.meetings).map(|meeting| meeting.status);
        let recording = active == Some(MeetingStatus::Recording);
        let busy = active.is_some() && !recording || self.meeting_refresh_started_ms.is_some();
        let segment = |key: &'static str, label: &'static str, selected: bool, value: bool| {
            div()
                .id(key)
                .px(px(12.0))
                .py(px(5.0))
                .rounded(px(7.0))
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(if selected { TEXT } else { MUTED }))
                .when(selected, |segment| segment.bg(rgb(0x34343a)))
                .cursor_pointer()
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.home_meetings_past = value;
                    cx.notify();
                }))
        };
        let start = if recording {
            glyph_button(Glyph::Stop, "Stop notes")
        } else if busy {
            glyph_button(Glyph::Clock, "Starting\u{2026}")
        } else {
            glyph_button(Glyph::Notes, "Take notes")
        }
        .id("home-meeting-start")
        .flex_none()
        .on_click(cx.listener(move |this, _, _, cx| {
            if recording {
                this.meeting_stop_pending = true;
                let _ = this.meeting_requests.try_send(MeetingRequest::Stop);
                cx.notify();
            } else if !busy {
                this.start_meeting_notes(cx);
            }
        }));
        let line = |title: String, detail: String| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .truncate()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(TEXT))
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(rgb(MUTED))
                        .child(detail),
                )
        };
        let mut body: Vec<AnyElement> = Vec::new();
        if past {
            for (index, meeting) in self.meetings.iter().take(3).cloned().enumerate() {
                let id = meeting.id.clone();
                body.push(
                    div()
                        .id(("home-past-meeting", index))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .child(line(
                            meeting.title.clone(),
                            format!(
                                "{} at {} \u{b7} {}",
                                history_day_label(meeting.created_at_ms),
                                clock_time(meeting.created_at_ms),
                                meeting_length_label(meeting_duration(&meeting))
                            ),
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_pane(Pane::Meetings, cx);
                            this.selected_meeting = Some(id.clone());
                            this.detail_open = true;
                            this.load_selected_meeting();
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }
            if body.is_empty() {
                body.push(
                    line(
                        "No meeting notes yet".into(),
                        "Press Take notes when a call starts.".into(),
                    )
                    .into_any_element(),
                );
            }
        } else if !self.settings.notetaker.use_calendar {
            body.push(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(line(
                        "Use your calendar".into(),
                        "Notes get the meeting's title and who was invited.".into(),
                    ))
                    .child(
                        compact_button(icon_label(Glyph::Calendar, TEXT_SOFT, "Turn on"))
                            .id("home-calendar-on")
                            .flex_none()
                            .on_click(
                                cx.listener(|this, _, _, cx| this.set_meeting_calendar(true, cx)),
                            ),
                    )
                    .into_any_element(),
            );
        } else {
            let events = self.todays_events();
            for event in events.iter().take(2) {
                body.push(
                    line(
                        event.title.clone(),
                        format!(
                            "{} \u{2013} {}",
                            clock_time(event.starts_at_ms),
                            clock_time(event.ends_at_ms)
                        ),
                    )
                    .into_any_element(),
                );
            }
            if body.is_empty() {
                body.push(
                    line(
                        "No more meetings today".into(),
                        "Hello offers to take notes when a call starts.".into(),
                    )
                    .into_any_element(),
                );
            }
        }
        div()
            .mb(px(6.0))
            .rounded(px(PANEL_RADIUS))
            .border_1()
            .border_color(tone(LINE))
            .bg(tone(SURFACE))
            .p(px(14.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex()
                            .p(px(3.0))
                            .gap(px(2.0))
                            .rounded(px(9.0))
                            .bg(rgb(0x242428))
                            .child(segment("home-meetings-today", "Today", !past, false))
                            .child(segment("home-meetings-past", "Past", past, true)),
                    )
                    .child(div().flex_1())
                    .child(start),
            )
            .children(body)
            .into_any_element()
    }

    /// Insights: three practical numbers, the activity calendar, then where and how.
    fn render_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let insights = &self.history_insights;
        let today = crate::history::local_day(now_ms());
        let width = page_width(window);
        // The three numbers worth checking: how much this week, the time Hello saved, how
        // fast you speak.
        let this_week = insights.words_between(today - 6, today);
        let last_week = insights.words_between(today - 13, today - 7);
        let week_note = if last_week == 0 {
            if this_week == 0 {
                "Dictate to start counting".to_string()
            } else {
                "Nothing the week before".to_string()
            }
        } else {
            let change = (this_week as f32 / last_week as f32 - 1.0) * 100.0;
            if change.abs() < 1.0 {
                "Same as the week before".to_string()
            } else if change > 0.0 {
                format!("\u{2191} {change:.0}% from the week before")
            } else {
                format!("\u{2193} {:.0}% from the week before", -change)
            }
        };
        let saved = insights.time_saved_ms();
        let speed = insights.words_per_minute();
        let speed_note = match speed.map(|wpm| wpm / crate::history::TYPING_WORDS_PER_MINUTE) {
            Some(times) if times >= 1.1 => format!("About {times:.1}\u{d7} your typing speed"),
            _ => "Measured from your dictations".to_string(),
        };
        let numbers = div()
            .flex()
            .gap(px(14.0))
            .child(insight_card(
                "This week",
                format_count(this_week),
                if this_week == 1 { "word" } else { "words" },
                week_note,
            ))
            .child(insight_card(
                "Time saved",
                saved.map_or_else(|| "\u{2014}".to_string(), saved_label),
                "",
                format!(
                    "Against typing at {} words a minute",
                    crate::history::TYPING_WORDS_PER_MINUTE
                ),
            ))
            .child(insight_card(
                "Speaking speed",
                speed.map_or_else(|| "\u{2014}".to_string(), |wpm| format!("{wpm:.0}")),
                if speed.is_some() { "words/min" } else { "" },
                speed_note,
            ));
        let since = match insights.first_at_ms {
            Some(first) => {
                let (year, month, date) =
                    crate::history::civil_date(crate::history::local_day(first));
                format!(
                    "Since {} {date}, {year}: {} words in {} {}",
                    &MONTH_NAMES[(month - 1) as usize][..3],
                    format_count(insights.words),
                    format_count(insights.dictations),
                    if insights.dictations == 1 {
                        "dictation"
                    } else {
                        "dictations"
                    }
                )
            }
            None => "Your numbers appear here after your first dictation.".to_string(),
        };
        let activity = self.render_activity_card(width, cx);
        let meeting_count = self.meetings.len();
        let meeting_ms: u64 = self.meetings.iter().map(meeting_duration).sum();
        let voices = crate::speakers::load_voices().len();
        let insights = &self.history_insights;
        div()
            .id("profile-scroll")
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .px_8()
                    .pt(px(PAGE_TITLE_TOP))
                    .pb(px(60.0))
                    .child(
                        div()
                            .w_full()
                            .max_w(px(PANE_CONTENT_WIDTH))
                            .flex()
                            .flex_col()
                            .gap(px(14.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(page_title("Insights".to_string()).pb(px(4.0)))
                                    .child(
                                        div()
                                            .pb(px(10.0))
                                            .text_size(px(13.0))
                                            .text_color(rgb(MUTED))
                                            .child(since),
                                    ),
                            )
                            .child(numbers)
                            .child(activity)
                            .child(render_rhythm_card(insights))
                            .child(render_top_apps(insights, &self.application_catalog))
                            .child(render_quality_card(insights))
                            .child(render_meetings_card(meeting_count, meeting_ms, voices))
                            .child(div().text_size(px(12.0)).text_color(rgb(FAINT)).child(
                                "Counted from your history on this Mac. Nothing is sent anywhere.",
                            )),
                    ),
            )
            .into_any_element()
    }

    /// The activity card: streak, a Month / Year switch, the green calendar and a legend.
    fn render_activity_card(&mut self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let insights = &self.history_insights;
        let today = crate::history::local_day(now_ms());
        let streak = insights.streak_days(today);
        let longest = insights.longest_streak();
        let days = |count: usize| if count == 1 { "day" } else { "days" };
        let view = self.activity_view;
        let switch = segmented_control()
            .child(
                segmented_item(view == ActivityView::Month)
                    .id("activity-month")
                    .cursor_pointer()
                    .child("Month")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.activity_view = ActivityView::Month;
                        cx.notify();
                    })),
            )
            .child(
                segmented_item(view == ActivityView::Year)
                    .id("activity-year")
                    .cursor_pointer()
                    .child("Year")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.activity_view = ActivityView::Year;
                        cx.notify();
                    })),
            );
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::BOLD)
                            .child("Activity"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb(MUTED))
                            .child(format!(
                                "{streak}-day streak \u{b7} Longest {longest} {}",
                                days(longest)
                            )),
                    ),
            )
            .child(switch);
        // The card's inner width: the page column less the card's padding.
        let inner = width - 32.0;
        let (calendar, summary) = match view {
            ActivityView::Year => {
                let (grid, first) = activity_year(insights, today, inner);
                let words = insights.words_between(first, today);
                let active = insights.active_days_between(first, today);
                (
                    grid,
                    format!(
                        "{} words in the last year \u{b7} {active} active {}",
                        format_count(words),
                        days(active)
                    ),
                )
            }
            ActivityView::Month => {
                let earliest = insights.daily_words.first().map_or(today, |(day, _)| *day);
                let (year, month) = shift_month(today, self.activity_months_back);
                let first = crate::history::day_of(year, month, 1);
                let last = first + i64::from(crate::history::days_in_month(year, month)) - 1;
                let can_go_back = first > earliest && self.activity_months_back < 120;
                let can_go_on = self.activity_months_back > 0;
                let nav = |id: &'static str, icon: Glyph, enabled: bool| {
                    div()
                        .id(id)
                        .size(px(26.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(7.0))
                        .when(enabled, |button| {
                            button
                                .cursor_pointer()
                                .hover(|button| button.bg(tone(SURFACE_HOVER)))
                        })
                        .when(!enabled, |button| button.opacity(0.35))
                        .child(glyph(icon, 14.0, MUTED))
                };
                let month_bar = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .mb_2()
                    .child(nav("activity-back", Glyph::Back, can_go_back).when(
                        can_go_back,
                        |button| {
                            button.on_click(cx.listener(|this, _, _, cx| {
                                this.activity_months_back += 1;
                                cx.notify();
                            }))
                        },
                    ))
                    .child(
                        div()
                            .min_w(px(120.0))
                            .text_center()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{} {year}", MONTH_NAMES[(month - 1) as usize])),
                    )
                    .child(nav("activity-next", Glyph::ChevronRight, can_go_on).when(
                        can_go_on,
                        |button| {
                            button.on_click(cx.listener(|this, _, _, cx| {
                                this.activity_months_back =
                                    this.activity_months_back.saturating_sub(1);
                                cx.notify();
                            }))
                        },
                    ));
                let shown_last = last.min(today);
                let words = insights.words_between(first, shown_last);
                let dictations = insights.dictations_between(first, shown_last);
                let active = insights.active_days_between(first, shown_last);
                (
                    div()
                        .child(month_bar)
                        .child(activity_month(insights, today, year, month, inner))
                        .into_any_element(),
                    format!(
                        "{} words \u{b7} {} {} \u{b7} {active} active {}",
                        format_count(words),
                        format_count(dictations),
                        if dictations == 1 {
                            "dictation"
                        } else {
                            "dictations"
                        },
                        days(active)
                    ),
                )
            }
        };
        let legend = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .text_size(px(11.0))
            .text_color(rgb(MUTED))
            .child(div().mr_1().child("Less"))
            .children((0..5).map(|level| {
                div()
                    .size(px(10.0))
                    .rounded(px(2.0))
                    .bg(activity_color(level))
            }))
            .child(div().ml_1().child("More"));
        compact_panel()
            .p_4()
            .flex_none()
            .child(header)
            .child(div().mt_4().child(calendar))
            .child(
                div()
                    .mt_3()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb(MUTED))
                            .child(summary),
                    )
                    .child(legend),
            )
            .into_any_element()
    }

    /// Account, in the Settings sheet: the name Hello greets you with.
    fn render_account(&mut self) -> AnyElement {
        let name = profile_display_name(&self.settings);
        settings_pane_titled(
            "Account",
            "account-scroll",
            div()
                .pt_2()
                .child(
                    compact_panel()
                        .p_4()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(profile_avatar(&name, 44.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(15.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(TEXT))
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(rgb(MUTED))
                                        .child("No account needed. Everything stays on this Mac."),
                                ),
                        ),
                )
                .child(settings_section_label("PROFILE"))
                .child(
                    settings_panel().child(
                        settings_row(
                            "Display name",
                            "Used in the greeting on Home. Leave empty to use your Mac account name",
                            div()
                                .w(px(260.0))
                                .flex_none()
                                .child(self.profile_name.entity.clone()),
                        )
                        .border_b_0(),
                    ),
                )
        )
    }

    fn render_hotkey_control(
        &mut self,
        kind: HotkeyKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let binding_keycaps = hotkey_binding(&self.settings, kind)
            .map_or_else(|| vec!["Off".into()], HotkeyBinding::keycaps);
        let idle_width = hotkey_idle_width(binding_keycaps.len());
        if matches!(
            self.hotkey_capture,
            HotkeyCaptureState::Saved { saved_at, .. }
                if saved_at.elapsed() >= Duration::from_millis(700)
        ) {
            self.hotkey_capture = HotkeyCaptureState::Idle;
            self.hotkey_capture_animation.set_enabled(false);
            self.hotkey_width_spring.set_target(idle_width);
        } else if matches!(self.hotkey_capture, HotkeyCaptureState::Idle) {
            self.hotkey_width_spring.set_target(idle_width);
        }
        let intensity = self.hotkey_capture_animation.render_position(window);
        let animated_control_width = self.hotkey_width_spring.render_position(window);
        let this_capture = matches!(
            self.hotkey_capture,
            HotkeyCaptureState::Listening { kind: active, .. }
                | HotkeyCaptureState::Saved { kind: active, .. }
                if active == kind
        );
        let control_width = hotkey_control_width(this_capture, idle_width, animated_control_width);
        let capture_active = !matches!(self.hotkey_capture, HotkeyCaptureState::Idle);
        let control_intensity = hotkey_control_intensity(this_capture, intensity);
        let capture_color = if matches!(
            self.hotkey_capture,
            HotkeyCaptureState::Saved { kind: active, .. } if active == kind
        ) {
            rgb(POSITIVE_SURFACE)
        } else {
            rgb(DANGER_SURFACE)
        };
        let pulse = match &self.hotkey_capture {
            HotkeyCaptureState::Listening {
                kind: active,
                started_at,
                ..
            } if *active == kind => {
                window.request_animation_frame();
                (started_at.elapsed().as_secs_f32() * 4.5).sin() * 0.5 + 0.5
            }
            HotkeyCaptureState::Saved { kind: active, .. } if *active == kind => {
                window.request_animation_frame();
                1.0
            }
            HotkeyCaptureState::Idle
            | HotkeyCaptureState::Listening { .. }
            | HotkeyCaptureState::Saved { .. } => 0.0,
        };
        let content = match &self.hotkey_capture {
            HotkeyCaptureState::Listening {
                kind: active,
                modifiers,
                message,
                ..
            } if *active == kind => {
                let label = message.unwrap_or(if modifiers.is_empty() {
                    "Press shortcut"
                } else {
                    "Release to save or add key"
                });
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .size(px(5.0 + pulse * 3.0))
                            .ml_2()
                            .rounded_full()
                            .bg(rgb(NEGATIVE))
                            .opacity(0.6 + pulse * 0.4),
                    )
                    .when(!modifiers.is_empty() && message.is_none(), |content| {
                        content.child(hotkey_keycaps(
                            HotkeyBinding {
                                modifiers: *modifiers,
                                key: None,
                            }
                            .keycaps(),
                            0.85,
                        ))
                    })
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(TEXT_SOFT))
                            .child(label),
                    )
                    .child(
                        div()
                            .id(match kind {
                                HotkeyKind::Dictation => "cancel-dictation-hotkey-capture",
                                HotkeyKind::PasteLast => "cancel-paste-last-hotkey-capture",
                                HotkeyKind::MeetingNotes => "cancel-meeting-hotkey-capture",
                            })
                            .h(px(26.0))
                            .ml_1()
                            .px_2()
                            .flex()
                            .items_center()
                            .rounded(px(4.0))
                            .text_size(px(11.0))
                            .text_color(rgb(MUTED))
                            .hover(|button| {
                                button.bg(tone(SURFACE_HOVER)).text_color(rgb(TEXT_SOFT))
                            })
                            .child("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.cancel_hotkey_capture(cx);
                            })),
                    )
                    .into_any_element()
            }
            HotkeyCaptureState::Saved { kind: active, .. } if *active == kind => div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT_SOFT))
                        .child("Saved"),
                )
                .child(hotkey_keycaps(binding_keycaps.clone(), 1.0))
                .into_any_element(),
            HotkeyCaptureState::Idle
            | HotkeyCaptureState::Listening { .. }
            | HotkeyCaptureState::Saved { .. } => div()
                .flex()
                .items_center()
                .gap_2()
                .child(hotkey_keycaps(binding_keycaps, 1.0))
                .child(glyph(Glyph::Pencil, 13.0, MUTED))
                .into_any_element(),
        };
        div()
            .id(match kind {
                HotkeyKind::Dictation => "dictation-hotkey-control",
                HotkeyKind::PasteLast => "paste-last-hotkey-control",
                HotkeyKind::MeetingNotes => "meeting-hotkey-control",
            })
            .track_focus(&self.hotkey_focus)
            .w(px(control_width))
            .h(px(32.0))
            .px(px(4.0))
            .flex()
            .items_center()
            .overflow_hidden()
            .rounded(px(6.0))
            .border_1()
            .border_color(mix_color(
                tone(LINE),
                rgb(TEXT_SOFT),
                control_intensity * 0.55,
            ))
            .bg(mix_color(
                tone(CANVAS),
                capture_color,
                control_intensity * (0.55 + pulse * 0.15),
            ))
            .when(!capture_active, |control| {
                control
                    .cursor_pointer()
                    .tooltip(hint("Change shortcut"))
                    .hover(|control| control.bg(tone(SURFACE_HOVER)))
            })
            .child(content)
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.hotkey_capture.is_listening() && this_capture {
                    this.cancel_hotkey_capture(cx);
                } else {
                    this.begin_hotkey_capture(kind, window, cx);
                }
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                this.capture_hotkey_key(event, cx);
            }))
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                this.capture_hotkey_modifiers(event, cx);
            }))
            .into_any_element()
    }

    fn render_hotkey_setting_control(
        &mut self,
        kind: HotkeyKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hotkey = self.render_hotkey_control(kind, window, cx);
        let side = hotkey_binding(&self.settings, kind).and_then(standalone_modifier_side);
        let side_animation = &mut self.hotkey_side_animations[hotkey_kind_index(kind)];
        side_animation.set_enabled(side.is_some());
        let side_position = side_animation.render_position(window).clamp(0.0, 1.0);
        let selected = side.unwrap_or(ModifierSide::Either);
        let side_widths = [34.0, 44.0, 34.0];
        let side_selection_spring =
            &mut self.hotkey_side_selection_springs[hotkey_kind_index(kind)];
        side_selection_spring.set_target(hotkey_side_index(selected) as f32);
        let selection_position = side_selection_spring.render_position(window);
        let side_selector = div()
            .w(px(HOTKEY_SIDE_SELECTOR_WIDTH * side_position))
            .mr(px(8.0 * side_position))
            .flex_none()
            .overflow_hidden()
            .opacity(side_position)
            .child(
                sliding_segmented_control(selection_position, &side_widths)
                    .w(px(HOTKEY_SIDE_SELECTOR_WIDTH))
                    .children(
                        [
                            ("Left", ModifierSide::Left),
                            ("Either", ModifierSide::Either),
                            ("Right", ModifierSide::Right),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(index, (label, side))| {
                            let candidate = hotkey_side_binding(&self.settings, kind, side);
                            sliding_segmented_item(side_widths[index], selected == side)
                                .id(("hotkey-side", hotkey_kind_index(kind) * 3 + index))
                                .text_size(px(10.0))
                                .when(candidate.is_none(), |item| item.opacity(0.35))
                                .child(label)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let Some(candidate) =
                                        hotkey_side_binding(&this.settings, kind, side)
                                    else {
                                        return;
                                    };
                                    if !this.update_settings(cx, |settings| {
                                        set_hotkey_binding(settings, kind, candidate);
                                    }) {
                                        return;
                                    }
                                    this.hotkey_side_selection_springs[hotkey_kind_index(kind)]
                                        .set_target(index as f32);
                                }))
                        }),
                    ),
            );
        div()
            .flex()
            .items_center()
            .child(side_selector)
            .child(hotkey)
            .into_any_element()
    }

    /// A shortcut row's description, with a line naming anything else that uses the keys.
    fn shortcut_description(&self, kind: HotkeyKind, description: &'static str) -> AnyElement {
        let clashes = &self.shortcut_clashes[hotkey_kind_index(kind)];
        let testing = matches!(self.shortcut_test_running, Some((active, _)) if active == kind);
        let test_line = if testing {
            Some((
                "Press the shortcut now. Hello listens for a few seconds and does nothing with it.",
                rgb(TEXT_SOFT),
            ))
        } else {
            match self.shortcut_test_results[hotkey_kind_index(kind)] {
                Some(true) => Some(("Hello got these keys.", rgb(crate::desktop_ui::POSITIVE))),
                Some(false) => Some((
                    "Hello didn't get these keys. macOS or another app may take them first.",
                    rgb(crate::desktop_ui::TINT_ORANGE),
                )),
                None => None,
            }
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(description)
            .children(shortcut_clash_lines(clashes).into_iter().map(|line| {
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(crate::desktop_ui::TINT_ORANGE))
                    .child(line)
            }))
            .children(
                test_line
                    .map(|(line, color)| div().text_size(px(11.5)).text_color(color).child(line)),
            )
            .into_any_element()
    }

    /// The ⋯ menu beside a shortcut: test it, and turn it off where Hello works without it.
    fn shortcut_more(&self, kind: HotkeyKind, cx: &mut Context<Self>) -> AnyElement {
        let open = self.shortcut_menu == Some(kind);
        let index = hotkey_kind_index(kind);
        let menu = open.then(|| {
            deferred(
                more_menu(150.0)
                    .right_0()
                    .id(("shortcut-menu", index))
                    .on_mouse_down_out(cx.listener(move |this, event, _, cx| {
                        this.note_menu_dismissed(MenuKey::Shortcut(kind), event);
                        this.shortcut_menu = None;
                        cx.notify();
                    }))
                    .child(
                        menu_item(Glyph::Keyboard, "Test shortcut", false)
                            .id(("test-shortcut", index))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.shortcut_menu = None;
                                this.start_shortcut_test(kind, cx);
                            })),
                    )
                    .when(kind != HotkeyKind::Dictation, |menu| {
                        menu.child(
                            menu_item(Glyph::Power, "Turn off", false)
                                .id(("turn-off-shortcut", index))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.shortcut_menu = None;
                                    this.update_settings(cx, |settings| match kind {
                                        HotkeyKind::Dictation => {}
                                        HotkeyKind::PasteLast => settings.paste_last_hotkey = None,
                                        HotkeyKind::MeetingNotes => {
                                            settings.meeting_notes_hotkey = None
                                        }
                                    });
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .with_priority(1)
        });
        div()
            .relative()
            .flex_none()
            .child(
                more_button(open)
                    .id(("shortcut-more", index))
                    .on_click(cx.listener(move |this, event, _, cx| {
                        cx.stop_propagation();
                        this.shortcut_menu = (this.shortcut_menu != Some(kind)
                            && !this.click_closed_menu(MenuKey::Shortcut(kind), event))
                        .then_some(kind);
                        cx.notify();
                    })),
            )
            .children(menu)
            .into_any_element()
    }

    fn start_shortcut_test(&mut self, kind: HotkeyKind, cx: &mut Context<Self>) {
        let Some(binding) = hotkey_binding(&self.settings, kind).cloned() else {
            return;
        };
        self.cancel_hotkey_capture(cx);
        if !self.preview {
            crate::app_settings::start_shortcut_test(binding.runtime());
        }
        self.shortcut_test_running = Some((kind, Instant::now()));
        self.shortcut_test_results[hotkey_kind_index(kind)] = None;
        // Drawing the page keeps asking for frames until the test ends.
        cx.notify();
    }

    /// Ends a running test when Hello heard the keys or the time ran out.
    fn poll_shortcut_test(&mut self, window: &mut Window) {
        let Some((kind, started)) = self.shortcut_test_running else {
            return;
        };
        let heard = !self.preview && crate::app_settings::shortcut_test_heard();
        if heard || started.elapsed() >= crate::app_settings::SHORTCUT_TEST_DURATION {
            if !self.preview {
                crate::app_settings::stop_shortcut_test();
            }
            self.shortcut_test_running = None;
            self.shortcut_test_results[hotkey_kind_index(kind)] = Some(heard);
        } else {
            window.request_animation_frame();
        }
    }

    fn begin_hotkey_capture(
        &mut self,
        kind: HotkeyKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.preview {
            crate::app_settings::set_hotkey_capture_active(true);
        }
        self.hotkey_width_spring.set_target(hotkey_capture_width(0));
        self.hotkey_capture = HotkeyCaptureState::Listening {
            kind,
            modifiers: HotkeyModifiers::default(),
            message: None,
            started_at: Instant::now(),
        };
        self.hotkey_capture_animation.set_enabled(true);
        self.hotkey_focus.focus(window);
        cx.notify();
    }

    fn cancel_hotkey_capture(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.hotkey_capture, HotkeyCaptureState::Idle) {
            if !self.preview {
                crate::app_settings::set_hotkey_capture_active(false);
            }
            self.hotkey_capture = HotkeyCaptureState::Idle;
            self.hotkey_capture_animation.set_enabled(false);
            self.hotkey_width_spring.set_target(HOTKEY_MIN_WIDTH);
            cx.notify();
        }
    }

    fn capture_hotkey_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if !self.hotkey_capture.is_listening() {
            return;
        }
        cx.stop_propagation();
        if event.is_held {
            return;
        }
        if event.keystroke.key == "escape" {
            self.cancel_hotkey_capture(cx);
            return;
        }
        let modifiers = hotkey_modifiers(event.keystroke.modifiers).without_side_constraints();
        let key = match hotkey_key(&event.keystroke.key) {
            Ok(key) => key,
            Err(message) => {
                self.set_hotkey_capture_message(message, cx);
                return;
            }
        };
        if modifiers.is_empty() && !is_function_key(&key.label) {
            self.set_hotkey_capture_message("Add a modifier", cx);
            return;
        }
        let binding = HotkeyBinding {
            modifiers,
            key: Some(key),
        };
        self.hotkey_width_spring
            .set_target(hotkey_capture_width(binding.keycaps().len()));
        self.save_hotkey_binding(binding, cx);
    }

    fn capture_hotkey_modifiers(&mut self, event: &ModifiersChangedEvent, cx: &mut Context<Self>) {
        let current = hotkey_modifiers(event.modifiers);
        if !current.is_empty() {
            self.hotkey_width_spring.set_target(hotkey_capture_width(
                HotkeyBinding {
                    modifiers: current,
                    key: None,
                }
                .keycaps()
                .len(),
            ));
        }
        let released = {
            let HotkeyCaptureState::Listening {
                modifiers, message, ..
            } = &mut self.hotkey_capture
            else {
                return;
            };
            if !current.is_empty() {
                if current.count() >= modifiers.count() {
                    *modifiers = current;
                    *message = None;
                }
                cx.notify();
                None
            } else if message.is_some() {
                *modifiers = HotkeyModifiers::default();
                *message = None;
                cx.notify();
                None
            } else {
                (!modifiers.is_empty()).then_some(*modifiers)
            }
        };
        if let Some(modifiers) = released {
            let modifiers = if modifiers.count() == 1 {
                modifiers
            } else {
                modifiers.without_side_constraints()
            };
            self.save_hotkey_binding(
                HotkeyBinding {
                    modifiers,
                    key: None,
                },
                cx,
            );
        }
    }

    fn set_hotkey_capture_message(&mut self, next_message: &'static str, cx: &mut Context<Self>) {
        if let HotkeyCaptureState::Listening { message, .. } = &mut self.hotkey_capture {
            *message = Some(next_message);
            cx.notify();
        }
    }

    fn save_hotkey_binding(&mut self, binding: HotkeyBinding, cx: &mut Context<Self>) {
        if binding.is_empty() {
            self.set_hotkey_capture_message("Press a shortcut", cx);
            return;
        }
        let kind = match self.hotkey_capture {
            HotkeyCaptureState::Listening { kind, .. } => kind,
            HotkeyCaptureState::Idle | HotkeyCaptureState::Saved { .. } => return,
        };
        if let Some(used_by) = hotkey_binding_conflicts(&self.settings, kind, &binding) {
            self.set_hotkey_capture_message(used_by, cx);
            return;
        }
        let keycap_count = binding.keycaps().len();
        if !self.update_settings(cx, |settings| set_hotkey_binding(settings, kind, binding)) {
            self.set_hotkey_capture_message("Could not save shortcut. Try again.", cx);
            return;
        }
        self.hotkey_width_spring
            .set_target(hotkey_saved_width(keycap_count));
        if !self.preview {
            crate::app_settings::set_hotkey_capture_active(false);
        }
        self.hotkey_capture = HotkeyCaptureState::Saved {
            kind,
            saved_at: Instant::now(),
        };
        cx.notify();
    }

    fn render_mode_replacements(
        &mut self,
        selection: ModeSelection,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let replacement_count = self.mode_inputs_for(selection).replacements.len();
        let replacement_rows = self
            .mode_inputs_for(selection)
            .replacements
            .iter()
            .enumerate()
            .map(|(index, inputs)| {
                div()
                    .id(("text-replacement", index))
                    .w_full()
                    .px_3()
                    .py_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(index + 1 < replacement_count, |row| {
                        row.border_b_1().border_color(tone(LINE))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(inputs.matched_phrase.entity.clone()),
                    )
                    .child(
                        div()
                            .px_1()
                            .text_size(px(11.0))
                            .text_color(rgb(FAINT))
                            .child("→"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(inputs.output.entity.clone()),
                    )
                    .child(
                        compact_button(glyph(Glyph::Close, 13.0, MUTED))
                            .id(("remove-text-replacement", index))
                            .size(px(30.0))
                            .px_0()
                            .justify_center()
                            .flex_none()
                            .text_size(px(14.0))
                            .text_color(rgb(MUTED))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.update_mode_settings(selection, cx, |mode| {
                                    mode.replacements.remove(index);
                                }) {
                                    this.mode_inputs_mut(selection).replacements.remove(index);
                                }
                            })),
                    )
                    .into_any_element()
            })
            .collect::<Vec<_>>();

        let add = compact_header_plus_button()
            .id("add-mode-replacement")
            .on_click(cx.listener(move |this, _, window, cx| {
                let replacement = TextReplacement::default();
                if this.update_mode_settings(selection, cx, |mode| {
                    mode.replacements.push(replacement.clone());
                }) {
                    let inputs = Self::replacement_inputs(&replacement, cx);
                    let focus = inputs.matched_phrase.entity.focus_handle(cx);
                    this.mode_inputs_mut(selection).replacements.push(inputs);
                    focus.focus(window);
                }
            }))
            .into_any_element();

        compact_panel()
            .child(compact_panel_header(
                panel_title(
                    Glyph::Replace,
                    TINT_TEAL,
                    "Corrections",
                    "Swap words the model often gets wrong.",
                ),
                Some(add),
            ))
            .when(replacement_count == 0, |panel| {
                panel.child(
                    div()
                        .px_4()
                        .py_3()
                        .border_t_1()
                        .border_color(tone(LINE))
                        .text_size(px(11.5))
                        .text_color(rgb(FAINT))
                        .child("No corrections yet. Press + to add one."),
                )
            })
            .children(replacement_rows)
            .into_any_element()
    }

    fn transcription_picker_view(&mut self, selected_language: &str) -> TranscriptionPickerView {
        let models = crate::transcription_models::choices_for_runtime(selected_language)
            .into_iter()
            .map(|choice| {
                let model = choice.model;
                let installed = self.transcription_model_installed(model, selected_language);
                let downloading = self.transcription_status.model == Some(model.id);
                let active = transcription_selection_is_active(
                    &self.settings.transcription,
                    model,
                    selected_language,
                    installed,
                );
                let progress = if downloading {
                    model.download_bytes().map_or(0.0, |bytes| {
                        (self.transcription_status.downloaded_bytes as f32 / bytes as f32)
                            .clamp(0.0, 1.0)
                    })
                } else {
                    0.0
                };
                let status = if downloading {
                    if installed {
                        let elapsed = self
                            .transcription_status
                            .started
                            .map_or(0, |started| started.elapsed().as_secs());
                        let progress = self
                            .transcription_status
                            .started
                            .map_or(0.0, |started| (started.elapsed().as_secs_f32() % 1.6) / 1.6);
                        TranscriptionPickerStatus::Preparing {
                            label: format!("Loading model · {elapsed}s"),
                            progress: Some(TranscriptionPickerProgress::Loading(progress)),
                        }
                    } else {
                        TranscriptionPickerStatus::Preparing {
                            label: format!("Downloading {:.0}%", progress * 100.0),
                            progress: matches!(model.runtime, ModelRuntime::Gguf(_))
                                .then_some(TranscriptionPickerProgress::Downloading(progress)),
                        }
                    }
                } else if active {
                    TranscriptionPickerStatus::Active
                } else {
                    TranscriptionPickerStatus::Available {
                        installed,
                        deletion: self.transcription_model_deletion(model, installed),
                    }
                };
                TranscriptionPickerModel { choice, status }
            })
            .collect();
        TranscriptionPickerView {
            error: self.transcription_status.error.clone(),
            deletion_error: self.transcription_deletion_error.clone(),
            language: selected_language.to_string(),
            models,
        }
    }

    fn render_transcription_picker(
        &mut self,
        selected_language: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        render_shared_transcription_picker(self.transcription_picker_view(selected_language), cx)
    }

    fn dismiss_transcription_picker(&mut self, cx: &mut Context<Self>) {
        self.transcription_picker_language = None;
        self.clear_transcription_error();
        cx.notify();
    }

    fn render_microphone_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let choices = std::iter::once(None)
            .chain(self.microphone_devices.iter().cloned().map(Some))
            .collect::<Vec<_>>();
        microphone_picker_menu(
            choices,
            self.settings.microphone.clone(),
            self.microphone_picker_error.clone(),
            cx.listener(|this, device: &Option<String>, _, cx| {
                if this.update_settings(cx, |settings| settings.microphone = device.clone()) {
                    this.microphone_picker_open = false;
                    this.microphone_picker_error = None;
                }
            }),
            cx.listener(|this, event: &MouseDownEvent, _, cx| {
                this.note_menu_dismissed(MenuKey::Microphone, event);
                this.microphone_picker_open = false;
                this.microphone_picker_error = None;
                cx.notify();
            }),
        )
        .into_any_element()
    }

    fn set_launch_at_login(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.preview {
            self.launch_at_login_status = Some(if enabled {
                LoginItemStatus::Enabled
            } else {
                LoginItemStatus::Disabled
            });
        } else if self.launch_at_login_status.is_none() || self.login_item_worker.is_none() {
            return;
        }
        self.launch_at_login_toggle.set_enabled(enabled);
        self.request_login_item(LoginItemRequest::SetEnabled(enabled));
        cx.notify();
    }

    fn render_permission_warnings(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let warnings = crate::onboarding::permission_warnings(self.setup_status);
        if self.setup_visible || warnings.is_empty() {
            return None;
        }
        let warning_count = warnings.len();
        Some(
            div()
                .child(settings_section_label("PERMISSIONS NEEDED"))
                .child(
                    settings_panel().children(warnings.into_iter().enumerate().map(
                        |(index, warning)| {
                            let (name, description) = permission_warning_copy(warning.kind);
                            let action = glyph_button(
                                permission_action_icon(warning.action),
                                permission_action_label(warning.action),
                            )
                            .id(permission_warning_id(warning.kind))
                            .bg(tone(CANVAS))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.perform_permission_action(warning);
                                    cx.notify();
                                },
                            ));
                            settings_row(name, description, action)
                                .when(index + 1 == warning_count, |row| row.border_b_0())
                        },
                    )),
                )
                .into_any_element(),
        )
    }

    fn render_model_notice(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.setup_visible {
            return None;
        }
        let dictation_notice =
            dictation_model_notice(self.setup_status, self.transcription_status.model.is_some());
        let (title, description) = dictation_notice.or_else(|| {
            self.settings
                .commands_enabled
                .then(|| command_model_notice(&self.command_model_status))
                .flatten()
        })?;
        let action = if dictation_notice.is_some() {
            compact_button(icon_label(Glyph::Download, ON_ACCENT, "Choose model"))
                .id("choose-required-model")
                .bg(rgb(ACCENT))
                .text_color(rgb(ON_ACCENT))
                .font_weight(FontWeight::MEDIUM)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.transcription_picker_language =
                        Some(this.settings.transcription.language.clone());
                    cx.notify();
                }))
                .into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .gap_2()
                .when(
                    matches!(self.command_model_status, CommandModelStatus::Failed),
                    |controls| {
                        controls.child(
                            glyph_button(Glyph::Redo, "Retry")
                                .id("retry-command-model")
                                .bg(tone(CANVAS))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if !this.preview {
                                        cx.dispatch_action(&RetryCommands);
                                    }
                                })),
                        )
                    },
                )
                .child(
                    glyph_button(Glyph::Power, "Turn off commands")
                        .id("disable-unavailable-commands")
                        .bg(tone(CANVAS))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Err(error) = this.developer_set_commands_enabled(false, cx) {
                                tracing::warn!(%error, "could not disable voice commands");
                            }
                        })),
                )
                .into_any_element()
        };
        Some(
            div()
                .id("dictation-model-notice")
                .w_full()
                .flex()
                .justify_center()
                .flex_shrink_0()
                .px_8()
                .pt_6()
                .child(
                    div()
                        .w_full()
                        .max_w(px(PANE_CONTENT_WIDTH))
                        .px_4()
                        .py_3p5()
                        .flex()
                        .items_center()
                        .gap_4()
                        .rounded(px(PANEL_RADIUS))
                        .border_1()
                        .border_color(tone(LINE))
                        .bg(tone(SURFACE))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .border_l_2()
                                .border_color(rgb(ACCENT))
                                .pl_3()
                                .child(settings_copy(title, description)),
                        )
                        .child(div().flex_shrink_0().child(action)),
                )
                .into_any_element(),
        )
    }

    fn perform_permission_action(&mut self, warning: PermissionWarning) {
        match warning.action {
            PermissionAction::RequestMicrophone => crate::onboarding::request_microphone(),
            PermissionAction::OpenMicrophoneSettings => {
                crate::onboarding::open_permission_settings("microphone");
            }
            PermissionAction::OpenInputMonitoringSettings => {
                crate::permission_guide::show_input_monitoring();
            }
            PermissionAction::OpenAccessibilitySettings => {
                crate::permission_guide::show_accessibility();
            }
        }
        self.permission_refresh_at = Instant::now() + PERMISSION_REFRESH_INTERVAL;
    }

    fn render_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.poll_shortcut_test(window);
        let languages = self.render_languages(window, cx);
        let polish = self.render_polish(window, cx);
        let permission_warnings = self.render_permission_warnings(cx);
        let hotkey_control = self.render_hotkey_setting_control(HotkeyKind::Dictation, window, cx);
        let paste_last_control = self.render_hotkey_control(HotkeyKind::PasteLast, window, cx);
        let meeting_hotkey_control =
            self.render_hotkey_control(HotkeyKind::MeetingNotes, window, cx);
        let transcription_model = definition(self.settings.transcription.model);
        let transcription_label = format!(
            "{} · {}",
            language_name(&self.settings.transcription.language),
            transcription_model.name
        );
        let transcription_control = disclosure_button(transcription_label)
            .id("transcription-model-setting")
            .on_click(cx.listener(|this, _, _, cx| {
                this.transcription_picker_language =
                    Some(this.settings.transcription.language.clone());
                this.clear_transcription_error();
                cx.notify();
            }));
        let double_tap_position = self.double_tap_toggle.render_position(window);
        self.double_tap_only_visibility.set_enabled(
            self.settings.double_tap_lock && self.settings.dictation_hotkey.key.is_some(),
        );
        let double_tap_only_visibility = self
            .double_tap_only_visibility
            .render_position(window)
            .clamp(0.0, 1.0);
        let microphone_label = self
            .settings
            .microphone
            .clone()
            .unwrap_or_else(|| "Automatic".into());
        let microphone_picker = self
            .microphone_picker_open
            .then(|| self.render_microphone_picker(cx));
        let recording_audio_position = self.recording_audio_spring.render_position(window);
        let audio_widths = [50.0, 90.0, 80.0];
        let audio_behavior = sliding_segmented_control(recording_audio_position, &audio_widths)
            .children(RecordingAudioBehavior::ALL.into_iter().enumerate().map(
                |(index, behavior)| {
                    let selected = self.settings.recording_audio_behavior == behavior;
                    sliding_segmented_item(audio_widths[index], selected)
                        .id(("recording-audio-behavior", index))
                        .child(behavior.label())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.settings.recording_audio_behavior == behavior {
                                return;
                            }
                            if this.update_settings(cx, |settings| {
                                settings.recording_audio_behavior = behavior
                            }) {
                                this.recording_audio_spring.set_target(index as f32);
                            }
                        }))
                },
            ));
        settings_pane_titled(
            "Dictation",
            "settings-scroll",
            div()
                                    .children(permission_warnings)
                                    .child(settings_section_label("SPEECH"))
                                    .child(
                                        settings_panel()
                                    .child(settings_row(
                                        "Speech model",
                                        "Your main language and its model",
                                        transcription_control,
                                    ))
                                    .child(settings_row(
                                        "Microphone",
                                        "Input device for dictation and commands",
                                        div()
                                            .relative()
                                            .flex_none()
                                            .child(
                                                disclosure_button(microphone_label)
                                                    .id("microphone-setting")
                                                    .on_click(cx.listener(|this, event, _, cx| {
                                                        if !this.click_closed_menu(MenuKey::Microphone, event) {
                                                            this.toggle_microphone_picker(cx)
                                                        }
                                                    })),
                                            )
                                            .children(microphone_picker.map(deferred)),
                                    ))
                                    .when(
                                        transcription_model.supports_recognition_hints,
                                        |settings| {
                                            settings.child(settings_row(
                                                "Recognition hints",
                                                "Names and terms the speech model should expect",
                                                div()
                                                    .w(px(320.0))
                                                    .flex_none()
                                                    .child(
                                                        self.transcription_hints.entity.clone(),
                                                    ),
                                            ))
                                        },
                                    )
                            )
                            .child(settings_section_label("LANGUAGES"))
                            .child(languages)
                            .child(settings_section_label("SHORTCUTS"))
                            .child(
                                settings_panel()
                                    .child(
                                        settings_row(
                                            "Dictation shortcut",
                                            self.shortcut_description(HotkeyKind::Dictation, "Hold to dictate, release to transcribe"),
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .child(hotkey_control)
                                                .child(self.shortcut_more(HotkeyKind::Dictation, cx)),
                                        )
                                        .id("dictation-hotkey-setting"),
                                    )
                                    .child(
                                        settings_row(
                                            "Hands-free",
                                            "Press the shortcut twice to keep listening without holding it",
                                            toggle(double_tap_position),
                                        )
                                        .id("double-tap-setting")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let enabled = !this.settings.double_tap_lock;
                                            this.set_double_tap_lock(enabled, cx);
                                        })),
                                    )
                                    .child(
                                        div()
                                            .h(px(72.0 * double_tap_only_visibility))
                                            .overflow_hidden()
                                            .opacity(double_tap_only_visibility)
                                            .child(
                                                settings_row(
                                                    "Hands-free only",
                                                    "Holding the shortcut does nothing. Press it twice to start",
                                                    toggle(if self.settings.double_tap_only { 1.0 } else { 0.0 }),
                                                )
                                                .id("double-tap-only-setting")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    let enabled = !this.settings.double_tap_only;
                                                    this.set_double_tap_only(enabled, cx);
                                                })),
                                            ),
                                    )
                                    .child(
                                        settings_row(
                                            "Paste last dictation",
                                            self.shortcut_description(HotkeyKind::PasteLast, "Paste your newest dictation again"),
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .child(paste_last_control)
                                                .when(self.settings.paste_last_hotkey.is_some(), |row| {
                                                    row.child(self.shortcut_more(HotkeyKind::PasteLast, cx))
                                                }),
                                        )
                                        .id("paste-last-hotkey-setting"),
                                    )
                                    .child(
                                        settings_row(
                                            "Take notes",
                                            self.shortcut_description(HotkeyKind::MeetingNotes, "Start meeting notes, or stop them"),
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .child(meeting_hotkey_control)
                                                .when(self.settings.meeting_notes_hotkey.is_some(), |row| {
                                                    row.child(self.shortcut_more(HotkeyKind::MeetingNotes, cx))
                                                }),
                                        )
                                        .border_b_0()
                                        .id("meeting-hotkey-setting"),
                                    )
                            )
                            .child(settings_section_label("OTHER SOUND"))
                            .child(
                                settings_panel()
                                    .child(
                                        settings_row(
                                            "While dictating",
                                            "Mute or pause other audio during dictation",
                                            audio_behavior,
                                        )
                                        .border_b_0()
                                        .id("recording-audio-setting"),
                                    )
                            )
                            .child(settings_section_label("AI POLISH"))
                            .child(polish),
        )
    }

    /// Settings most people never change: smart editing, learning and the microphone.
    fn render_advanced(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let release_microphone_position = self.release_microphone_toggle.render_position(window);
        let smart_editing_positions: Vec<f32> = self
            .smart_editing_toggles
            .iter_mut()
            .map(|toggle| toggle.render_position(window))
            .collect();
        let smart_editing_rows = SMART_EDITING_ROWS
            .iter()
            .enumerate()
            .map(|(index, (title, detail))| {
                settings_row(title, *detail, toggle(smart_editing_positions[index]))
                    .id(("smart-editing-setting", index))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let mut flags = smart_editing_flags(this.settings.smart_editing);
                        flags[index] = !flags[index];
                        if this.update_settings(cx, |settings| {
                            settings.smart_editing =
                                smart_editing_with_flags(settings.smart_editing, flags)
                        }) {
                            this.smart_editing_toggles[index].set_enabled(flags[index]);
                        }
                    }))
            })
            .collect::<Vec<_>>();
        let bangla_digits_position = self.bangla_digits_spring.render_position(window);
        let bangla_digits = sliding_segmented_control(bangla_digits_position, &[64.0; 3])
            .id("bangla-digits")
            .children(
                BanglaDigits::ALL
                    .into_iter()
                    .enumerate()
                    .map(|(index, choice)| {
                        sliding_segmented_item(
                            64.0,
                            self.settings.smart_editing.bangla_digits == choice,
                        )
                        .id(("bangla-digits", index))
                        .child(choice.label())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.settings.smart_editing.bangla_digits == choice {
                                return;
                            }
                            if this.update_settings(cx, |settings| {
                                settings.smart_editing.bangla_digits = choice
                            }) {
                                this.bangla_digits_spring.set_target(index as f32);
                            }
                        }))
                    }),
            );
        let bangla_digits_row = settings_row(
            "Numbers in Bangla",
            "How digits are written in Bangla sentences",
            bangla_digits,
        )
        .id("bangla-digits-setting")
        .border_b_0();
        let microphone_mode = sliding_segmented_control(release_microphone_position, &[114.0; 2])
            .id("microphone-mode")
            .children(
                [("Keep ready (fast)", false), ("Release when idle", true)]
                    .into_iter()
                    .enumerate()
                    .map(|(index, (label, release))| {
                        sliding_segmented_item(
                            114.0,
                            self.settings.release_microphone_while_idle == release,
                        )
                        .id(("microphone-mode", index))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if release && !this.settings.release_microphone_while_idle {
                                this.pending_microphone_policy =
                                    Some(MicrophonePolicyChange::DisableCommandsAndRelease);
                                cx.notify();
                                return;
                            }
                            this.pending_microphone_policy = None;
                            if this.settings.release_microphone_while_idle != release
                                && let Err(error) = this.update_microphone_policy(
                                    MicrophonePolicyChange::SetReleaseWhileIdle(release),
                                    cx,
                                )
                            {
                                tracing::error!(%error, "could not update microphone policy");
                            }
                            cx.notify();
                        }))
                    }),
            );
        let microphone_confirmation = (self.pending_microphone_policy
            == Some(MicrophonePolicyChange::DisableCommandsAndRelease))
        .then(|| {
            // The last thing in its panel, so it rounds to the panel's bottom corners.
            div()
                .px_4()
                .py_3()
                .flex()
                .items_center()
                .justify_between()
                .gap_4()
                .border_t_1()
                .border_color(tone(LINE))
                .rounded_b(px(PANEL_RADIUS - 1.0))
                .bg(tone(CANVAS))
                .child(
                    div().flex_1().min_w_0().child(settings_copy(
                        "Release the microphone when idle?",
                        if self.settings.commands_enabled {
                            "Hello opens the microphone when you press the shortcut, so it can miss your first sound. This also turns voice commands off."
                        } else {
                            "Hello opens the microphone when you press the shortcut, so it can miss your first sound. Voice commands stay off."
                        },
                    )),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            header_button("Cancel")
                                .id("cancel-release-microphone")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.pending_microphone_policy = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            glyph_button(Glyph::Mic, "Release microphone")
                                .id("confirm-release-microphone")
                                .bg(tone(SURFACE_SELECTED))
                                .text_color(rgb(TEXT))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Err(error) = this.update_microphone_policy(
                                        MicrophonePolicyChange::DisableCommandsAndRelease,
                                        cx,
                                    ) {
                                        tracing::error!(%error, "could not update microphone policy");
                                    }
                                })),
                        ),
                )
        });
        settings_pane_titled(
            "Advanced",
            "advanced-scroll",
            div()
                            .child(settings_section_label("SMART EDITING"))
                            .child(
                                settings_panel()
                                    .children(smart_editing_rows)
                                    .child(bangla_digits_row),
                            )
                            .child(settings_section_label("LEARNING"))
                            .child(
                                settings_panel()
                                    .child(
                                        settings_row(
                                            "Learn from your fixes",
                                            "When you correct a name right after dictating it, Hello adds it to your dictionary. It reads only the field you dictated into.",
                                            toggle(if self.settings.learn_from_edits { 1.0 } else { 0.0 }),
                                        )
                                        .id("learn-from-edits-setting")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.update_settings(cx, |settings| {
                                                settings.learn_from_edits = !settings.learn_from_edits
                                            });
                                        })),
                                    )
                                    .child(
                                        settings_row(
                                            "Names on screen",
                                            "While you dictate, Hello reads the names in the front window so it spells them right. Read on this Mac and forgotten after.",
                                            toggle(if self.settings.screen_names { 1.0 } else { 0.0 }),
                                        )
                                        .id("screen-names-setting")
                                        .border_b_0()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.update_settings(cx, |settings| {
                                                settings.screen_names = !settings.screen_names
                                            });
                                        })),
                                    ),
                            )
                            .child(settings_section_label("MICROPHONE"))
                            .child(
                                settings_panel()
                                    .child(settings_row(
                                        "Microphone mode",
                                        if self.settings.release_microphone_while_idle {
                                            "The microphone opens when you press the shortcut. The first sound may be missed, and voice commands stay off."
                                        } else {
                                            "The microphone stays open, so dictation starts at once."
                                        },
                                        microphone_mode,
                                    )
                                    .border_b_0())
                                    .children(microphone_confirmation)
                            ),
        )
    }

    fn render_general(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let launch_at_login_position = self.launch_at_login_toggle.render_position(window);
        let launch_at_login_control = if self.launch_at_login_status.is_none() {
            div()
                .text_color(rgb(MUTED))
                .child(if self.login_item_worker.is_some() {
                    "Checking…"
                } else {
                    "Unavailable"
                })
                .into_any_element()
        } else if self.launch_at_login_status == Some(LoginItemStatus::RequiresApproval) {
            compact_button(icon_label(Glyph::Gear, TEXT_SOFT, "Open Settings"))
                .id("launch-at-login-approval")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.request_login_item(LoginItemRequest::OpenSettings);
                    cx.notify();
                }))
                .into_any_element()
        } else {
            toggle(launch_at_login_position)
        };
        let menu_bar_position = self.menu_bar_icon_toggle.render_position(window);
        let dock_position = self.dock_icon_toggle.render_position(window);
        let preview = self.preview;
        settings_pane_titled(
            "General",
            "general-scroll",
            div()
                .child(settings_section_label("STARTUP"))
                .child(
                    settings_panel()
                                    .child(
                                        settings_row(
                                            "Launch at login",
                                            "Start Hello when you log in",
                                            launch_at_login_control,
                                        )
                                        .id("launch-at-login-setting")
                                        .when(
                                            matches!(self.launch_at_login_status, Some(LoginItemStatus::Enabled | LoginItemStatus::Disabled))
                                                && (self.preview || self.login_item_worker.is_some()),
                                            |row| {
                                                row.on_click(cx.listener(
                                                    |this, _, _, cx| {
                                                        let enabled = !this.launch_at_login_toggle.enabled();
                                                        this.set_launch_at_login(enabled, cx);
                                                    },
                                                ))
                                            },
                                        ),
                                    )
                                    .when_some(
                                        self.launch_at_login_error.clone(),
                                        |settings, error| {
                                            settings.child(
                                                div()
                                                    .px_4()
                                                    .py_2()
                                                    .text_size(px(11.0))
                                                    .text_color(rgb(NEGATIVE))
                                                    .child(error),
                                            )
                                        },
                                    )
                )
                .child(settings_section_label("MENU BAR & DOCK"))
                .child(
                    settings_panel()
                        .child(
                                                        settings_row(
                                "Show menu bar icon",
                                "Quick access to paste, models, and settings",
                                toggle(menu_bar_position),
                            )
                            .id("menu-bar-icon-setting")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let visible = !this.settings.show_menu_bar_icon;
                                this.set_menu_bar_icon(visible, cx);
                            })),
                        )
                        .child(
                            settings_row(
                                "Show Dock icon",
                                                                "Show Hello in the Dock when the window is closed",
                                toggle(dock_position),
                            )
                            .id("dock-icon-setting")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if !this.update_settings(cx, |settings| {
                                    settings.show_dock_icon = !settings.show_dock_icon
                                }) {
                                    return;
                                }
                                this.dock_icon_toggle
                                    .set_enabled(this.settings.show_dock_icon);
                            })),
                        )
                        .child(
                                div()
                                    .px_4()
                                    .py_3()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .text_size(px(12.0))
                                    .text_color(rgb(TEXT_SOFT))
                                    .bg(rgb(0x1f2a3d))
                                    .child(div().flex_1().min_w_0().child(background_quit_text(
                                        self.settings.show_menu_bar_icon,
                                        self.settings.show_dock_icon,
                                    )))
                                    .child(
                                        compact_button(icon_label(Glyph::Power, TEXT_SOFT, "Quit Hello"))
                                            .id("quit-hello-background")
                                            .flex_none()
                                            .bg(tone(SURFACE_HOVER))
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                if !preview {
                                                    cx.quit();
                                                }
                                            }),
                                    ),
                        ),
                )
                .child(settings_section_label("AI APPS"))
                .child(
                    settings_panel().child(
                        settings_row(
                            "Share with AI apps",
                            "AI apps that support MCP can search your dictations and read your meeting notes. Read-only, on this Mac. Copy the setup and add it to the app\u{2019}s MCP settings.",
                            compact_button(if self.mcp_setup_copied {
                                icon_label(Glyph::Check, TEXT_SOFT, "Copied")
                            } else {
                                icon_label(Glyph::Copy, TEXT_SOFT, "Copy setup")
                            })
                            .id("copy-mcp-setup")
                            .flex_none()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.copy_mcp_setup(cx);
                            })),
                        )
                        .border_b_0(),
                    ),
                )
                .child(settings_section_label("ABOUT"))
                .child(
                    settings_panel().child(
                        settings_row(
                            "Hello",
                            "Free, private dictation and meeting notes from Minute Campus. Everything stays on your Mac.",
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(rgb(MUTED))
                                        .child(format!("Version {APP_VERSION}")),
                                )
                                .children(about_update_button(self.update_status, self.preview)),
                        )
                        .border_b_0(),
                    ),
                ),
        )
    }

    fn render_sounds(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let sound_volume_position = self.sound_volume_spring.render_position(window);
        let selected_volume = sound_volume_index(&self.settings);
        let sound_volume = sliding_segmented_control(sound_volume_position, &[34.0; 5]).children(
            crate::desktop_ui::SOUND_VOLUME_STEPS
                .into_iter()
                .enumerate()
                .map(|(index, (label, volume))| {
                    sliding_segmented_item(34.0, selected_volume == index)
                        .id(("sound-volume", index))
                        .text_size(px(10.0))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.update_settings(cx, |settings| {
                                settings.sound_effects = volume > 0.0;
                                if volume > 0.0 {
                                    settings.sound_effect_volume = volume;
                                }
                            }) {
                                return;
                            }
                            this.sound_volume_spring.set_target(index as f32);
                            if volume > 0.0 && !this.preview {
                                crate::feedback::play(crate::feedback::Tone::DictationStart);
                            }
                        }))
                }),
        );
        let sounds_on = self.settings.sound_effects;
        let sound_chips = crate::feedback::SoundTheme::ALL
            .into_iter()
            .enumerate()
            .map(|(index, theme)| {
                let selected = self.settings.sound_theme == theme;
                div()
                    .id(("sound-theme", index))
                    .h(px(34.0))
                    .px(px(16.0))
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_full()
                    .border_1()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .when(selected, |chip| {
                        chip.bg(rgb(ACCENT))
                            .border_color(rgb(ACCENT))
                            .text_color(rgb(0xffffff))
                    })
                    .when(!selected, |chip| {
                        chip.bg(rgb(0x2a2a2e))
                            .border_color(rgb(0x38383d))
                            .text_color(rgb(TEXT_SOFT))
                            .hover(|chip| chip.bg(rgb(0x333338)))
                    })
                    .child(theme.label())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let changed = this.settings.sound_theme != theme;
                        if (!changed
                            || this.update_settings(cx, |settings| settings.sound_theme = theme))
                            && !this.preview
                        {
                            crate::feedback::preview();
                        }
                    }))
            });
        settings_pane_titled(
            "Sounds",
            "sounds-scroll",
            div()
                .child(settings_section_label("VOLUME"))
                .child(
                    settings_panel().child(
                        settings_row(
                            "Sound volume",
                            "Start, processing, cancel, and error tones",
                            sound_volume,
                        )
                        .border_b_0()
                        .id("sound-effects-setting"),
                    ),
                )
                .child(settings_section_label("SOUND THEME"))
                .child(
                    settings_panel().child(
                        div()
                            .px_4()
                            .py_4()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(settings_copy(
                                "Dictation sounds",
                                if sounds_on {
                                    "Played when you start, finish, or cancel. Click one to hear it."
                                } else {
                                    "Sounds are off. Raise the volume above to hear them."
                                },
                            ))
                            .child(div().flex().flex_wrap().gap_2().children(sound_chips)),
                    ),
                ),
        )
    }

    fn toggle_microphone_picker(&mut self, cx: &mut Context<Self>) {
        self.microphone_picker_open = !self.microphone_picker_open;
        if self.microphone_picker_open {
            match crate::audio::input_device_names() {
                Ok(devices) => {
                    self.microphone_devices = devices;
                    self.microphone_picker_error = None;
                }
                Err(error) => self.microphone_picker_error = Some(error.to_string()),
            }
        }
        cx.notify();
    }

    fn render_setup(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let status = self.setup_status;
        let microphone = match status.microphone {
            PermissionState::Ready => setup_ready_badge(),
            PermissionState::NeedsRequest => glyph_button(Glyph::Shield, "Allow")
                .id("setup-microphone")
                .bg(tone(CANVAS))
                .on_click(cx.listener(|_this, _, _, cx| {
                    crate::onboarding::request_microphone();
                    cx.notify();
                }))
                .into_any_element(),
            PermissionState::NeedsSettings => glyph_button(Glyph::Gear, "Open Settings")
                .id("setup-microphone")
                .bg(tone(CANVAS))
                .on_click(cx.listener(|_this, _, _, cx| {
                    crate::onboarding::open_permission_settings("microphone");
                    cx.notify();
                }))
                .into_any_element(),
        };
        let mut permission_items: Vec<(&'static str, &'static str, AnyElement)> = Vec::new();
        if status.microphone != PermissionState::Ready {
            permission_items.push((
                "Microphone",
                if self.settings.commands_enabled {
                    "Hear commands and dictation."
                } else {
                    "Record dictation while you hold the shortcut."
                },
                microphone,
            ));
        }
        if status.input_monitoring != PermissionState::Ready {
            let input_monitoring = glyph_button(Glyph::Shield, "Allow")
                .id("setup-input-monitoring")
                .bg(tone(CANVAS))
                .on_click(cx.listener(|_this, _, _, cx| {
                    crate::permission_guide::show_input_monitoring();
                    cx.notify();
                }))
                .into_any_element();
            permission_items.push((
                "Input Monitoring",
                "Recognize the dictation shortcut anywhere.",
                input_monitoring,
            ));
        }
        if status.accessibility != PermissionState::Ready {
            let accessibility = glyph_button(Glyph::Shield, "Allow")
                .id("setup-accessibility")
                .bg(tone(CANVAS))
                .on_click(cx.listener(|_this, _, _, cx| {
                    crate::permission_guide::show_accessibility();
                    cx.notify();
                }))
                .into_any_element();
            permission_items.push((
                "Accessibility",
                if self.settings.commands_enabled {
                    "Paste text and run keyboard commands."
                } else {
                    "Paste completed dictation into the foreground app."
                },
                accessibility,
            ));
        }
        let permission_count = permission_items.len();
        let permission_rows = permission_items
            .into_iter()
            .enumerate()
            .map(|(index, (title, description, control))| {
                settings_row(title, description, control)
                    .when(index + 1 == permission_count, |row| row.border_b_0())
            })
            .collect::<Vec<_>>();
        let models_ready = status.transcription_model;
        let model_notice =
            dictation_model_notice(status, self.transcription_status.model.is_some());
        let models = if models_ready {
            setup_ready_badge()
        } else {
            compact_button(icon_label(Glyph::Download, ON_ACCENT, "Choose model"))
                .id("setup-models")
                .bg(rgb(ACCENT))
                .text_color(rgb(ON_ACCENT))
                .font_weight(FontWeight::SEMIBOLD)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.transcription_picker_language =
                        Some(this.settings.transcription.language.clone());
                    this.clear_transcription_error();
                    cx.notify();
                }))
                .into_any_element()
        };

        div()
            .id("setup-backdrop")
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x000000dd))
            .child(
                div()
                    .id("setup")
                    .w(px(640.0))
                    .p_6()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .rounded(px(PANEL_RADIUS + 2.0))
                    .border_1()
                    .border_color(tone(LINE))
                    .bg(rgb(crate::desktop_ui::SHEET))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(18.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Set up Hello"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(rgb(MUTED))
                                    .child("Allow the permissions and choose a speech model to start dictating."),
                            ),
                    )
                    .when(!permission_rows.is_empty(), |setup| {
                        setup.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(setup_group_label("PERMISSIONS NEEDED"))
                                .child(settings_panel().children(permission_rows)),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(setup_group_label("LOCAL MODELS"))
                            .child(
                                settings_panel().child(
                                    settings_row(
                                        if let Some((title, _)) = model_notice {
                                            title
                                        } else {
                                            "Speech model"
                                        },
                                        if let Some((_, description)) = model_notice {
                                            description
                                        } else {
                                            "The selected model transcribes speech entirely on this Mac."
                                        },
                                        models,
                                    )
                                    .border_b_0(),
                                ),
                            ),
                    )
                    .when(crate::MEETINGS_ENABLED, |setup| {
                        setup.child(
                            div()
                                .text_size(px(10.0))
                                .line_height(px(16.0))
                                .text_color(rgb(FAINT))
                                .child("Meeting recording requests Screen & System Audio Recording separately when you use it."),
                        )
                    }),
            )
            .into_any_element()
    }

    fn save_settings(&mut self, cx: &mut Context<Self>) {
        // Modes and text fields are explicit drafts; failed writes remain dirty
        // for retry or the close-time flush.
        self.settings_dirty = true;
        if let Err(error) = self.persist_settings() {
            tracing::error!(%error, "could not save app settings");
        }
        cx.notify();
    }

    fn persist_settings(&mut self) -> color_eyre::Result<()> {
        self.commit_settings(self.settings_candidate())
    }

    fn settings_candidate(&self) -> AppSettings {
        let mut candidate = self.settings.clone();
        self.mode_editors.project(&mut candidate);
        candidate
    }

    /// Saves before assigning so a failed save leaves the live settings
    /// untouched; the generation bump supersedes any pending debounced save.
    fn commit_settings(&mut self, candidate: AppSettings) -> color_eyre::Result<()> {
        #[cfg(test)]
        if let Some(save) = self.settings_save_override {
            return self.commit_settings_with(candidate, save);
        }
        let preview = self.preview;
        self.commit_settings_with(
            candidate,
            |candidate| {
                if preview { Ok(()) } else { candidate.save() }
            },
        )
    }

    fn commit_settings_with(
        &mut self,
        candidate: AppSettings,
        save: impl FnOnce(&AppSettings) -> color_eyre::Result<()>,
    ) -> color_eyre::Result<()> {
        if let Err(error) = self.settings.commit_with(candidate, save) {
            self.settings_load_error = Some(error.to_string());
            return Err(error);
        }
        self.settings_save_generation = self.settings_save_generation.wrapping_add(1);
        self.settings_dirty = false;
        self.settings_load_error = None;
        Ok(())
    }

    fn update_settings(
        &mut self,
        cx: &mut Context<Self>,
        update: impl FnOnce(&mut AppSettings),
    ) -> bool {
        let mut candidate = self.settings_candidate();
        update(&mut candidate);
        let saved = self.commit_settings(candidate).is_ok();
        cx.notify();
        saved
    }

    fn set_double_tap_lock(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.update_settings(cx, |settings| {
            settings.double_tap_lock = enabled;
            if !enabled {
                settings.double_tap_only = false;
            }
        }) {
            self.double_tap_toggle.set_enabled(enabled);
        }
    }

    fn set_double_tap_only(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.update_settings(cx, |settings| {
            settings.double_tap_only =
                enabled && settings.double_tap_lock && settings.dictation_hotkey.key.is_some();
        });
    }

    fn processing_input(
        placeholder: &'static str,
        initial: &str,
        cx: &mut Context<Self>,
    ) -> ProcessingInput {
        let entity = cx.new(|cx| TextInput::new(cx, placeholder, initial));
        Self::synchronized_processing_input(entity, cx)
    }

    fn replacement_inputs(
        replacement: &TextReplacement,
        cx: &mut Context<Self>,
    ) -> ReplacementInputs {
        ReplacementInputs {
            matched_phrase: Self::processing_input(
                "Spoken phrase (e.g. open code)",
                &replacement.matched_phrase,
                cx,
            ),
            output: Self::processing_input("Replacement (e.g. GitHub)", &replacement.output, cx),
        }
    }

    fn profile_name_input(initial: &str, cx: &mut Context<Self>) -> ProcessingInput {
        let entity = cx.new(|cx| TextInput::new(cx, "Your name", initial));
        let subscription = cx.subscribe(&entity, |this, _, _: &TextChanged, cx| {
            this.settings.profile_name =
                this.profile_name.entity.read(cx).text().trim().to_string();
            this.schedule_settings_save(cx);
            cx.notify();
        });
        ProcessingInput {
            entity,
            _subscriptions: vec![subscription],
        }
    }

    fn set_indicator_style(&mut self, style: IndicatorStyle, cx: &mut Context<Self>) {
        if self.settings.indicator_style == style {
            return;
        }
        self.update_settings(cx, |settings| settings.indicator_style = style);
    }

    fn set_theme(&mut self, theme: ColorTheme, cx: &mut Context<Self>) {
        if self.settings.theme == theme {
            return;
        }
        if self.update_settings(cx, |settings| settings.theme = theme) {
            self.theme_spring.set_target(theme_index(theme) as f32);
        }
    }

    fn set_indicator_position(&mut self, position: IndicatorPosition, cx: &mut Context<Self>) {
        if self.settings.indicator_position == Some(position) {
            return;
        }
        if self.update_settings(cx, |settings| settings.indicator_position = Some(position)) {
            self.indicator_position_spring
                .set_target(indicator_position_index(position) as f32);
        }
    }

    fn set_indicator_alignment(&mut self, alignment: IndicatorAlignment, cx: &mut Context<Self>) {
        if self.settings.indicator_alignment == alignment {
            return;
        }
        if self.update_settings(cx, |settings| settings.indicator_alignment = alignment) {
            self.indicator_alignment_spring
                .set_target(indicator_alignment_index(alignment) as f32);
        }
    }

    /// Moves the indicator to one of the six places on the Appearance map.
    fn set_indicator_place(
        &mut self,
        position: IndicatorPosition,
        alignment: IndicatorAlignment,
        cx: &mut Context<Self>,
    ) {
        if self.settings.indicator_position == Some(position)
            && self.settings.indicator_alignment == alignment
        {
            return;
        }
        if self.update_settings(cx, |settings| {
            settings.indicator_position = Some(position);
            settings.indicator_alignment = alignment;
        }) {
            self.indicator_position_spring
                .set_target(indicator_position_index(position) as f32);
            self.indicator_alignment_spring
                .set_target(indicator_alignment_index(alignment) as f32);
        }
    }

    fn set_multilingual(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if !self.update_settings(cx, |settings| settings.multilingual.enabled = enabled) {
            return;
        }
        self.multilingual_toggle.set_enabled(enabled);
        if enabled && self.settings.multilingual.routing == LanguageRouting::Auto && !self.preview {
            self.download_language_model(TranscriptionModelId::WhisperBaseLanguageId);
        }
    }

    /// Menu choice: switches the second language on if needed, then routes.
    fn choose_language(&mut self, routing: LanguageRouting, cx: &mut Context<Self>) {
        if !self.settings.multilingual.enabled {
            self.set_multilingual(true, cx);
        }
        self.set_language_routing(routing, cx);
        cx.notify();
    }

    fn set_language_routing(&mut self, routing: LanguageRouting, cx: &mut Context<Self>) {
        if self.update_settings(cx, |settings| settings.multilingual.routing = routing)
            && routing == LanguageRouting::Auto
            && !self.preview
        {
            self.download_language_model(TranscriptionModelId::WhisperBaseLanguageId);
        }
    }

    /// Fetch a helper model in the background; the poll loop picks up the
    /// result and the worker loads it on its next reload.
    fn download_language_model(&mut self, id: TranscriptionModelId) {
        let definition = crate::transcription_models::definition(id);
        if self.language_download.is_some()
            || !definition.hosted()
            || crate::transcription_models::is_installed(definition, "auto")
        {
            return;
        }
        let bytes = Arc::new(AtomicU64::new(0));
        let progress = bytes.clone();
        let (sender, receiver) = sync_channel(1);
        thread::spawn(move || {
            let canceled = AtomicBool::new(false);
            let result = crate::transcription_models::download_with_progress(
                definition, &canceled, &progress,
            )
            .map(drop)
            .map_err(|error| error.to_string());
            let _ = sender.send(result);
        });
        self.language_download_error = None;
        self.language_download = Some(LanguageDownload {
            model: id,
            bytes,
            done: receiver,
        });
    }

    fn set_polish_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.update_settings(cx, |settings| settings.polish.enabled = enabled) {
            self.polish_toggle.set_enabled(enabled);
            if enabled {
                self.start_polish_download();
            }
        }
    }

    /// Fetch the AI polish model unless it is already here or on its way.
    fn start_polish_download(&mut self) {
        if self.preview
            || self.polish_download.is_some()
            || crate::polish::model_installed()
            || !crate::polish::runtime_available()
        {
            return;
        }
        let bytes = Arc::new(AtomicU64::new(0));
        let canceled = Arc::new(AtomicBool::new(false));
        let (sender, receiver) = sync_channel(1);
        let (progress, cancel) = (bytes.clone(), canceled.clone());
        thread::spawn(move || {
            let result = crate::polish::download_model(&cancel, &progress)
                .map_err(|error| error.to_string());
            let _ = sender.send(result);
        });
        self.polish_download_error = None;
        self.polish_download = Some(PolishDownload {
            bytes,
            canceled,
            done: receiver,
        });
    }

    fn poll_polish_download(&mut self) -> bool {
        let Some(download) = &self.polish_download else {
            return false;
        };
        match download.done.try_recv() {
            Ok(result) => {
                let canceled = download.canceled.load(Ordering::Relaxed);
                self.polish_download = None;
                if let Err(error) = result
                    && !canceled
                {
                    self.polish_download_error = Some(error);
                }
                crate::polish::refresh_model_state();
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.polish_download = None;
                true
            }
        }
    }

    fn render_polish(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let polish = self.settings.polish;
        let enabled_position = self.polish_toggle.render_position(window);
        let available = crate::polish::runtime_available();
        let installed = crate::polish::model_installed();
        let gigabytes = |bytes: u64| bytes as f64 / 1_000_000_000.0;
        let total = gigabytes(crate::polish::MODEL_BYTES);
        let (model_detail, model_control): (String, AnyElement) = if !available {
            (
                "This copy of Hello doesn't include the AI helper.".into(),
                div().into_any_element(),
            )
        } else if installed {
            (
                format!(
                    "{} · {total:.1} GB · on this Mac",
                    crate::polish::MODEL_NAME
                ),
                icon_chip(glyph(Glyph::Bolt, 12.0, 0x30d158), "Ready")
                    .text_color(rgb(POSITIVE))
                    .into_any_element(),
            )
        } else if let Some(download) = &self.polish_download {
            let received = gigabytes(download.bytes.load(Ordering::Relaxed));
            (
                format!("Downloading {received:.1} of {total:.1} GB"),
                compact_button("Cancel")
                    .id("polish-download-cancel")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(download) = &this.polish_download {
                            download.canceled.store(true, Ordering::Relaxed);
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
            )
        } else {
            (
                self.polish_download_error.clone().unwrap_or_else(|| {
                    format!(
                        "{} · {total:.1} GB download, needed before polishing",
                        crate::polish::MODEL_NAME
                    )
                }),
                glyph_button(
                    Glyph::Download,
                    if self.polish_download_error.is_some() {
                        "Try again".to_string()
                    } else {
                        format!("Download {total:.1} GB")
                    },
                )
                .id("polish-download")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.start_polish_download();
                    cx.notify();
                }))
                .into_any_element(),
            )
        };
        let length_position = self.polish_length_spring.render_position(window);
        let length_widths = [116.0, 124.0, 92.0];
        let length_control = sliding_segmented_control(length_position, &length_widths)
            .id("polish-length")
            .children(
                crate::polish::PolishLength::ALL
                    .into_iter()
                    .enumerate()
                    .map(|(index, length)| {
                        sliding_segmented_item(length_widths[index], polish.length == length)
                            .id(("polish-length", index))
                            .child(length.label())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.settings.polish.length == length {
                                    return;
                                }
                                if this
                                    .update_settings(cx, |settings| settings.polish.length = length)
                                {
                                    this.polish_length_spring.set_target(index as f32);
                                }
                            }))
                    }),
            );
        let style_position = self.polish_style_spring.render_position(window);
        let style_widths = [88.0, 74.0, 70.0, 72.0, 84.0];
        let style_control = sliding_segmented_control(style_position, &style_widths)
            .id("polish-style")
            .children(crate::polish::PolishStyle::ALL.into_iter().enumerate().map(
                |(index, style)| {
                    sliding_segmented_item(style_widths[index], polish.style == style)
                        .id(("polish-style", index))
                        .child(style.label())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.settings.polish.style == style {
                                return;
                            }
                            if this.update_settings(cx, |settings| settings.polish.style = style) {
                                this.polish_style_spring.set_target(index as f32);
                            }
                        }))
                },
            ));
        let kind_widths = [74.0, 74.0, 72.0];
        let kind_control =
            |id: &'static str,
             current: crate::polish::PolishStyle,
             set: fn(&mut crate::polish::KindStyles, crate::polish::PolishStyle)| {
                let selected = crate::polish::KindStyles::CHOICES
                    .iter()
                    .position(|style| *style == current)
                    .unwrap_or(1);
                sliding_segmented_control(selected as f32, &kind_widths)
                    .id(id)
                    .children(
                        crate::polish::KindStyles::CHOICES
                            .into_iter()
                            .enumerate()
                            .map(|(index, style)| {
                                sliding_segmented_item(kind_widths[index], style == current)
                                    .id((id, index))
                                    .child(style.label())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.update_settings(cx, |settings| {
                                            set(&mut settings.polish.kinds, style)
                                        });
                                    }))
                            }),
                    )
            };
        let chat_control = kind_control("polish-kind-chat", polish.kinds.chat, |kinds, style| {
            kinds.chat = style
        });
        let email_control =
            kind_control("polish-kind-email", polish.kinds.email, |kinds, style| {
                kinds.email = style
            });
        let other_control =
            kind_control("polish-kind-other", polish.kinds.other, |kinds, style| {
                kinds.other = style
            });
        let ready_position = self.polish_ready_spring.render_position(window);
        let ready_widths = [92.0, 66.0, 70.0];
        let ready_control = sliding_segmented_control(ready_position, &ready_widths)
            .id("polish-keep-ready")
            .children(
                crate::polish::PolishKeepReady::ALL
                    .into_iter()
                    .enumerate()
                    .map(|(index, keep)| {
                        sliding_segmented_item(ready_widths[index], polish.keep_ready == keep)
                            .id(("polish-keep-ready", index))
                            .child(keep.label())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.settings.polish.keep_ready == keep {
                                    return;
                                }
                                if this.update_settings(cx, |settings| {
                                    settings.polish.keep_ready = keep
                                }) {
                                    this.polish_ready_spring.set_target(index as f32);
                                }
                            }))
                    }),
            );
        settings_panel()
            .child(
                settings_row(
                    "Use AI polish",
                    "Removes filler words and false starts, keeps your corrections and fixes punctuation. Runs on your Mac.",
                    toggle(enabled_position),
                )
                .when(!polish.enabled, |row| row.border_b_0())
                .id("polish-setting")
                .on_click(cx.listener(|this, _, _, cx| {
                    let enabled = !this.settings.polish.enabled;
                    this.set_polish_enabled(enabled, cx);
                })),
            )
            .when(polish.enabled, |panel| {
                panel
                    .child(settings_row("AI model", model_detail, model_control))
                    .child(settings_row(
                        "Style",
                        "Automatic picks one from the app. AI assistants and code editors always get the direct style",
                        style_control,
                    ))
                    .when(polish.style == crate::polish::PolishStyle::Automatic, |panel| {
                        panel
                            .child(settings_row(
                                "In chat apps",
                                "WhatsApp, Slack, Messages, Telegram, Discord",
                                chat_control,
                            ))
                            .child(settings_row(
                                "In email",
                                "Mail, Outlook, Gmail, Spark",
                                email_control,
                            ))
                            .child(settings_row(
                                "Everywhere else",
                                "Documents, notes and the rest",
                                other_control,
                            ))
                    })
                    .child(settings_row(
                        "Polish dictations",
                        "Longer ones wait about 1 second more per 30 words before pasting",
                        length_control,
                    ))
                    .child(
                        settings_row(
                            "Keep the AI ready",
                            "After this long unused, the AI unloads and the next dictation waits about 2 seconds for it. Always keeps about 3 GB of memory in use.",
                            ready_control,
                        )
                        .border_b_0(),
                    )
            })
            .into_any_element()
    }

    fn poll_language_download(&mut self) -> bool {
        let Some(download) = &self.language_download else {
            return false;
        };
        match download.done.try_recv() {
            Ok(result) => {
                self.language_download = None;
                if let Err(error) = result {
                    self.language_download_error = Some(error);
                }
                // Bump the runtime selection so the worker loads the new model.
                crate::app_settings::refresh_second_language();
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.language_download = None;
                true
            }
        }
    }

    fn render_languages(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let multilingual = self.settings.multilingual.clone();
        let enabled_position = self.multilingual_toggle.render_position(window);
        let second_name =
            crate::transcription_models::language_name(&multilingual.second.language).to_string();
        let main_name =
            crate::transcription_models::language_name(&self.settings.transcription.language)
                .to_string();
        let routing_index = LanguageRouting::ALL
            .iter()
            .position(|routing| *routing == multilingual.routing)
            .unwrap_or(0);
        let routing_widths = [96.0, 78.0, 78.0];
        let routing_labels = [
            "Auto-detect".to_string(),
            main_name.clone(),
            second_name.clone(),
        ];
        let routing_control = sliding_segmented_control(routing_index as f32, &routing_widths)
            .children(
                LanguageRouting::ALL
                    .into_iter()
                    .enumerate()
                    .map(|(index, routing)| {
                        sliding_segmented_item(
                            routing_widths[index],
                            routing == multilingual.routing,
                        )
                        .id(("language-routing", index))
                        .child(routing_labels[index].clone())
                        .on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.set_language_routing(routing, cx)
                            }),
                        )
                    }),
            );
        let model_status = |id: TranscriptionModelId, this: &Self| -> AnyElement {
            let definition = crate::transcription_models::definition(id);
            let installed = crate::transcription_models::is_installed(definition, "auto");
            let downloading = this
                .language_download
                .as_ref()
                .filter(|download| download.model == id);
            if installed {
                icon_chip(glyph(Glyph::Bolt, 12.0, 0x30d158), "Ready")
                    .text_color(rgb(POSITIVE))
                    .into_any_element()
            } else if let Some(download) = downloading {
                let total = definition.download_bytes().unwrap_or(1).max(1);
                let percent = download.bytes.load(Ordering::Relaxed) * 100 / total;
                chip(format!("Downloading {percent}%")).into_any_element()
            } else if definition.hosted() {
                glyph_button(
                    Glyph::Download,
                    format!("Download {}", definition.size_label()),
                )
                .id(("language-model-download", id as usize))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.download_language_model(id);
                    cx.notify();
                }))
                .into_any_element()
            } else {
                chip("Not installed")
                    .text_color(rgb(MUTED))
                    .into_any_element()
            }
        };
        let second_status = model_status(multilingual.second.model, self);
        let detector_status = model_status(TranscriptionModelId::WhisperBaseLanguageId, self);
        let samples_position = self.language_samples_toggle.render_position(window);
        let samples_on = multilingual.collect_samples;
        let samples_saved = crate::language_samples::count();
        let second_definition = crate::transcription_models::definition(multilingual.second.model);
        let banglish = multilingual.banglish;
        let script_control = segmented_control()
            .child(
                segmented_item(!banglish)
                    .id("bangla-script-letters")
                    .cursor_pointer()
                    .child("\u{9ac}\u{9be}\u{982}\u{9b2}\u{9be}")
                    .on_click(cx.listener(|this, _, _, cx| this.set_banglish(false, cx))),
            )
            .child(
                segmented_item(banglish)
                    .id("bangla-script-banglish")
                    .cursor_pointer()
                    .child("Banglish")
                    .on_click(cx.listener(|this, _, _, cx| this.set_banglish(true, cx))),
            );
        let script_note = if multilingual.routing == LanguageRouting::Main {
            "Bangla needs Auto-detect or Bangla above".to_string()
        } else if banglish {
            "Pasted in English letters: ami valo achi, tumi kemon acho?".to_string()
        } else {
            "Pasted in Bangla letters: \u{986}\u{9ae}\u{9bf} \u{9ad}\u{9be}\u{9b2}\u{9cb} \u{986}\u{99b}\u{9bf}".to_string()
        };
        settings_panel()
            .child(
                settings_row(
                    "Bangla + English",
                    "Speak either language. Hello keeps both models ready and picks the right one.",
                    toggle(enabled_position),
                )
                .when(!multilingual.enabled, |row| row.border_b_0())
                .id("multilingual-setting")
                .on_click(cx.listener(|this, _, _, cx| {
                    let enabled = !this.settings.multilingual.enabled;
                    this.set_multilingual(enabled, cx);
                })),
            )
            .when(multilingual.enabled, |panel| {
                panel
                    .child(settings_row(
                        "Language",
                        "Auto-detect listens to each recording first",
                        routing_control,
                    ))
                    .child(settings_row("Write Bangla as", script_note, script_control))
                    .child(settings_row(
                        "Bangla model",
                        format!(
                            "{} · {}",
                            second_definition.name,
                            second_definition.size_label()
                        ),
                        second_status,
                    ))
                    .child(settings_row(
                        "Language detector",
                        "Whisper base · 85 MB · only used by Auto-detect",
                        detector_status,
                    ))
                    .child(
                        settings_row(
                            "Help tune Bangla",
                            if samples_on {
                                format!(
                                    "Saving your dictations on this Mac · {samples_saved} of {} saved",
                                    crate::language_samples::MAX_SAMPLES
                                )
                            } else if samples_saved > 0 {
                                format!("Off · {samples_saved} recordings kept on this Mac")
                            } else {
                                "Save your next dictations on this Mac so language switching can \
                                 be tuned to your voice"
                                    .to_string()
                            },
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .when(samples_saved > 0, |controls| {
                                    controls.child(
                                        compact_button(icon_label(Glyph::Folder, TEXT_SOFT, "Show"))
                                            .id("language-samples-show")
                                            .on_click(cx.listener(|_, _, _, cx| {
                                                cx.stop_propagation();
                                                if let Ok(directory) =
                                                    crate::language_samples::directory()
                                                {
                                                    open_path(&directory);
                                                }
                                            })),
                                    )
                                })
                                .child(toggle(samples_position)),
                        )
                        .border_b_0()
                        .id("language-samples-setting")
                        .on_click(cx.listener(|this, _, _, cx| {
                            let enabled = !this.settings.multilingual.collect_samples;
                            if this.update_settings(cx, |settings| {
                                settings.multilingual.collect_samples = enabled
                            }) {
                                this.language_samples_toggle.set_enabled(enabled);
                            }
                        })),
                    )
                    .when_some(self.language_download_error.clone(), |panel, error| {
                        panel.child(
                            div()
                                .px_4()
                                .pb_3()
                                .text_size(px(11.0))
                                .text_color(rgb(NEGATIVE))
                                .child(error),
                        )
                    })
            })
            .into_any_element()
    }

    fn set_banglish(&mut self, banglish: bool, cx: &mut Context<Self>) {
        self.update_settings(cx, |settings| settings.multilingual.banglish = banglish);
        cx.notify();
    }

    fn set_menu_bar_icon(&mut self, visible: bool, cx: &mut Context<Self>) {
        if !self.update_settings(cx, |settings| settings.show_menu_bar_icon = visible) {
            return;
        }
        self.menu_bar_icon_toggle.set_enabled(visible);
        if !self.preview {
            crate::status_item::set_visible(visible);
        }
    }

    fn transcription_hints_input(initial: &str, cx: &mut Context<Self>) -> ProcessingInput {
        let entity = cx.new(|cx| {
            TextInput::multiline(
                cx,
                "Names and terms Whisper should expect, e.g. GitHub, Dhaka...",
                initial,
            )
        });
        let subscription = cx.subscribe(&entity, |this, _, _: &TextChanged, cx| {
            this.settings.transcription.recognition_hints =
                this.transcription_hints.entity.read(cx).text().to_string();
            this.schedule_settings_save(cx);
        });
        ProcessingInput {
            entity,
            _subscriptions: vec![subscription],
        }
    }

    fn synchronized_processing_input(
        entity: Entity<TextInput>,
        cx: &mut Context<Self>,
    ) -> ProcessingInput {
        let subscription = cx.subscribe(&entity, |this, _, _: &TextChanged, cx| {
            this.sync_processing_settings(cx)
        });
        ProcessingInput {
            entity,
            _subscriptions: vec![subscription],
        }
    }

    fn application_search_input(cx: &mut Context<Self>) -> ProcessingInput {
        let entity = cx.new(|cx| TextInput::picker(cx, "Search applications", ""));
        let changed = cx.subscribe(&entity, |this, _, _: &TextChanged, cx| {
            this.application_picker_highlight = 0;
            cx.notify();
        });
        let navigate = cx.subscribe(&entity, |this, _, event: &TextNavigate, cx| {
            let count = this.application_choice_names(cx).len();
            if count > 0 {
                this.application_picker_highlight =
                    advance_highlight(this.application_picker_highlight, event.0, count);
                cx.notify();
            }
        });
        let submitted = cx.subscribe(&entity, |this, _, _: &TextSubmitted, cx| {
            if let Some(name) = this
                .application_choice_names(cx)
                .get(this.application_picker_highlight)
                .cloned()
            {
                this.add_mode_application(this.selected_mode, name, cx);
            }
        });
        let dismissed = cx.subscribe(&entity, |this, _, _: &TextDismissed, cx| {
            this.close_application_picker(cx);
            cx.notify();
        });
        ProcessingInput {
            entity,
            _subscriptions: vec![changed, navigate, submitted, dismissed],
        }
    }

    fn mode_inputs(mode: &DictationMode, cx: &mut Context<Self>) -> ModeInputs {
        ModeInputs {
            name: Self::processing_input("Mode name", &mode.name, cx),
            browser_hosts: Self::processing_input(
                "github.com, x.com",
                &mode.browser_hosts.join(", "),
                cx,
            ),
            replacements: mode
                .replacements
                .iter()
                .map(|replacement| Self::replacement_inputs(replacement, cx))
                .collect(),
        }
    }

    fn mode_editor(mode: &DictationMode, cx: &mut Context<Self>) -> ModeEditor {
        ModeEditor {
            settings: mode.clone(),
            inputs: Self::mode_inputs(mode, cx),
        }
    }

    fn mode_editors(settings: &AppSettings, cx: &mut Context<Self>) -> ModeEditors {
        let processing = &settings.dictation_processing;
        ModeEditors {
            default_mode: Self::mode_editor(&processing.default_mode, cx),
            modes: processing
                .modes
                .iter()
                .map(|mode| Self::mode_editor(mode, cx))
                .collect(),
        }
    }

    fn sync_processing_settings(&mut self, cx: &mut Context<Self>) {
        let row = &mut self.mode_editors.default_mode;
        apply_mode_inputs(&row.inputs, &mut row.settings, true, cx);
        for row in &mut self.mode_editors.modes {
            apply_mode_inputs(&row.inputs, &mut row.settings, false, cx);
        }
        self.schedule_settings_save(cx);
    }

    fn update_mode_settings(
        &mut self,
        selection: ModeSelection,
        cx: &mut Context<Self>,
        update: impl FnOnce(&mut DictationMode),
    ) -> bool {
        let mut candidate = self.settings_candidate();
        let mode = mode_settings_mut(&mut candidate, selection);
        update(mode);
        let mode = mode.clone();
        let saved = self.commit_settings(candidate).is_ok();
        if saved {
            self.mode_editor_mut(selection).settings = mode;
        }
        cx.notify();
        saved
    }

    fn add_mode(&mut self, cx: &mut Context<Self>) -> Option<ModeSelection> {
        let mut mode = self.mode_editors.default_mode.settings.clone();
        mode.name = format!("Mode {}", self.mode_editors.modes.len() + 1);
        mode.applications.clear();
        mode.browser_hosts.clear();
        let mut candidate = self.settings_candidate();
        candidate.dictation_processing.modes.push(mode.clone());
        let saved = self.commit_settings(candidate).is_ok();
        cx.notify();
        if !saved {
            return None;
        }
        let selection = ModeSelection::Custom(self.mode_editors.modes.len());
        self.mode_editors.modes.push(Self::mode_editor(&mode, cx));
        Some(selection)
    }

    fn delete_mode(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.mode_editors.modes.len() {
            return;
        }
        let mut candidate = self.settings_candidate();
        candidate.dictation_processing.modes.remove(index);
        if self.commit_settings(candidate).is_ok() {
            self.mode_editors.modes.remove(index);
            self.selected_mode = ModeSelection::Default;
            self.detail_open = false;
            self.mode_delete_armed = false;
            self.application_picker_open = false;
            self.transformation_picker_open = false;
        }
        cx.notify();
    }

    fn schedule_settings_save(&mut self, cx: &mut Context<Self>) {
        self.settings_dirty = true;
        self.settings_save_generation = self.settings_save_generation.wrapping_add(1);
        let generation = self.settings_save_generation;
        let delay = cx.background_executor().timer(Duration::from_millis(250));
        cx.spawn(async move |window, cx| {
            delay.await;
            let _ = window.update(cx, |window, cx| {
                if window.settings_save_generation == generation {
                    window.save_settings(cx);
                }
            });
        })
        .detach();
    }

    fn render_modes(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.shows_detail(Pane::Modes) {
            let detail = self.render_mode_detail(cx);
            return self.detail_page("Modes", None, detail, cx);
        }
        let add = glyph_button(Glyph::Plus, "New mode")
            .id("add-dictation-mode")
            .on_click(cx.listener(|this, _, window, cx| {
                if let Some(selection) = this.add_mode(cx) {
                    this.select_mode(selection, window, cx);
                    this.detail_open = true;
                }
            }));
        let custom_count = self.mode_editors.modes.len();
        let default_mode = mode_row(
            Glyph::Globe,
            "Global",
            "Used in every app",
            (true, true),
            &[],
            &[],
            &self.application_catalog,
        )
        .id("default-dictation-mode")
        .on_click(cx.listener(|this, _, window, cx| {
            this.select_mode(ModeSelection::Default, window, cx);
            this.detail_open = true;
        }));
        let custom_modes: Vec<AnyElement> = self
            .mode_editors
            .modes
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let name = input_text(&row.inputs.name, cx);
                let mode = &row.settings;
                mode_row(
                    Glyph::Layers,
                    name,
                    "Not linked to any app yet",
                    (index == 0, index + 1 == custom_count),
                    &mode.applications,
                    &mode.browser_hosts,
                    &self.application_catalog,
                )
                .id(("dictation-mode", index))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        this.select_mode(ModeSelection::Custom(index), window, cx);
                        this.mode_context_menu = Some(event.position);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_mode(ModeSelection::Custom(index), window, cx);
                    this.detail_open = true;
                }))
                .into_any_element()
            })
            .collect();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(pane_header("Modes"))
            .child(page_list(
                "modes-list",
                div()
                    .w_full()
                    .child(small_caps_label("Default".into()))
                    .child(plain_list().child(default_mode))
                    .child(
                        div()
                            .pt(px(18.0))
                            .pb(px(8.0))
                            .px(px(2.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(small_caps("Your modes".into()))
                            .child(add),
                    )
                    .child(if custom_modes.is_empty() {
                        empty_card("Add a mode to write differently in specific apps or websites.")
                            .mt_0()
                    } else {
                        plain_list().children(custom_modes)
                    }),
            ))
            .into_any_element()
    }

    fn render_mode_context_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let position = self.mode_context_menu?;
        Some(
            div()
                .absolute()
                .left(position.x)
                .top(position.y)
                .w(px(160.0))
                .p_1()
                .rounded(px(12.0))
                .border_1()
                .border_color(rgba(0xffffff1f))
                .bg(rgb(POPOVER))
                .child(
                    menu_item(Glyph::Trash, "Delete mode…", true)
                        .id("context-delete-mode")
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.mode_delete_armed = true;
                                this.detail_open = true;
                                this.mode_context_menu = None;
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_mode_detail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let selection = self.selected_mode;
        let is_default = selection == ModeSelection::Default;
        let (name, browser_hosts) = {
            let inputs = self.selected_mode_inputs_mut();
            (
                inputs.name.entity.clone(),
                inputs.browser_hosts.entity.clone(),
            )
        };
        let corrections = self.render_mode_replacements(selection, cx);
        let transformations = self.render_mode_transformations(selection, cx);
        let application_picker =
            (!is_default).then(|| self.render_application_picker(selection, cx));
        let basics = if is_default {
            compact_panel()
                .child(
                    div()
                        .px_4()
                        .py_4()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(glyph_badge(Glyph::Globe, 42.0, TINT_BLUE))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(16.0))
                                        .font_weight(FontWeight::BOLD)
                                        .child("Global"),
                                )
                                .child(div().text_size(px(11.5)).text_color(rgb(MUTED)).child(
                                    "Used in every app unless a more specific mode \
                                             matches.",
                                )),
                        ),
                )
                .into_any_element()
        } else {
            compact_panel()
                .child(
                    div()
                        .px_4()
                        .py_4()
                        .flex()
                        .items_center()
                        .gap_3()
                        .border_b_1()
                        .border_color(tone(LINE))
                        .child(glyph_badge(
                            Glyph::Layers,
                            42.0,
                            match selection {
                                ModeSelection::Custom(index) => mode_tint(index),
                                ModeSelection::Default => TINT_BLUE,
                            },
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(rgb(MUTED))
                                        .child("Mode name"),
                                )
                                .child(div().max_w(px(320.0)).child(name)),
                        ),
                )
                .when_some(application_picker, |panel, picker| {
                    panel.child(div().border_b_1().border_color(tone(LINE)).child(picker))
                })
                .child(
                    div()
                        .min_h(px(64.0))
                        .px_3()
                        .py_2()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_4()
                        .child(settings_copy(
                            "Web pages",
                            "Switch to this mode when one of these sites is open in Brave",
                        ))
                        .child(div().max_w(px(300.0)).flex_1().child(browser_hosts)),
                )
                .into_any_element()
        };

        let remove = (!is_default).then(|| {
            let action =
                if self.mode_delete_armed {
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(compact_button("Cancel").id("cancel-remove-mode").on_click(
                            cx.listener(|this, _, _, cx| {
                                this.mode_delete_armed = false;
                                cx.notify();
                            }),
                        ))
                        .child(
                            compact_button(icon_label(Glyph::Trash, NEGATIVE, "Confirm delete"))
                                .id("confirm-remove-mode")
                                .border_1()
                                .border_color(rgb(DANGER_BORDER))
                                .bg(rgb(DANGER_SURFACE))
                                .text_color(rgb(NEGATIVE))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let ModeSelection::Custom(index) = this.selected_mode else {
                                        return;
                                    };
                                    this.delete_mode(index, cx);
                                })),
                        )
                        .into_any_element()
                } else {
                    compact_button(icon_label(Glyph::Trash, NEGATIVE, "Delete mode"))
                        .id("remove-selected-mode")
                        .border_1()
                        .border_color(rgb(DANGER_BORDER))
                        .bg(rgb(DANGER_SURFACE))
                        .text_color(rgb(NEGATIVE))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.mode_delete_armed = true;
                            cx.notify();
                        }))
                        .into_any_element()
                };
            div()
                .pt_2()
                .flex()
                .items_center()
                .justify_end()
                .child(action)
                .into_any_element()
        });

        div()
            .id("mode-detail")
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .overflow_y_scroll()
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(SECTION_GAP))
                    .pb_5()
                    .child(basics)
                    .child(div().h(px(4.0)))
                    .child(group_heading("Text processing", None).px_1())
                    .child(corrections)
                    .child(transformations)
                    .when_some(remove, |detail, remove| {
                        detail.child(div().pt_1().child(remove))
                    }),
            )
            .into_any_element()
    }

    fn render_mode_transformations(
        &self,
        selection: ModeSelection,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.mode_settings(selection).transformations.clone();
        let catalog = &self.personal_commands_status.transformations;
        let selected_rows = selected
            .iter()
            .enumerate()
            .map(|(target_index, id)| {
                let name = catalog
                    .iter()
                    .find(|transformation| &transformation.id == id)
                    .map_or_else(|| id.clone(), |transformation| transformation.name.clone());
                let drag = TransformationDrag {
                    selection,
                    id: id.clone(),
                    name: name.clone(),
                    position: Point::default(),
                };
                let dragged_id = id.clone();
                let drop_id = id.clone();
                div()
                    .id(("mode-transformation", target_index))
                    .h(px(36.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(target_index + 1 < selected.len(), |row| {
                        row.border_b_1().border_color(tone(LINE))
                    })
                    .can_drop(move |value, _, _| {
                        value
                            .downcast_ref::<TransformationDrag>()
                            .is_some_and(|drag| drag.selection == selection && drag.id != drop_id)
                    })
                    .on_drop(cx.listener(move |this, drag: &TransformationDrag, _, cx| {
                        if drag.selection != selection {
                            return;
                        }
                        this.update_mode_settings(selection, cx, |mode| {
                            reorder_transformation(
                                &mut mode.transformations,
                                &drag.id,
                                target_index,
                            );
                        });
                    }))
                    .child(
                        div()
                            .id(("drag-mode-transformation", target_index))
                            .w(px(20.0))
                            .h_full()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .text_color(rgb(FAINT))
                            .child("⠿")
                            .on_drag(drag, |drag, position, _, cx| {
                                cx.new(|_| drag.clone().at(position))
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_x_hidden()
                            .text_size(px(11.0))
                            .text_color(rgb(TEXT_SOFT))
                            .truncate()
                            .child(name),
                    )
                    .child(
                        compact_button(glyph(Glyph::Close, 13.0, MUTED))
                            .id(("remove-mode-transformation", target_index))
                            .size(px(28.0))
                            .px_0()
                            .justify_center()
                            .text_size(px(14.0))
                            .text_color(rgb(MUTED))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.update_mode_settings(selection, cx, |mode| {
                                    mode.transformations
                                        .retain(|candidate| candidate != &dragged_id);
                                });
                            })),
                    )
                    .into_any_element()
            })
            .collect::<Vec<_>>();

        let available_rows = if self.transformation_picker_open {
            let available = catalog
                .iter()
                .enumerate()
                .filter(|(_, transformation)| !selected.contains(&transformation.id))
                .collect::<Vec<_>>();
            let last = available.len().saturating_sub(1);
            available
                .into_iter()
                .enumerate()
                .map(|(position, (index, transformation))| {
                    let id = transformation.id.clone();
                    let name = transformation.name.clone();
                    let description = transformation.description.clone();
                    div()
                        .id(("available-mode-transformation", index))
                        .min_h(px(40.0))
                        .px_3()
                        .py_2()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .border_t_1()
                        .border_color(tone(LINE))
                        // The last row meets the panel's rounded bottom; clipping is
                        // rectangular, so the row rounds its own corners.
                        .when(position == last, |row| {
                            row.rounded_b(px(PANEL_RADIUS - 1.0))
                        })
                        .hover(|row| row.bg(tone(SURFACE_HOVER)))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(TEXT_SOFT))
                                        .child(name),
                                )
                                .when_some(description, |copy, description| {
                                    copy.child(
                                        div()
                                            .pt_1()
                                            .text_size(px(10.0))
                                            .text_color(rgb(FAINT))
                                            .child(description),
                                    )
                                }),
                        )
                        .child(
                            canvas_button()
                                .h(px(24.0))
                                .px_2()
                                .text_size(px(10.0))
                                .child(icon_label(Glyph::Plus, TEXT_SOFT, "Add")),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.update_mode_settings(selection, cx, |mode| {
                                mode.transformations.push(id.clone());
                            });
                        }))
                        .into_any_element()
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let available_empty = available_rows.is_empty();
        let catalog_empty = catalog.is_empty();
        let add = (!catalog_empty).then(|| {
            let button = if self.transformation_picker_open {
                compact_button(icon_label(Glyph::Check, TEXT_SOFT, "Done"))
                    .h(px(28.0))
                    .mr(px(-7.0))
                    .text_size(px(10.0))
            } else {
                compact_header_plus_button()
            };
            button
                .id("toggle-transformation-picker")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.transformation_picker_open = !this.transformation_picker_open;
                    cx.notify();
                }))
                .into_any_element()
        });

        compact_panel()
            .child(
                compact_panel_header(
                    panel_title(
                        Glyph::Sparkles,
                        TINT_ORANGE,
                        "Text rules",
                        "Your own rules for the text, run in this order.",
                    ),
                    add,
                )
                .when(
                    selected.is_empty() && !self.transformation_picker_open,
                    |header| header.border_b_0(),
                ),
            )
            .children(selected_rows)
            .when(self.transformation_picker_open && !catalog_empty, |panel| {
                panel
                    .when(available_empty, |list| {
                        list.child(
                            div()
                                .border_t_1()
                                .border_color(tone(LINE))
                                .px_3()
                                .py_3()
                                .text_size(px(10.0))
                                .text_color(rgb(MUTED))
                                .child("Every text rule is already added."),
                        )
                    })
                    .children(available_rows)
            })
            .into_any_element()
    }

    fn render_application_picker(
        &self,
        selection: ModeSelection,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.mode_settings(selection).applications.clone();
        let selected_rows = selected.iter().enumerate().map(|(index, name)| {
            let application = self.application_named(name);
            let name = name.clone();
            div()
                .id(("selected-application", index))
                .h(px(30.0))
                .pl_1()
                .pr_1()
                .flex()
                .items_center()
                .gap_1()
                .rounded_sm()
                .bg(tone(SURFACE_SELECTED))
                .border_1()
                .border_color(tone(LINE))
                .child(application_icon(application, Some(name.as_str()), 20.0))
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(rgb(TEXT_SOFT))
                        .child(name.clone()),
                )
                .child(
                    div()
                        .id(("remove-selected-application", index))
                        .size(px(18.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_sm()
                        .text_size(px(14.0))
                        .text_color(rgb(FAINT))
                        .hover(|button| button.bg(tone(SURFACE_HOVER)).text_color(rgb(TEXT_SOFT)))
                        .child("×")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.remove_mode_application(selection, &name, cx);
                        })),
                )
        });
        let query = self
            .application_search
            .entity
            .read(cx)
            .text()
            .trim()
            .to_lowercase();
        let available = if self.application_picker_open {
            self.application_choices(selection, cx)
        } else {
            Vec::new()
        };
        let no_matches = available.is_empty();
        let available_rows =
            available
                .into_iter()
                .cloned()
                .enumerate()
                .map(|(index, application)| {
                    let name = application.name.clone();
                    let location = application
                        .path
                        .parent()
                        .map_or_else(String::new, |path| path.display().to_string());
                    div()
                        .id(("available-application", index))
                        .w_full()
                        .px_2()
                        .py_2()
                        .flex()
                        .items_center()
                        .gap_3()
                        .border_b_1()
                        .border_color(tone(LINE))
                        .when(index == self.application_picker_highlight, |row| {
                            row.bg(tone(SURFACE_SELECTED))
                        })
                        .hover(|row| row.bg(tone(SURFACE_HOVER)))
                        .child(application_icon(Some(&application), Some(&name), 30.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(TEXT_SOFT))
                                        .child(name.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(rgb(FAINT))
                                        .overflow_hidden()
                                        .child(location),
                                ),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.add_mode_application(selection, name.clone(), cx);
                            }),
                        )
                });
        let picker_status = match &self.application_catalog {
            ApplicationCatalogState::Loading => Some("Finding applications on this Mac...".into()),
            ApplicationCatalogState::Loaded(applications) if applications.is_empty() => {
                Some("No applications found.".into())
            }
            ApplicationCatalogState::Loaded(_) if no_matches && !query.is_empty() => {
                Some(format!("No applications match \"{query}\"."))
            }
            _ => None,
        };
        let tray = self.application_picker_open.then(|| {
            div()
                .mt_2()
                .p_2()
                .rounded_sm()
                .border_1()
                .border_color(tone(LINE))
                .bg(tone(SURFACE))
                .child(self.application_search.entity.clone())
                .when_some(picker_status, |tray, status| {
                    tray.child(
                        div()
                            .px_2()
                            .py_3()
                            .text_size(px(11.0))
                            .text_color(rgb(MUTED))
                            .child(status),
                    )
                })
                .child(
                    div()
                        .id("application-picker-results")
                        .max_h(px(300.0))
                        .overflow_y_scroll()
                        .children(available_rows),
                )
                .child(
                    div()
                        .pt_2()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .id("choose-application-bundle")
                                .h(px(28.0))
                                .px_2()
                                .flex()
                                .items_center()
                                .rounded_sm()
                                .text_size(px(11.0))
                                .text_color(rgb(TEXT_SOFT))
                                .hover(|button| button.bg(tone(SURFACE_HOVER)))
                                .child("Choose from Finder...")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.choose_application(selection, cx);
                                })),
                        )
                        .child(
                            div()
                                .id("close-application-picker")
                                .h(px(28.0))
                                .px_2()
                                .flex()
                                .items_center()
                                .rounded_sm()
                                .text_size(px(11.0))
                                .text_color(rgb(MUTED))
                                .hover(|button| button.bg(tone(SURFACE_HOVER)))
                                .child("Done")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_application_picker(cx);
                                    window.blur();
                                    cx.notify();
                                })),
                        ),
                )
        });
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .min_h(px(64.0))
                    .px_3()
                    .py_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(settings_copy(
                        "Applications",
                        "Switch when an app is frontmost",
                    ))
                    .child(
                        div()
                            .max_w(px(300.0))
                            .min_h(px(CONTROL_HEIGHT))
                            .flex_1()
                            .p_1()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_end()
                            .gap_1()
                            .children(selected_rows)
                            .child(
                                compact_plus_button()
                                    .id("open-application-picker")
                                    .size(px(30.0))
                                    .border_1()
                                    .border_color(tone(LINE))
                                    .bg(tone(CANVAS))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.application_picker_highlight = 0;
                                        this.application_picker_open = true;
                                        this.application_picker_error = None;
                                        this.ensure_application_catalog_load();
                                        this.application_search
                                            .entity
                                            .update(cx, |input, cx| input.set_text("", cx));
                                        this.application_search
                                            .entity
                                            .focus_handle(cx)
                                            .focus(window);
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .when_some(self.application_picker_error.clone(), |picker, error| {
                picker.child(
                    div()
                        .text_size(px(10.0))
                        .text_color(rgb(NEGATIVE))
                        .child(error),
                )
            })
            .when_some(tray, |picker, tray| picker.child(tray))
            .into_any_element()
    }

    fn application_named(&self, name: &str) -> Option<&InstalledApplication> {
        self.application_catalog.application_named(name)
    }

    fn application_choice_names(&self, cx: &App) -> Vec<String> {
        self.application_choices(self.selected_mode, cx)
            .into_iter()
            .map(|application| application.name.clone())
            .collect()
    }

    fn application_choices<'a>(
        &'a self,
        selection: ModeSelection,
        cx: &App,
    ) -> Vec<&'a InstalledApplication> {
        let ApplicationCatalogState::Loaded(applications) = &self.application_catalog else {
            return Vec::new();
        };
        let selected = &self.mode_settings(selection).applications;
        let query = self
            .application_search
            .entity
            .read(cx)
            .text()
            .trim()
            .to_lowercase();
        applications
            .iter()
            .filter(|application| {
                !selected.contains(&application.name)
                    && (query.is_empty()
                        || application.name.to_lowercase().contains(&query)
                        || application
                            .bundle_id
                            .as_deref()
                            .is_some_and(|bundle| bundle.to_lowercase().contains(&query)))
            })
            .take(10)
            .collect()
    }

    fn add_mode_application(
        &mut self,
        selection: ModeSelection,
        name: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(conflict) = self
            .mode_editors
            .modes
            .iter()
            .enumerate()
            .find(|(index, row)| {
                selection != ModeSelection::Custom(*index)
                    && row.settings.applications.contains(&name)
            })
            .map(|(_, row)| row.settings.name.clone())
        {
            self.application_picker_error = Some(format!(
                "{name} already activates {conflict}. Remove it there before reassigning it."
            ));
            cx.notify();
            return;
        }
        if !self.mode_settings(selection).applications.contains(&name)
            && self.update_mode_settings(selection, cx, |mode| {
                mode.applications.push(name);
                mode.applications.sort_by_key(|name| name.to_lowercase());
            })
        {
            self.application_picker_highlight = 0;
            self.application_search
                .entity
                .update(cx, |input, cx| input.set_text("", cx));
            self.application_picker_error = None;
        }
    }

    fn remove_mode_application(
        &mut self,
        selection: ModeSelection,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        self.update_mode_settings(selection, cx, |mode| {
            mode.applications.retain(|application| application != name);
        });
    }

    fn choose_application(&mut self, selection: ModeSelection, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Add Application".into()),
        });
        cx.spawn(async move |window, cx| {
            let path = match receiver
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result.map_err(|error| error.to_string()))
            {
                Ok(paths) => paths.and_then(|paths| paths.into_iter().next()),
                Err(error) => {
                    let _ = window.update(cx, |window, cx| {
                        window.application_picker_error = Some(error);
                        cx.notify();
                    });
                    return;
                }
            };
            let Some(path) = path else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { crate::application_catalog::metadata(&path) })
                .await;
            let _ = window.update(cx, |window, cx| match result {
                Ok(application) => {
                    let name = application.name.clone();
                    match &mut window.application_catalog {
                        ApplicationCatalogState::Loading => {
                            window.application_catalog =
                                ApplicationCatalogState::Loaded(vec![application]);
                        }
                        ApplicationCatalogState::Loaded(applications) => {
                            crate::application_catalog::insert(applications, application);
                        }
                    }
                    window.application_picker_error = None;
                    window.add_mode_application(selection, name, cx);
                }
                Err(error) => {
                    window.application_picker_error = Some(error.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn selected_mode_inputs_mut(&mut self) -> &mut ModeInputs {
        self.mode_inputs_mut(self.selected_mode)
    }

    fn select_mode(
        &mut self,
        selection: ModeSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_mode = selection;
        self.close_application_picker(cx);
        self.application_picker_error = None;
        self.transformation_picker_open = false;
        self.mode_delete_armed = false;
        self.mode_context_menu = None;
        window.blur();
        cx.notify();
    }

    fn close_application_picker(&mut self, cx: &mut Context<Self>) {
        self.application_picker_open = false;
        self.application_picker_highlight = 0;
        self.application_search
            .entity
            .update(cx, |input, cx| input.set_text("", cx));
    }

    fn mode_inputs_mut(&mut self, selection: ModeSelection) -> &mut ModeInputs {
        &mut self.mode_editor_mut(selection).inputs
    }

    fn mode_inputs_for(&self, selection: ModeSelection) -> &ModeInputs {
        &self.mode_editor_for(selection).inputs
    }

    fn mode_settings(&self, selection: ModeSelection) -> &DictationMode {
        &self.mode_editor_for(selection).settings
    }

    fn mode_editor_for(&self, selection: ModeSelection) -> &ModeEditor {
        match selection {
            ModeSelection::Default => &self.mode_editors.default_mode,
            ModeSelection::Custom(index) => &self.mode_editors.modes[index],
        }
    }

    fn mode_editor_mut(&mut self, selection: ModeSelection) -> &mut ModeEditor {
        match selection {
            ModeSelection::Default => &mut self.mode_editors.default_mode,
            ModeSelection::Custom(index) => &mut self.mode_editors.modes[index],
        }
    }

    fn meeting_notes_input(cx: &mut Context<Self>) -> ProcessingInput {
        let entity = cx.new(|cx| {
            TextInput::multiline(
                cx,
                "Jot down decisions, follow-ups, anything you want to remember…",
                "",
            )
        });
        let changed = cx.subscribe(&entity, |this, _, _: &TextChanged, cx| {
            let Some(id) = this.meeting_notes_id.clone() else {
                return;
            };
            let text = this.meeting_notes.entity.read(cx).text().to_string();
            match meeting::write_notes(&id, &text) {
                Ok(()) => this.meeting_notes_unsaved = false,
                Err(error) => {
                    tracing::warn!(%error, meeting = id, "could not save meeting notes");
                    // Once, not at every letter. The next letter tries again.
                    if !std::mem::replace(&mut this.meeting_notes_unsaved, true) {
                        crate::notice::show_important(
                            Glyph::Text,
                            "Your meeting notes aren't saved",
                            "Copy them somewhere safe, then free up space on your Mac",
                        );
                    }
                }
            }
        });
        ProcessingInput {
            entity,
            _subscriptions: vec![changed],
        }
    }

    /// Point the notes editor at the selected meeting.
    fn sync_meeting_notes(&mut self, cx: &mut Context<Self>) {
        if self.meeting_notes_id == self.selected_meeting {
            return;
        }
        self.meeting_notes_id = None;
        let text = self
            .selected_meeting
            .as_deref()
            .map(meeting::read_notes)
            .unwrap_or_default();
        self.meeting_notes
            .entity
            .update(cx, |input, cx| input.set_text(text, cx));
        self.meeting_notes_id = self.selected_meeting.clone();
    }

    fn set_meeting_detection(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.update_settings(cx, |settings| settings.notetaker.detect_meetings = enabled) {
            self.meeting_detect_toggle.set_enabled(enabled);
        }
    }

    fn set_meeting_auto_start(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.update_settings(cx, |settings| {
            settings.notetaker.start_automatically = enabled
        }) {
            self.meeting_auto_toggle.set_enabled(enabled);
        }
    }

    fn set_meeting_calendar(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if enabled && crate::calendar::access() == crate::calendar::CalendarAccess::NotAsked {
            crate::calendar::request_access(|_| {});
        }
        if self.update_settings(cx, |settings| settings.notetaker.use_calendar = enabled) {
            self.meeting_calendar_toggle.set_enabled(enabled);
        }
    }

    fn download_speaker_model(&mut self) {
        if self.speaker_download.is_some() || crate::speakers::is_installed() {
            return;
        }
        let bytes = Arc::new(AtomicU64::new(0));
        let progress = bytes.clone();
        let (sender, receiver) = sync_channel(1);
        thread::spawn(move || {
            let result = crate::speakers::download(&progress).map_err(|error| error.to_string());
            let _ = sender.send(result);
        });
        self.speaker_download_error = None;
        self.speaker_download = Some((bytes, receiver));
    }

    fn poll_speaker_download(&mut self) -> bool {
        let Some((_, done)) = &self.speaker_download else {
            return false;
        };
        match done.try_recv() {
            Ok(result) => {
                self.speaker_download = None;
                self.speaker_download_error = result.err();
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.speaker_download = None;
                true
            }
        }
    }

    fn edit_speaker(&mut self, speaker: u32, current: Option<String>, cx: &mut Context<Self>) {
        self.meeting_speaker_editing = Some(speaker);
        self.meeting_speaker_input.entity.update(cx, |input, cx| {
            input.set_text(current.unwrap_or_default(), cx)
        });
        cx.notify();
    }

    fn save_speaker_name(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        let (Some(id), Some(speaker)) =
            (self.selected_meeting.clone(), self.meeting_speaker_editing)
        else {
            return;
        };
        let name = name.unwrap_or_else(|| {
            self.meeting_speaker_input
                .entity
                .read(cx)
                .text()
                .trim()
                .to_string()
        });
        let saved = meeting::root()
            .and_then(|root| crate::speakers::name_speaker(&root.join(&id), speaker, &name));
        if let Err(error) = saved {
            tracing::warn!(%error, meeting = id, "could not name meeting speaker");
        }
        self.meeting_speaker_editing = None;
        self.reload_meetings();
        self.meeting_transcript_id = None;
        self.load_selected_meeting();
        cx.notify();
    }

    fn delete_meeting(&mut self, id: String, cx: &mut Context<Self>) {
        self.meeting_delete_armed = None;
        match meeting::trash(&id) {
            Ok(()) => {
                if self.selected_meeting.as_deref() == Some(id.as_str()) {
                    self.detail_open = false;
                    self.selected_meeting = None;
                    self.meeting_notes_id = None;
                }
                self.reload_meetings();
                if self.selected_meeting.is_none() {
                    self.selected_meeting = self.meetings.first().map(|meeting| meeting.id.clone());
                }
                self.load_selected_meeting();
            }
            Err(error) => self.meeting_runtime_error = Some(error.to_string()),
        }
        cx.notify();
    }

    fn set_meeting_retention(&mut self, retention: MeetingAudioRetention, cx: &mut Context<Self>) {
        if self.update_settings(cx, |settings| {
            settings.notetaker.audio_retention = retention
        }) && let Err(error) = meeting::prune_audio(retention)
        {
            tracing::warn!(%error, "could not apply meeting audio retention");
        }
    }

    fn start_meeting_notes(&mut self, cx: &mut Context<Self>) {
        self.meeting_refresh_started_ms = Some(now_ms());
        if let Err(error) = self.meeting_requests.try_send(MeetingRequest::Start) {
            self.meeting_refresh_started_ms = None;
            log_meeting_request_error(error);
        }
        cx.notify();
    }

    fn meeting_search_input(cx: &mut Context<Self>) -> ProcessingInput {
        let entity = cx.new(|cx| TextInput::picker(cx, "Search notes", ""));
        let changed = cx.subscribe(&entity, |_, _, _: &TextChanged, cx| cx.notify());
        ProcessingInput {
            entity,
            _subscriptions: vec![changed],
        }
    }

    fn meeting_ask_input(cx: &mut Context<Self>) -> ProcessingInput {
        let entity = cx.new(|cx| TextInput::new(cx, "Ask about this meeting", ""));
        let submitted = cx.subscribe(&entity, |this, _, _: &TextSubmitted, cx| {
            this.ask_about_meeting(cx);
        });
        ProcessingInput {
            entity,
            _subscriptions: vec![submitted],
        }
    }

    /// The selected meeting's transcript as "Name: words" lines, the form the model reads.
    fn meeting_transcript_text(&self) -> Option<String> {
        let MeetingTranscript::Loaded(lines) = &self.meeting_transcript else {
            return None;
        };
        let text: String = lines
            .iter()
            .map(|line| format!("{}: {}\n", line.name, line.text))
            .collect();
        (!text.trim().is_empty()).then_some(text)
    }

    /// The saved summary of a meeting, read from disk the first time.
    fn meeting_summary_for(&mut self, id: &str) -> Option<MeetingSummary> {
        self.meeting_summaries
            .entry(id.to_string())
            .or_insert_with(|| crate::meeting_summary::load(id))
            .clone()
    }

    fn summarize_meeting(&mut self, cx: &mut Context<Self>) {
        if self.meeting_summary_job.is_some() {
            return;
        }
        let Some(id) = self.selected_meeting.clone() else {
            return;
        };
        let Some(transcript) = self.meeting_transcript_text() else {
            self.meeting_summary_error =
                Some((id, "This meeting has no transcript to summarize.".into()));
            cx.notify();
            return;
        };
        self.start_meeting_summary(id, transcript);
        cx.notify();
    }

    /// Writes the summary of a meeting that just finished, when the AI model is on and
    /// the meeting has something to summarize.
    fn auto_summarize(&mut self, id: String) {
        self.summarize_finished(id, false);
    }

    /// Writes the summary of finished notes. `replace` writes it again over an old one,
    /// after Transcribe again: a summary of the old transcript would keep its mistakes.
    fn summarize_finished(&mut self, id: String, replace: bool) {
        if self.preview
            || self.meeting_summary_job.is_some()
            || !crate::polish::ready()
            || (!replace && self.meeting_summary_for(&id).is_some())
        {
            return;
        }
        let Some(transcript) = meeting::show(&id)
            .ok()
            .map(|markdown| transcript_from_markdown(&markdown))
            .filter(|text| text.split_whitespace().count() >= 30)
        else {
            return;
        };
        tracing::info!(meeting = id, "writing the summary of finished notes");
        self.start_meeting_summary(id, transcript);
    }

    fn start_meeting_summary(&mut self, id: String, transcript: String) {
        self.meeting_summary_error = None;
        let (sender, receiver) = sync_channel(1);
        let job_id = id.clone();
        thread::spawn(move || {
            let result = crate::meeting_summary::summarize(&transcript).and_then(|summary| {
                crate::meeting_summary::save(&job_id, &summary)
                    .map(|()| summary)
                    .map_err(|error| format!("Could not save the summary: {error}"))
            });
            let _ = sender.send(result);
        });
        self.meeting_summary_job = Some((id, receiver));
    }

    fn ask_about_meeting(&mut self, cx: &mut Context<Self>) {
        let question = self.meeting_ask.entity.read(cx).text().trim().to_string();
        if question.is_empty() || self.meeting_ask_job.is_some() {
            return;
        }
        let Some(id) = self.selected_meeting.clone() else {
            return;
        };
        let Some(transcript) = self.meeting_transcript_text() else {
            return;
        };
        if self.meeting_chat_id.as_deref() != Some(id.as_str()) {
            self.meeting_chat.clear();
            self.meeting_chat_id = Some(id);
        }
        self.meeting_chat.push(MeetingQuestion {
            question: question.clone(),
            answer: None,
        });
        self.meeting_ask
            .entity
            .update(cx, |input, cx| input.set_text("", cx));
        let (sender, receiver) = sync_channel(1);
        thread::spawn(move || {
            let _ = sender.send(crate::meeting_summary::ask(&question, &transcript));
        });
        self.meeting_ask_job = Some(receiver);
        self.meeting_tab = MeetingTab::Summary;
        // The question goes under the summary: bring it into view.
        self.meeting_summary_scroll.scroll_to_bottom();
        cx.notify();
    }

    /// Picks up finished summaries and answers. True when something changed.
    fn transcribe_meeting_again(&mut self, id: String, cx: &mut Context<Self>) {
        if self.preview || self.meeting_transcription_job.is_some() {
            return;
        }
        let (sender, receiver) = sync_channel(1);
        let worker_id = id.clone();
        thread::spawn(move || {
            let result =
                meeting::transcribe_again(&worker_id).map_err(|error| format!("{error:#}"));
            let _ = sender.send(result);
        });
        if let Some(meeting) = self.meetings.iter_mut().find(|meeting| meeting.id == id) {
            meeting.status = MeetingStatus::Transcribing;
            meeting.error = None;
        }
        self.meeting_transcription_job = Some((id, receiver));
        cx.notify();
    }

    fn poll_meeting_transcription(&mut self) -> bool {
        let Some((id, receiver)) = &self.meeting_transcription_job else {
            return false;
        };
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("Transcribing stopped unexpectedly.".to_string())
            }
        };
        let id = id.clone();
        self.meeting_transcription_job = None;
        self.reload_meetings();
        match result {
            Ok(()) => self.summarize_finished(id.clone(), true),
            Err(error) => {
                tracing::warn!(%error, meeting = id, "could not transcribe a meeting again");
                self.meeting_runtime_error = Some(error);
            }
        }
        if self.selected_meeting.as_deref() == Some(id.as_str()) {
            self.load_selected_meeting();
        }
        true
    }

    fn poll_meeting_ai(&mut self) -> bool {
        let mut changed = false;
        if let Some((id, receiver)) = &self.meeting_summary_job {
            let result = match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Some(Err("The summary stopped unexpectedly.".to_string()))
                }
            };
            if let Some(result) = result {
                let id = id.clone();
                self.meeting_summary_job = None;
                changed = true;
                match result {
                    Ok(summary) => {
                        let untitled = self.meetings.iter().any(|meeting| {
                            meeting.id == id && meeting::has_default_title(&meeting.title)
                        });
                        if untitled && !summary.title.trim().is_empty() {
                            if let Err(error) = meeting::rename(&id, &summary.title) {
                                tracing::warn!(%error, meeting = id, "could not rename meeting");
                            }
                            self.reload_meetings();
                        }
                        self.meeting_summaries.insert(id, Some(summary));
                    }
                    Err(error) => self.meeting_summary_error = Some((id, error)),
                }
            }
        }
        if let Some(receiver) = &self.meeting_ask_job {
            let result = match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Some(Err("The answer stopped unexpectedly.".to_string()))
                }
            };
            if let Some(result) = result {
                self.meeting_ask_job = None;
                if let Some(last) = self.meeting_chat.last_mut() {
                    last.answer = Some(result);
                }
                self.meeting_summary_scroll.scroll_to_bottom();
                changed = true;
            }
        }
        changed
    }

    /// Writes the meeting (summary, to-dos, your notes, transcript) as Markdown into
    /// Downloads and shows it in Finder.
    fn export_meeting(&mut self, id: String, cx: &mut Context<Self>) {
        let result = (|| -> std::result::Result<String, String> {
            let meeting = self
                .meetings
                .iter()
                .find(|meeting| meeting.id == id)
                .ok_or("The meeting is gone.")?
                .clone();
            let transcript = meeting::show(&id).map_err(|error| error.to_string())?;
            let summary = self.meeting_summary_for(&id);
            let notes = meeting::read_notes(&id);
            let markdown = meeting_markdown(&meeting, summary.as_ref(), &notes, &transcript);
            let downloads = std::env::var_os("HOME")
                .map(|home| std::path::PathBuf::from(home).join("Downloads"))
                .ok_or("Could not find your Downloads folder.")?;
            let name = export_file_name(&meeting.title, meeting.created_at_ms);
            let mut path = downloads.join(format!("{name}.md"));
            let mut copy = 2;
            while path.exists() {
                path = downloads.join(format!("{name} {copy}.md"));
                copy += 1;
            }
            std::fs::write(&path, markdown).map_err(|error| error.to_string())?;
            let _ = ProcessCommand::new("/usr/bin/open")
                .arg("-R")
                .arg(&path)
                .spawn();
            Ok(path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default())
        })();
        if let Err(error) = &result {
            tracing::warn!(%error, meeting = id, "could not export meeting");
        }
        self.meeting_exported = Some((id, result));
        cx.notify();
    }

    /// True when the meeting matches every word of the search.
    fn meeting_matches_search(&mut self, meeting: &MeetingManifest, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        let summary = self.meeting_summary_for(&meeting.id);
        let text = self
            .meeting_search_text
            .entry(meeting.id.clone())
            .or_insert_with(|| {
                meeting::show(&meeting.id)
                    .unwrap_or_default()
                    .to_lowercase()
            });
        let mut haystack = format!(
            "{} {} {}",
            meeting.title.to_lowercase(),
            meeting
                .details
                .as_ref()
                .and_then(|details| details.platform.as_deref())
                .unwrap_or("")
                .to_lowercase(),
            text
        );
        if let Some(summary) = summary {
            for line in summary.points.iter().chain(&summary.todos) {
                haystack.push(' ');
                haystack.push_str(&line.to_lowercase());
            }
        }
        query
            .split_whitespace()
            .all(|word| haystack.contains(&word.to_lowercase()))
    }

    /// Today's remaining calendar events, read again at most once a minute.
    fn todays_events(&mut self) -> Vec<crate::calendar::CalendarEvent> {
        if !self.settings.notetaker.use_calendar || self.preview {
            return Vec::new();
        }
        let now = now_ms();
        if now.saturating_sub(self.meeting_today.0) > 60_000 {
            self.meeting_today = (now, crate::calendar::rest_of_today(now));
        }
        self.meeting_today
            .1
            .iter()
            .filter(|event| event.ends_at_ms > now)
            .cloned()
            .collect()
    }

    fn render_meetings(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.screen_capture_allowed.is_none() && !self.preview {
            self.screen_capture_allowed = Some(screen_capture_allowed());
        }
        self.sync_meeting_notes(cx);
        let active_status = meeting::active(&self.meetings).map(|meeting| meeting.status);
        let action = match active_status {
            _ if self.meeting_stop_pending => busy_chip("Saving notes…"),
            Some(MeetingStatus::Transcribing) => busy_chip("Saving notes…"),
            Some(MeetingStatus::Starting) => busy_chip("Starting…"),
            Some(MeetingStatus::Recording) => {
                header_button(icon_label(Glyph::Stop, NEGATIVE, "Stop notes"))
                    .id("stop-meeting")
                    .border_color(rgb(DANGER_BORDER))
                    .bg(rgb(DANGER_SURFACE))
                    .text_color(rgb(NEGATIVE))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.meeting_stop_pending = true;
                        if let Err(error) = this.meeting_requests.try_send(MeetingRequest::Stop) {
                            this.meeting_stop_pending = false;
                            log_meeting_request_error(error);
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            }
            _ if self.meeting_refresh_started_ms.is_some() => busy_chip("Starting…"),
            _ => header_button(icon_label(Glyph::Notes, ON_ACCENT, "Take notes"))
                .id("start-meeting")
                .border_color(rgb(ACCENT))
                .bg(rgb(ACCENT))
                .text_color(rgb(0xffffff))
                .hover(|button| button.bg(rgb(0x2b95ff)).text_color(rgb(0xffffff)))
                .on_click(cx.listener(|this, _, _, cx| this.start_meeting_notes(cx)))
                .into_any_element(),
        };
        if self.shows_detail(Pane::Meetings) {
            let detail = self.render_meeting_detail(cx);
            return self.detail_page("Notetaker", Some(action), detail, cx);
        }

        let query = self
            .meeting_search
            .entity
            .read(cx)
            .text()
            .trim()
            .to_string();
        let mut shown: Vec<MeetingManifest> = Vec::new();
        for meeting in self.meetings.clone() {
            if self.meeting_matches_search(&meeting, &query) {
                shown.push(meeting);
            }
        }
        // Row: padding, icon, text, arrow, and the gaps between them.
        let text_width = page_width(window) - 2.0 - 36.0 - 16.0 - 14.0 - 28.0;
        let mut sections: Vec<AnyElement> = Vec::new();
        let mut rows: Vec<AnyElement> = Vec::new();
        for (index, meeting) in shown.iter().enumerate() {
            let day = history_day_label(meeting.created_at_ms);
            let first = rows.is_empty();
            let last = shown
                .get(index + 1)
                .is_none_or(|next| history_day_label(next.created_at_ms) != day);
            let id = meeting.id.clone();
            let live = meeting.status.is_active();
            let icon = match meeting.status {
                MeetingStatus::Starting | MeetingStatus::Recording => Glyph::Mic,
                MeetingStatus::Transcribing => Glyph::Clock,
                _ => Glyph::Notes,
            };
            let mut meta = format!(
                "{} · {}",
                clock_time(meeting.created_at_ms),
                meeting_length_label(meeting_duration(meeting))
            );
            if let Some(platform) = meeting
                .details
                .as_ref()
                .and_then(|details| details.platform.as_deref())
            {
                meta.push_str(" · ");
                meta.push_str(platform);
            }
            if matches!(
                meeting.status,
                MeetingStatus::Failed | MeetingStatus::Interrupted
            ) {
                // Say why instead of a 0 s length nobody can act on.
                meta = format!(
                    "{} · {}",
                    clock_time(meeting.created_at_ms),
                    meeting_failure_label(meeting)
                );
            } else if meeting.status != MeetingStatus::Complete {
                meta.push_str(" · ");
                meta.push_str(meeting_status(meeting.status));
            }
            let group: SharedString = format!("meeting-row-{index}").into();
            let row_copied = self.meeting_row_copied.as_deref() == Some(id.as_str());
            let copy_id = id.clone();
            let delete_id = id.clone();
            let hover = (!live).then(|| {
                hover_bar(group.clone(), row_copied)
                    .child(
                        hover_icon(
                            ("meeting-row-copy", index),
                            if row_copied {
                                Glyph::Check
                            } else {
                                Glyph::Copy
                            },
                            if row_copied { POSITIVE } else { TEXT_SOFT },
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            let copied = meeting::show(&copy_id).and_then(|markdown| {
                                arboard::Clipboard::new()
                                    .and_then(|mut clipboard| clipboard.set_text(markdown))
                                    .map_err(Into::into)
                            });
                            match copied {
                                Ok(()) => this.meeting_row_copied = Some(copy_id.clone()),
                                Err(error) => tracing::warn!(%error, "could not copy meeting"),
                            }
                            cx.notify();
                        })),
                    )
                    .child(
                        hover_icon(("meeting-row-delete", index), Glyph::Trash, TEXT_SOFT)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                // Asks first: the detail shows "Move to Trash".
                                this.selected_meeting = Some(delete_id.clone());
                                this.meeting_delete_armed = Some(delete_id.clone());
                                this.detail_open = true;
                                this.load_selected_meeting();
                                cx.notify();
                            })),
                    )
            });
            rows.push(
                page_row(first, last)
                    .id(("meeting", index))
                    .relative()
                    .group(group)
                    .child(glyph(icon, 16.0, if live { NEGATIVE } else { MUTED }))
                    .child(
                        div()
                            .w(px(text_width))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                one_line(meeting.title.clone(), text_width)
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(TEXT)),
                            )
                            .child(
                                one_line(meta, text_width)
                                    .text_size(px(12.0))
                                    .text_color(rgb(if live { NEGATIVE } else { MUTED })),
                            ),
                    )
                    .child(glyph(Glyph::ChevronRight, 14.0, FAINT))
                    .children(hover)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_meeting = Some(id.clone());
                        this.detail_open = true;
                        this.meeting_tab = if this.meeting_summary_for(&id).is_some() {
                            MeetingTab::Summary
                        } else {
                            MeetingTab::Transcript
                        };
                        this.meeting_exported = None;
                        this.load_selected_meeting();
                        cx.notify();
                    }))
                    .into_any_element(),
            );
            if last {
                sections.push(small_caps_label(day));
                sections.push(
                    plain_list()
                        .children(std::mem::take(&mut rows))
                        .into_any_element(),
                );
            }
        }

        let detect_position = self.meeting_detect_toggle.render_position(window);
        let calendar_position = self.meeting_calendar_toggle.render_position(window);
        let auto_position = self.meeting_auto_toggle.render_position(window);
        let calendar_denied = self.settings.notetaker.use_calendar
            && crate::calendar::access() == crate::calendar::CalendarAccess::Denied;
        let speaker_control = if crate::speakers::is_installed() {
            icon_chip(glyph(Glyph::Sparkles, 12.0, 0x30d158), "Ready").into_any_element()
        } else if let Some((bytes, _)) = &self.speaker_download {
            let percent = bytes.load(std::sync::atomic::Ordering::Relaxed) as f64
                / crate::speakers::MODEL_BYTES as f64
                * 100.0;
            chip(format!("{percent:.0}%")).into_any_element()
        } else {
            compact_button(icon_label(Glyph::Download, TEXT_SOFT, "Download 28 MB"))
                .id("speaker-model-download")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.download_speaker_model();
                    cx.notify();
                }))
                .into_any_element()
        };
        let retention = self.settings.notetaker.audio_retention;
        let retention_control = div()
            .relative()
            .child(
                chip(retention.label())
                    .child(glyph(Glyph::ChevronDown, 12.0, MUTED))
                    .id("meeting-retention")
                    .cursor_pointer()
                    .hover(|chip| chip.bg(rgb(0x34343a)))
                    .on_click(cx.listener(|this, event, _, cx| {
                        if !this.click_closed_menu(MenuKey::MeetingRetention, event) {
                            this.meeting_retention_open = !this.meeting_retention_open;
                        }
                        cx.notify();
                    })),
            )
            .when(self.meeting_retention_open, |control| {
                control.child(deferred(
                    div()
                        .id("meeting-retention-menu")
                        .absolute()
                        .top(px(30.0))
                        .right_0()
                        .w(px(150.0))
                        .p_1()
                        .rounded(px(12.0))
                        .border_1()
                        .border_color(rgba(0xffffff1f))
                        .bg(rgb(POPOVER))
                        .shadow_lg()
                        .occlude()
                        .on_mouse_down_out(cx.listener(|this, event, _, cx| {
                            this.note_menu_dismissed(MenuKey::MeetingRetention, event);
                            this.meeting_retention_open = false;
                            cx.notify();
                        }))
                        .children(MeetingAudioRetention::ALL.into_iter().enumerate().map(
                            |(index, choice)| {
                                compact_button(choice.label())
                                    .id(("meeting-retention-choice", index))
                                    .w_full()
                                    .when(choice == retention, |item| {
                                        item.bg(tone(SURFACE_SELECTED))
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.meeting_retention_open = false;
                                        this.set_meeting_retention(choice, cx);
                                        cx.notify();
                                    }))
                            },
                        )),
                ))
            });
        let option_row = |title: &'static str, detail: &'static str| {
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(rgb(MUTED))
                        .child(detail),
                )
        };
        let options_width = page_width(window) - 2.0;
        let options = compact_panel()
            .flex_none()
            .child(
                div()
                    .id("meeting-detect-setting")
                    .w(px(options_width))
                    .px_4()
                    .py(px(10.0))
                    .flex()
                    .items_center()
                    .gap_3()
                    .border_b_1()
                    .border_color(tone(LINE))
                    .child(option_row(
                        "Detect meetings",
                        "Ask to take notes when a call starts",
                    ))
                    .child(toggle(detect_position))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let enabled = !this.settings.notetaker.detect_meetings;
                        this.set_meeting_detection(enabled, cx);
                    })),
            )
            .child(
                div()
                    .id("meeting-auto-setting")
                    .w(px(options_width))
                    .px_4()
                    .py(px(10.0))
                    .flex()
                    .items_center()
                    .gap_3()
                    .border_b_1()
                    .border_color(tone(LINE))
                    .when(!self.settings.notetaker.detect_meetings, |row| {
                        row.opacity(0.45)
                    })
                    .child(option_row(
                        "Start notes on their own",
                        "Meet, Zoom and Teams calls start without asking. Others still ask.",
                    ))
                    .child(toggle(auto_position))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let enabled = !this.settings.notetaker.start_automatically;
                        this.set_meeting_auto_start(enabled, cx);
                    })),
            )
            .child(
                div()
                    .w(px(options_width))
                    .px_4()
                    .py(px(10.0))
                    .flex()
                    .items_center()
                    .gap_3()
                    .border_b_1()
                    .border_color(tone(LINE))
                    .child(option_row(
                        "Keep audio",
                        "Transcripts and notes are always kept",
                    ))
                    .child(retention_control),
            )
            .child(
                div()
                    .id("meeting-calendar-setting")
                    .w(px(options_width))
                    .px_4()
                    .py(px(10.0))
                    .flex()
                    .items_center()
                    .gap_3()
                    .border_b_1()
                    .border_color(tone(LINE))
                    .child(option_row(
                        "Use Calendar",
                        if calendar_denied {
                            "Allow Hello in Privacy & Security › Calendars"
                        } else {
                            "Titles and attendees from your events"
                        },
                    ))
                    .child(toggle(calendar_position))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let enabled = !this.settings.notetaker.use_calendar;
                        this.set_meeting_calendar(enabled, cx);
                    })),
            )
            .child(
                div()
                    .w(px(options_width))
                    .px_4()
                    .py(px(10.0))
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(option_row(
                        "Tell speakers apart",
                        if self.speaker_download_error.is_some() {
                            "Download failed. Try again."
                        } else {
                            "Open-source voice model, runs on this Mac"
                        },
                    ))
                    .child(speaker_control),
            );
        let list = div()
            .w_full()
            .when(
                self.meetings.is_empty() && self.meetings_error.is_none(),
                |list| {
                    list.child(
                        plain_list()
                            .p_8()
                            .items_center()
                            .gap_2()
                            .child(glyph_badge(Glyph::Text, 36.0, TINT_INDIGO))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("No meeting notes yet"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .line_height(px(16.0))
                                    .text_color(rgb(MUTED))
                                    .child(
                                        "Press Take notes when a call starts. Under Options, \
                                     Hello can offer to take notes by itself.",
                                    ),
                            ),
                    )
                },
            )
            .when(
                shown.is_empty() && !self.meetings.is_empty() && !query.is_empty(),
                |list| list.child(empty_card("No notes match your search.")),
            )
            .when_some(self.meetings_error.clone(), |list, error| {
                list.child(
                    compact_panel()
                        .child(error_message("Meeting notes could not be loaded.", error)),
                )
            })
            .children(sections);

        let events = self.todays_events();
        let starting = self.meeting_refresh_started_ms.is_some() || active_status.is_some();
        let today_card = (!events.is_empty()).then(|| {
            compact_panel()
                .flex_none()
                .px_3()
                .py(px(10.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(small_caps("Today".into()))
                .children(
                    events
                        .into_iter()
                        .take(3)
                        .enumerate()
                        .map(|(index, event)| {
                            let now = now_ms();
                            let soon = event.starts_at_ms <= now + 10 * 60 * 1_000;
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(px(1.0))
                                        .child(
                                            div()
                                                .w_full()
                                                .overflow_x_hidden()
                                                .truncate()
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(event.title.clone()),
                                        )
                                        .child(
                                            div().text_size(px(10.5)).text_color(rgb(MUTED)).child(
                                                format!(
                                                    "{} – {}",
                                                    clock_time(event.starts_at_ms),
                                                    clock_time(event.ends_at_ms)
                                                ),
                                            ),
                                        ),
                                )
                                .when(soon && !starting, |row| {
                                    row.child(
                                        compact_button(icon_label(
                                            Glyph::Notes,
                                            TEXT_SOFT,
                                            "Take notes",
                                        ))
                                        .id(("meeting-today-start", index))
                                        .flex_none()
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.start_meeting_notes(cx)
                                            }),
                                        ),
                                    )
                                })
                        }),
                )
        });
        let search_box = self.meeting_search.entity.clone();

        let permission_banner = (self.screen_capture_allowed == Some(false)).then(|| {
            compact_panel()
                .flex_none()
                .px_4()
                .py_3()
                .flex()
                .items_center()
                .gap_3()
                .bg(tinted(TINT_ORANGE, 0.08))
                .border_color(tinted(TINT_ORANGE, 0.3))
                .child(glyph_badge(Glyph::Speed, 30.0, TINT_ORANGE))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Allow Hello to hear your calls"),
                        )
                        .child(div().text_size(px(11.0)).text_color(rgb(MUTED)).child(
                            "Click Allow, turn on Hello in the list that opens, and let \
                                     macOS reopen Hello. Hello then hears the other people in \
                                     a call.",
                        )),
                )
                .child(
                    glyph_button(Glyph::Shield, "Allow")
                        .id("meeting-permission")
                        .flex_none()
                        .on_click(cx.listener(|this, _, _, cx| {
                            request_screen_capture_access();
                            this.screen_capture_allowed = None;
                            cx.notify();
                        })),
                )
        });

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(pane_header_with_subtitle(
                "Notetaker",
                "Meeting notes, transcribed privately on this Mac.",
                Some(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            glyph_button(Glyph::Sliders, "Options")
                                .id("meeting-options")
                                .when(self.meeting_options_open, |button| {
                                    button.bg(tone(SURFACE_SELECTED))
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.meeting_options_open = !this.meeting_options_open;
                                    this.meeting_retention_open = false;
                                    cx.notify();
                                })),
                        )
                        .child(action)
                        .into_any_element(),
                ),
            ))
            .child(page_list(
                "meetings-list",
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .when_some(permission_banner, |column, banner| column.child(banner))
                    .when_some(self.meeting_runtime_error.clone(), |column, error| {
                        column.child(
                            compact_panel()
                                .flex_none()
                                .px_4()
                                .py_3()
                                .text_size(px(11.5))
                                .text_color(rgb(NEGATIVE))
                                .child(error),
                        )
                    })
                    .when(self.meeting_options_open, |column| column.child(options))
                    .when(!self.meetings.is_empty(), |column| column.child(search_box))
                    .when_some(today_card, |column, card| column.child(card))
                    .child(list),
            ))
            .into_any_element()
    }

    fn render_meeting_detail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(meeting) = self
            .selected_meeting
            .as_deref()
            .and_then(|id| self.meetings.iter().find(|meeting| meeting.id == id))
            .cloned()
        else {
            return detail_placeholder(if self.meetings.is_empty() {
                "Your meeting notes will appear here."
            } else {
                "Select a meeting note."
            });
        };
        let id = meeting.id.clone();
        let recording = meeting.status == MeetingStatus::Recording && !self.meeting_stop_pending;
        let finalizing = meeting.status == MeetingStatus::Transcribing
            || (meeting.status == MeetingStatus::Recording && self.meeting_stop_pending);
        let reveal_id = id.clone();
        let copy_id = id.clone();
        let copy = glyph_button(
            if self.meeting_copied {
                Glyph::Check
            } else {
                Glyph::Copy
            },
            if self.meeting_copied {
                "Copied"
            } else {
                "Copy"
            },
        )
        .id("copy-meeting-transcript")
        .on_click(cx.listener(move |this, _, _, cx| {
            let copied = meeting::show(&copy_id).and_then(|markdown| {
                arboard::Clipboard::new()
                    .and_then(|mut clipboard| clipboard.set_text(markdown))
                    .map_err(Into::into)
            });
            match copied {
                Ok(()) => this.meeting_copied = true,
                Err(error) => tracing::warn!(%error, "could not copy meeting transcript"),
            }
            cx.notify();
        }));
        let export_id = id.clone();
        let exported = self
            .meeting_exported
            .as_ref()
            .filter(|(exported, _)| *exported == id)
            .map(|(_, result)| result.is_ok());
        let ask_ready = meeting.status == MeetingStatus::Complete
            && matches!(&self.meeting_transcript, MeetingTranscript::Loaded(lines) if !lines.is_empty());
        let asking = self.meeting_ask_job.is_some();
        let ask_bar = div()
            .flex_none()
            .py_3()
            .border_t_1()
            .border_color(tone(LINE))
            .flex()
            .items_center()
            .gap_2()
            .child(glyph(Glyph::Sparkles, 14.0, FAINT))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.meeting_ask.entity.clone()),
            )
            .child(if asking {
                busy_chip("Thinking…")
            } else {
                glyph_button(Glyph::Send, "Ask")
                    .id("meeting-ask")
                    .flex_none()
                    .on_click(cx.listener(|this, _, _, cx| this.ask_about_meeting(cx)))
                    .into_any_element()
            });
        let armed = self.meeting_delete_armed.as_deref() == Some(id.as_str());
        let delete_id = id.clone();
        let arm_id = id.clone();
        let delete = if meeting.status.is_active() {
            None
        } else if armed {
            Some(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        compact_button("Cancel")
                            .id("cancel-delete-meeting")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.meeting_delete_armed = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        header_button(icon_label(Glyph::Trash, NEGATIVE, "Move to Trash"))
                            .id("confirm-delete-meeting")
                            .border_color(rgb(DANGER_BORDER))
                            .bg(rgb(DANGER_SURFACE))
                            .text_color(rgb(NEGATIVE))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.delete_meeting(delete_id.clone(), cx);
                            })),
                    )
                    .into_any_element(),
            )
        } else {
            None
        };
        let can_delete = !meeting.status.is_active();
        let menu_open = self.meeting_menu_open;
        let menu = menu_open.then(|| {
            deferred(
                more_menu(190.0)
                    .left_0()
                    .id("meeting-menu")
                    .on_mouse_down_out(cx.listener(|this, event, _, cx| {
                        this.note_menu_dismissed(MenuKey::Meeting, event);
                        this.meeting_menu_open = false;
                        cx.notify();
                    }))
                    .child(
                        menu_item(Glyph::Download, "Export to Downloads", false)
                            .id("export-meeting")
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.meeting_menu_open = false;
                                this.export_meeting(export_id.clone(), cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        menu_item(Glyph::Folder, "Show files", false)
                            .id("reveal-meeting-files")
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.meeting_menu_open = false;
                                match meeting::root() {
                                    Ok(root) => open_path(&root.join(&reveal_id)),
                                    Err(error) => {
                                        tracing::error!(%error, "could not locate meeting files")
                                    }
                                }
                                cx.notify();
                            })),
                    )
                    .when(can_delete, |menu| {
                        menu.child(menu_line()).child(
                            menu_item(Glyph::Trash, "Delete", true)
                                .id("delete-meeting")
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.meeting_menu_open = false;
                                    this.meeting_delete_armed = Some(arm_id.clone());
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .with_priority(1)
        });
        let more = div()
            .relative()
            .flex_none()
            .child(
                more_button(menu_open)
                    .id("meeting-more")
                    .on_click(cx.listener(|this, event, _, cx| {
                        if !this.click_closed_menu(MenuKey::Meeting, event) {
                            this.meeting_menu_open = !this.meeting_menu_open;
                        }
                        cx.notify();
                    })),
            )
            .children(menu);
        let export_note = exported.map(|saved| {
            div()
                .text_size(px(11.5))
                .text_color(rgb(if saved { POSITIVE } else { NEGATIVE }))
                .child(if saved {
                    "Saved to Downloads"
                } else {
                    "Export failed"
                })
        });
        let details = meeting.details.clone().unwrap_or_default();
        // The app chip is left out when it only repeats the platform ("WhatsApp" twice).
        let app_label = details
            .app
            .clone()
            .filter(|app| {
                details.browser_profile.is_some()
                    || details
                        .platform
                        .as_deref()
                        .is_none_or(|platform| !platform.eq_ignore_ascii_case(app))
            })
            .map(|app| match &details.browser_profile {
                Some(profile) => format!("{app} · {profile} profile"),
                None => app,
            });
        let when = format!(
            "{} · {}",
            history_day_label(meeting.created_at_ms),
            clock_time(meeting.created_at_ms)
        );
        let current = self.meeting_tab;
        let body = match current {
            MeetingTab::Transcript => self.render_meeting_transcript(&meeting),
            MeetingTab::Overview => self.render_meeting_overview(&meeting, cx),
            MeetingTab::Notes => div()
                .flex_1()
                .min_h(px(0.0))
                .py_5()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_h(px(240.0))
                        .child(self.meeting_notes.entity.clone()),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(rgb(FAINT))
                        .child("Saved automatically. Your notes stay on this Mac."),
                )
                .into_any_element(),
            MeetingTab::Summary => self.render_meeting_summary(&meeting, cx),
        };
        let tab = |label: &'static str, which: MeetingTab, current: MeetingTab| {
            let selected = which == current;
            div()
                .id(SharedString::from(format!("meeting-tab-{label}")))
                .h(px(38.0))
                .flex()
                .flex_col()
                .justify_between()
                .cursor_pointer()
                .child(
                    div()
                        .pt(px(10.0))
                        .text_size(px(12.5))
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(rgb(if selected { TEXT } else { MUTED }))
                        .child(label),
                )
                .child(
                    div()
                        .h(px(2.0))
                        .rounded_full()
                        .when(selected, |bar| bar.bg(rgb(ACCENT))),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.meeting_tab = which;
                    cx.notify();
                }))
        };

        div()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .pb_3()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .w_full()
                                    .text_size(px(20.0))
                                    .font_weight(FontWeight::BOLD)
                                    .child(meeting.title.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .when(!armed, |buttons| {
                                        buttons.child(copy).child(more).children(export_note)
                                    })
                                    .when_some(delete, |buttons, delete| buttons.child(delete)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .when_some(details.platform.clone(), |chips, platform| {
                                chips
                                    .child(icon_chip(glyph(Glyph::Globe, 12.0, 0x98989d), platform))
                            })
                            .when_some(app_label, |chips, app| {
                                chips.child(icon_chip(glyph(Glyph::Apps, 12.0, 0x98989d), app))
                            })
                            .when_some(details.account.clone(), |chips, account| {
                                chips
                                    .child(icon_chip(glyph(Glyph::People, 12.0, 0x98989d), account))
                            })
                            .child(icon_chip(glyph(Glyph::Clock, 12.0, 0x98989d), when))
                            .child(icon_chip(
                                glyph(Glyph::Mic, 12.0, 0x98989d),
                                meeting_length_label(meeting_duration(&meeting)),
                            ))
                            .when(meeting.audio_removed, |chips| {
                                chips.child(chip("Audio removed").text_color(rgb(FAINT)))
                            })
                            .when(
                                matches!(
                                    meeting.status,
                                    MeetingStatus::Failed | MeetingStatus::Interrupted
                                ),
                                |chips| {
                                    chips.child(
                                        chip(meeting_status(meeting.status))
                                            .text_color(rgb(NEGATIVE)),
                                    )
                                },
                            ),
                    )
                    .when(recording, |header| {
                        header.child(
                            div()
                                .px_3()
                                .py_2()
                                .flex()
                                .items_center()
                                .gap_2()
                                .rounded(px(10.0))
                                .bg(rgb(DANGER_SURFACE))
                                .text_size(px(11.5))
                                .text_color(rgb(TEXT_SOFT))
                                .child(div().size(px(8.0)).rounded_full().bg(rgb(NEGATIVE)))
                                .child("Recording. Hello stops by itself when the call ends."),
                        )
                    })
                    .when(finalizing, |header| {
                        header.child(
                            div()
                                .px_3()
                                .py_2()
                                .rounded(px(10.0))
                                .bg(tinted(TINT_ORANGE, 0.12))
                                .text_size(px(11.5))
                                .text_color(rgb(TEXT_SOFT))
                                .child("Writing the full transcript on this Mac…"),
                        )
                    })
                    .when(
                        self.meeting_transcription_job.is_none()
                            && meeting::can_transcribe_again(&meeting),
                        |header| {
                            let id = meeting.id.clone();
                            header.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        glyph_button(Glyph::Redo, "Transcribe again")
                                            .id("meeting-transcribe-again")
                                            .flex_none()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.transcribe_meeting_again(id.clone(), cx)
                                            })),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(rgb(MUTED))
                                            .child("The recording is saved on this Mac."),
                                    ),
                            )
                        },
                    )
                    .when_some(meeting.error.clone(), |header, error| {
                        let permission = meeting::is_permission_failure(&error);
                        header
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .line_height(px(17.0))
                                    .text_color(rgb(NEGATIVE))
                                    .child(error),
                            )
                            .when(permission, |header| {
                                header.child(
                                    div().flex().child(
                                        glyph_button(Glyph::Shield, "Allow")
                                            .id("meeting-failure-permission")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                request_screen_capture_access();
                                                this.screen_capture_allowed = None;
                                                cx.notify();
                                            })),
                                    ),
                                )
                            })
                    }),
            )
            .child(
                div()
                    .flex()
                    .gap_5()
                    .border_b_1()
                    .border_color(tone(LINE))
                    .child(tab("Summary", MeetingTab::Summary, current))
                    .child(tab("Transcript", MeetingTab::Transcript, current))
                    .child(tab("My notes", MeetingTab::Notes, current))
                    .child(tab("Details", MeetingTab::Overview, current)),
            )
            .child(body)
            .when(ask_ready, |detail| detail.child(ask_bar))
            .into_any_element()
    }

    fn render_meeting_summary(
        &mut self,
        meeting: &MeetingManifest,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = meeting.id.clone();
        let summary = self.meeting_summary_for(&id);
        let running = self
            .meeting_summary_job
            .as_ref()
            .is_some_and(|(job, _)| *job == id);
        let busy_elsewhere = self.meeting_summary_job.is_some() && !running;
        let error = self
            .meeting_summary_error
            .as_ref()
            .filter(|(failed, _)| *failed == id)
            .map(|(_, error)| error.clone());
        let ai_ready = crate::polish::ready();
        let complete = meeting.status == MeetingStatus::Complete;
        let has_transcript = matches!(&self.meeting_transcript, MeetingTranscript::Loaded(lines) if !lines.is_empty());
        let section = |title: &'static str| {
            div()
                .pt(px(18.0))
                .pb(px(8.0))
                .child(small_caps(title.to_string()))
        };
        let bullet = |text: String, mark: &'static str| {
            div()
                .flex()
                .items_start()
                .gap(px(9.0))
                .py(px(3.0))
                .child(
                    div()
                        .flex_none()
                        .w(px(14.0))
                        .text_size(px(13.0))
                        .line_height(px(20.0))
                        .text_color(rgb(FAINT))
                        .child(mark),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.0))
                        .line_height(px(20.0))
                        .text_color(rgb(TEXT_SOFT))
                        .child(text),
                )
        };
        let summarize_button = |label: &'static str| {
            glyph_button(Glyph::Sparkles, label)
                .id("meeting-summarize")
                .on_click(cx.listener(|this, _, _, cx| this.summarize_meeting(cx)))
        };
        let mut body = div().w_full().flex().flex_col();
        if running {
            body = body.child(
                div()
                    .py_4()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(busy_chip("Writing the summary…"))
                    .child(div().text_size(px(11.5)).text_color(rgb(MUTED)).child(
                        "This runs on this Mac and takes up to a minute for a long meeting.",
                    )),
            );
        } else if let Some(summary) = summary.clone() {
            body = body
                .child(section("Summary"))
                .children(summary.points.into_iter().map(|point| bullet(point, "•")))
                .when(!summary.todos.is_empty(), |body| {
                    body.child(section("To-dos"))
                        .children(summary.todos.into_iter().map(|todo| bullet(todo, "☐")))
                })
                .child(
                    div()
                        .pt(px(18.0))
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(11.0))
                                .text_color(rgb(FAINT))
                                .child(
                                    "Written on this Mac by the AI model. It can make mistakes.",
                                ),
                        )
                        .when(ai_ready && has_transcript && !busy_elsewhere, |row| {
                            row.child(summarize_button("Write again"))
                        }),
                );
        } else if !complete {
            body = body.child(
                div()
                    .py_4()
                    .text_size(px(12.5))
                    .text_color(rgb(MUTED))
                    .child("The summary can be written once the notes are saved."),
            );
        } else if !ai_ready {
            body = body.child(
                div()
                    .py_4()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_3()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(19.0))
                            .text_color(rgb(MUTED))
                            .child(
                                "Summaries, to-dos and answers use the AI model that AI polish uses. \
                                 Turn on AI polish in Settings › Dictation to use them. It runs on \
                                 this Mac.",
                            ),
                    )
                    .child(
                        glyph_button(Glyph::Gear, "Open Dictation settings")
                            .id("meeting-open-polish")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.select_pane(Pane::Settings, cx);
                            })),
                    ),
            );
        } else if !has_transcript {
            body = body.child(
                div()
                    .py_4()
                    .text_size(px(12.5))
                    .text_color(rgb(MUTED))
                    .child("This meeting has no transcript to summarize."),
            );
        } else {
            body = body.child(
                div()
                    .py_4()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_3()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(19.0))
                            .text_color(rgb(MUTED))
                            .child("Get a short summary, the decisions and the to-dos from this meeting, written on this Mac."),
                    )
                    .child(if busy_elsewhere {
                        busy_chip("Another summary is being written…")
                    } else {
                        summarize_button("Write summary").into_any_element()
                    }),
            );
        }
        if let Some(error) = error {
            body = body.child(
                div()
                    .pt_2()
                    .text_size(px(11.5))
                    .text_color(rgb(NEGATIVE))
                    .child(error),
            );
        }
        if self.meeting_chat_id.as_deref() == Some(id.as_str()) && !self.meeting_chat.is_empty() {
            body = body.child(section("Questions"));
            for item in &self.meeting_chat {
                body = body.child(
                    div()
                        .pb(px(12.0))
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(TEXT))
                                .child(item.question.clone()),
                        )
                        .child(match &item.answer {
                            None => div()
                                .text_size(px(12.5))
                                .text_color(rgb(FAINT))
                                .child("Thinking…"),
                            Some(Ok(answer)) => div()
                                .text_size(px(12.5))
                                .line_height(px(19.0))
                                .text_color(rgb(TEXT_SOFT))
                                .child(answer.clone()),
                            Some(Err(error)) => div()
                                .text_size(px(12.0))
                                .text_color(rgb(NEGATIVE))
                                .child(error.clone()),
                        }),
                );
            }
        }
        div()
            .id("meeting-summary")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .track_scroll(&self.meeting_summary_scroll)
            .pb_5()
            .child(body)
            .into_any_element()
    }

    fn render_meeting_overview(&self, meeting: &MeetingManifest, cx: &Context<Self>) -> AnyElement {
        let details = meeting.details.clone().unwrap_or_default();
        let section = |title: &'static str| {
            div()
                .pt_2()
                .pb_1()
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(MUTED))
                .child(title)
        };
        let row = |label: &'static str, value: String| {
            div()
                .px_4()
                .py(px(9.0))
                .flex()
                .items_start()
                .gap_4()
                .border_b_1()
                .border_color(tone(LINE))
                .child(
                    div()
                        .w(px(120.0))
                        .flex_none()
                        .text_size(px(11.5))
                        .text_color(rgb(MUTED))
                        .child(label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(12.0))
                        .line_height(px(17.0))
                        .text_color(rgb(TEXT))
                        .child(value),
                )
        };
        let card = || {
            div()
                .rounded(px(12.0))
                .border_1()
                .border_color(tone(LINE))
                .bg(tone(CANVAS))
                .overflow_hidden()
                .flex()
                .flex_col()
        };

        let mut place: Vec<AnyElement> = Vec::new();
        let mut add = |label: &'static str, value: Option<String>| {
            if let Some(value) = value.filter(|value| !value.trim().is_empty()) {
                place.push(row(label, value).into_any_element());
            }
        };
        add("Platform", details.platform.clone());
        add("App", details.app.clone());
        add("Browser profile", details.browser_profile.clone());
        add("Signed in as", details.account.clone());
        add("Meeting code", details.meeting_code.clone());
        add("Call window", details.window_title.clone());
        add(
            "Started",
            Some(format!(
                "{}, {}",
                history_day_label(meeting.created_at_ms),
                clock_time(meeting.created_at_ms)
            )),
        );
        add(
            "Length",
            Some(meeting_length_label(meeting_duration(meeting))),
        );
        let link = details.url.clone().map(|url| {
            let open = url.clone();
            div()
                .id("meeting-link")
                .px_4()
                .py(px(9.0))
                .flex()
                .items_start()
                .gap_4()
                .child(
                    div()
                        .w(px(120.0))
                        .flex_none()
                        .text_size(px(11.5))
                        .text_color(rgb(MUTED))
                        .child("Link"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_x_hidden()
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(rgb(ACCENT_SOFT))
                        .cursor_pointer()
                        .child(url),
                )
                .on_click(move |_, _, _| open_path(std::path::Path::new(&open)))
        });

        let calendar = match &details.calendar {
            Some(event) => {
                let mut rows: Vec<AnyElement> = vec![
                    row("Event", event.title.clone()).into_any_element(),
                    row(
                        "Scheduled",
                        format!(
                            "{} – {}",
                            clock_time(event.starts_at_ms),
                            clock_time(event.ends_at_ms)
                        ),
                    )
                    .into_any_element(),
                ];
                if let Some(name) = &event.calendar {
                    rows.push(row("Calendar", name.clone()).into_any_element());
                }
                if let Some(organizer) = &event.organizer {
                    rows.push(row("Organizer", organizer.label()).into_any_element());
                }
                if let Some(location) = &event.location {
                    rows.push(row("Location", location.clone()).into_any_element());
                }
                if !event.attendees.is_empty() {
                    let invited = event
                        .attendees
                        .iter()
                        .map(|person| match &person.response {
                            Some(response) => format!("{} ({response})", person.label()),
                            None => person.label(),
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    rows.push(
                        row("Invited", format!("{} · {invited}", event.attendees.len()))
                            .into_any_element(),
                    );
                }
                card().children(rows).into_any_element()
            }
            None => card()
                .px_4()
                .py_3()
                .text_size(px(11.5))
                .line_height(px(17.0))
                .text_color(rgb(MUTED))
                .child(if self.settings.notetaker.use_calendar {
                    "No calendar event matched this meeting."
                } else {
                    "Turn on Use Calendar (left) to add the event's title, organizer and \
                     invitees to future meetings."
                })
                .into_any_element(),
        };

        // People: you, then everyone Hello told apart by voice.
        let speakers = meeting.speakers.clone().unwrap_or_default();
        let others_heard = matches!(
            &self.meeting_transcript,
            MeetingTranscript::Loaded(lines)
                if lines.iter().any(|line| line.speaker == meeting::MeetingSource::System)
        );
        let others_ms: u64 = speakers
            .speakers
            .iter()
            .map(|speaker| speaker.talk_ms)
            .sum();
        let total_ms = (others_ms + self.meeting_you_talk_ms).max(1);
        let timed = others_ms + self.meeting_you_talk_ms > 0;
        let share = |milliseconds: u64| {
            if timed {
                format!(
                    "Spoke {} · {}% of the talking",
                    meeting_length_label(milliseconds),
                    milliseconds * 100 / total_ms
                )
            } else {
                "Talk time not recorded".to_string()
            }
        };
        let person = |icon: Glyph, tint: u32, name: String, detail: String| {
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .items_center()
                .gap_3()
                .child(glyph_badge(icon, 30.0, tint))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(name),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(rgb(MUTED))
                                .child(detail),
                        ),
                )
        };
        let you = details
            .you
            .clone()
            .unwrap_or_else(|| profile_display_name(&self.settings));
        let mut people: Vec<AnyElement> = vec![
            div()
                .px_4()
                .py(px(10.0))
                .flex()
                .border_b_1()
                .border_color(tone(LINE))
                .child(person(
                    Glyph::Mic,
                    TINT_BLUE,
                    format!("{you} (you)"),
                    share(self.meeting_you_talk_ms),
                ))
                .into_any_element(),
        ];
        // Names seen in the call window first, then the calendar event's guests.
        let mut suggestions: Vec<String> = Vec::new();
        let attendees = details
            .calendar
            .iter()
            .flat_map(|event| event.attendees.iter())
            .filter(|person| !person.is_you)
            .filter_map(|person| person.name.clone());
        for name in details.participants.iter().cloned().chain(attendees) {
            let taken = speakers
                .speakers
                .iter()
                .any(|speaker| speaker.name.as_deref() == Some(name.as_str()))
                || suggestions
                    .iter()
                    .any(|known| known.eq_ignore_ascii_case(&name));
            if !taken && suggestions.len() < 6 {
                suggestions.push(name);
            }
        }
        for speaker in &speakers.speakers {
            let (tint, _) = speaker_tint(Some(speaker.id));
            let id = speaker.id;
            let current = speaker.name.clone();
            let editing = self.meeting_speaker_editing == Some(id);
            let mut detail = share(speaker.talk_ms);
            if speaker.recognized {
                detail.push_str(" · recognized by voice");
            } else if speaker.from_call {
                detail.push_str(" · named from the call");
            }
            let mut entry = div()
                .px_4()
                .py(px(10.0))
                .flex()
                .flex_col()
                .gap_2()
                .border_b_1()
                .border_color(tone(LINE))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(person(Glyph::People, tint, speaker.label(), detail))
                        .when(!editing, |line| {
                            line.child(
                                compact_button(icon_label(
                                    Glyph::Pencil,
                                    TEXT_SOFT,
                                    if current.is_some() { "Rename" } else { "Name" },
                                ))
                                .id(("name-speaker", id as usize))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.edit_speaker(id, current.clone(), cx);
                                    },
                                )),
                            )
                        }),
                );
            if editing {
                entry = entry
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .child(self.meeting_speaker_input.entity.clone()),
                            )
                            .child(compact_button("Cancel").id("cancel-speaker-name").on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.meeting_speaker_editing = None;
                                    cx.notify();
                                }),
                            ))
                            .child(
                                compact_button(icon_label(Glyph::Check, ON_ACCENT, "Save"))
                                    .id("save-speaker-name")
                                    .bg(rgb(ACCENT))
                                    .text_color(rgb(0xffffff))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.save_speaker_name(None, cx);
                                    })),
                            ),
                    )
                    .when(!suggestions.is_empty(), |entry| {
                        entry.child(div().flex().flex_wrap().gap_2().children(
                            suggestions.iter().enumerate().map(|(index, name)| {
                                let chosen = name.clone();
                                chip(name.clone())
                                    .id(("speaker-suggestion", index))
                                    .cursor_pointer()
                                    .hover(|chip| chip.bg(rgb(0x34343a)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.save_speaker_name(Some(chosen.clone()), cx);
                                    }))
                            }),
                        ))
                    })
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(rgb(FAINT))
                            .child("Hello remembers this voice and names it in later meetings."),
                    );
            }
            people.push(entry.into_any_element());
        }
        if speakers.speakers.is_empty() {
            let note = if meeting.status.is_active()
                || meeting.status == MeetingStatus::Transcribing
            {
                "The other people are told apart by voice once the meeting is saved."
            } else if others_heard {
                "This meeting was saved before Hello could tell voices apart, so everyone \
                 else is shown as Others. New meetings list each person."
            } else if !crate::speakers::is_installed() {
                "Download the voice model under Options \u{203a} Tell speakers apart. Later meetings \
                 will list each person separately."
            } else {
                "Nobody else was heard in this meeting."
            };
            people.push(
                div()
                    .px_4()
                    .py_3()
                    .text_size(px(11.5))
                    .line_height(px(17.0))
                    .text_color(rgb(MUTED))
                    .child(note)
                    .into_any_element(),
            );
        }

        div()
            .id("meeting-overview")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .py_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(section("WHERE"))
            .child(
                card()
                    .children(place)
                    .when_some(link, |card, link| card.child(link)),
            )
            .child(section("PEOPLE"))
            .child(card().children(people))
            .child(section("CALENDAR EVENT"))
            .child(calendar)
            .into_any_element()
    }

    fn render_meeting_transcript(&self, meeting: &MeetingManifest) -> AnyElement {
        let content = match &self.meeting_transcript {
            MeetingTranscript::Empty => empty_message("No transcript yet."),
            MeetingTranscript::Loaded(lines) if lines.is_empty() => {
                empty_message(match meeting.status {
                    MeetingStatus::Starting => "Preparing audio capture…",
                    MeetingStatus::Recording if meeting.live_transcription_error.is_some() => {
                        "Live preview is off. The full transcript appears when the meeting ends."
                    }
                    MeetingStatus::Recording if self.meeting_stop_pending => {
                        "Writing the full transcript…"
                    }
                    MeetingStatus::Recording => "Listening…",
                    MeetingStatus::Transcribing => "Writing the full transcript…",
                    MeetingStatus::Complete => "Nobody spoke in this meeting.",
                    MeetingStatus::Interrupted | MeetingStatus::Failed => {
                        "No transcript could be recovered."
                    }
                })
            }
            MeetingTranscript::Loaded(lines) => div()
                .flex()
                .flex_col()
                .gap_3()
                .children(lines.iter().enumerate().map(|(index, line)| {
                    let you = line.speaker == meeting::MeetingSource::Microphone;
                    let (icon, tint, name_color) = if you {
                        (Glyph::Mic, TINT_BLUE, ACCENT_SOFT)
                    } else {
                        let (tint, color) = speaker_tint(line.speaker_id);
                        (Glyph::People, tint, color)
                    };
                    let name = line.name.clone();
                    div()
                        .id(("transcript-line", index))
                        .flex()
                        .flex_col()
                        .when_some(line.pause_before_ms, |row, pause| {
                            row.child(
                                div()
                                    .pb_3()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .text_size(px(10.0))
                                    .text_color(rgb(FAINT))
                                    .child(div().h(px(1.0)).flex_1().bg(tone(LINE)))
                                    .child(format!("{} pause", meeting_length_label(pause)))
                                    .child(div().h(px(1.0)).flex_1().bg(tone(LINE))),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .items_start()
                                .gap_3()
                                .child(glyph_badge(icon, 28.0, tint))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .text_size(px(11.5))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(rgb(name_color))
                                                        .child(name),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(10.5))
                                                        .text_color(rgb(FAINT))
                                                        .child(line.at.clone()),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .px_3()
                                                .py(px(9.0))
                                                .rounded(px(12.0))
                                                .bg(if you {
                                                    tinted(TINT_BLUE, 0.12)
                                                } else {
                                                    tone(CANVAS)
                                                })
                                                .border_1()
                                                .border_color(rgb(0x303037))
                                                .text_size(px(13.0))
                                                .line_height(px(20.0))
                                                .text_color(rgb(TEXT))
                                                .child(line.text.clone()),
                                        ),
                                ),
                        )
                }))
                .into_any_element(),
            MeetingTranscript::Unavailable(error) => {
                error_message("Transcript unavailable.", error.clone())
            }
        };
        div()
            .id("meeting-transcript")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .track_scroll(&self.meeting_transcript_scroll)
            .py_5()
            .child(content)
            .into_any_element()
    }

    fn render_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let config_path = self.personal_workspace.join("hello.config.ts");
        let workspace_state = personal_workspace_state(
            !self.preview && config_path.is_file(),
            self.personal_workspace_receiver.is_some(),
            &self.personal_commands_status,
        );
        let last_error = self
            .personal_workspace_error
            .clone()
            .or_else(|| self.personal_commands_status.last_reload_error.clone());
        let open_config = config_path.clone();
        let config_control = match workspace_state {
            PersonalWorkspaceState::Missing => glyph_button(Glyph::Pencil, "Create config")
                .id("personal-commands-create")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.provision_personal_workspace();
                    cx.notify();
                }))
                .into_any_element(),
            PersonalWorkspaceState::Creating => div()
                .h(px(30.0))
                .px_3()
                .flex()
                .items_center()
                .text_size(px(12.0))
                .text_color(rgb(MUTED))
                .child("Creating\u{2026}")
                .into_any_element(),
            PersonalWorkspaceState::Ready | PersonalWorkspaceState::Error => {
                glyph_button(Glyph::Pencil, "Edit config")
                    .id("personal-commands-open-config")
                    .on_click(move |_, _, _| open_path(&open_config))
                    .into_any_element()
            }
        };
        let copy_prompt = matches!(
            workspace_state,
            PersonalWorkspaceState::Ready | PersonalWorkspaceState::Error
        )
        .then(|| {
            let copied = self.personal_commands_prompt_copied;
            let workspace = self.personal_workspace.display();
            let config = config_path.display();
            let prompt = format!(
                "Help me configure my Hello custom voice commands.\n\n\
                 Workspace: {workspace}\n\
                 Config: {config}\n\n\
                 Read AGENTS.md and .agents/skills/personal-commands/SKILL.md in the workspace \
                 before editing. Ask me what commands or dictation phrases I want, update \
                 hello.config.ts, and run `bun run check` from the workspace when finished. You \
                 may add npm packages when a command needs them."
            );
            glyph_button(
                Glyph::Copy,
                if copied {
                    "Copied"
                } else {
                    "Copy agent prompt"
                },
            )
            .id("personal-commands-copy-prompt")
            .on_click(cx.listener(move |this, _, _, cx| {
                match arboard::Clipboard::new()
                    .and_then(|mut clipboard| clipboard.set_text(prompt.clone()))
                {
                    Ok(()) => {
                        this.personal_commands_prompt_copied = true;
                        cx.notify();
                    }
                    Err(error) => {
                        tracing::warn!(%error, "could not copy personal command agent prompt")
                    }
                }
            }))
        });
        let commands_position = self.commands_toggle.render_position(window);
        let commands_switch = if self.pending_microphone_policy
            == Some(MicrophonePolicyChange::KeepReadyAndEnableCommands)
        {
            glyph_button(Glyph::Mic, "Keep microphone ready and turn on")
                .id("confirm-enable-commands")
                .flex_none()
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    if let Err(error) = this.update_microphone_policy(
                        MicrophonePolicyChange::KeepReadyAndEnableCommands,
                        cx,
                    ) {
                        tracing::error!(%error, "could not update microphone policy");
                    }
                }))
                .into_any_element()
        } else {
            toggle(commands_position)
        };
        let commands_settings = settings_panel()
            .child(
                settings_row(
                    "Run commands by voice",
                    "Say one of the phrases below to control your Mac. Dictation works either way.",
                    commands_switch,
                )
                .id("commands-enabled")
                .on_click(cx.listener(|this, _, _, cx| {
                    let enabled = !this.settings.commands_enabled;
                    if enabled && this.settings.release_microphone_while_idle {
                        this.pending_microphone_policy =
                            Some(MicrophonePolicyChange::KeepReadyAndEnableCommands);
                        cx.notify();
                        return;
                    }
                    if let Err(error) = this.developer_set_commands_enabled(enabled, cx) {
                        tracing::error!(%error, "could not save app settings");
                    }
                })),
            )
            .child(
                settings_row(
                    "Your own commands",
                    "Written in TypeScript, for people who code.",
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .children(copy_prompt)
                        .child(config_control),
                )
                .border_b_0(),
            );
        let context_label = self.current_context_label();
        if self.shows_detail(Pane::Commands) {
            let selected = self.selected_command.clone();
            let detail = div()
                .id("command-detail")
                .size_full()
                .overflow_y_scroll()
                .child(self.render_command_detail(selected.as_deref(), &context_label))
                .into_any_element();
            return self.detail_page("Voice commands", None, detail, cx);
        }
        let query = self
            .command_search
            .entity
            .read(cx)
            .text()
            .trim()
            .to_lowercase();
        let visible: Vec<usize> = self
            .commands
            .iter()
            .enumerate()
            .filter_map(|(index, command)| Self::command_matches(command, &query).then_some(index))
            .collect();
        let mut tasks = Vec::new();
        for index in &visible {
            let task = self.commands[*index].task.clone();
            if !tasks.contains(&task) {
                tasks.push(task);
            }
        }
        // Row: padding, icon, phrase, description, arrow, and the gaps between them.
        let room = page_width(window) - 2.0 - 36.0 - 16.0 - 14.0 - 42.0;
        let phrase_width = room * 0.45;
        let description_width = room - phrase_width;
        let mut groups: Vec<AnyElement> = Vec::new();
        for task in tasks {
            let members: Vec<usize> = visible
                .iter()
                .copied()
                .filter(|index| self.commands[*index].task == task)
                .collect();
            let count = members.len();
            groups.push(small_caps_label(format!("{task} \u{b7} {count}")));
            let (task_glyph, _) = command_group_style(&task);
            let rows: Vec<AnyElement> = members
                .into_iter()
                .enumerate()
                .map(|(position, index)| {
                    let command = self.commands[index].clone();
                    let command_id = command.id.clone();
                    page_row(position == 0, position + 1 == count)
                        .id(("command", index))
                        .child(glyph(task_glyph, 16.0, MUTED))
                        .child(
                            one_line(command.phrase, phrase_width)
                                .text_size(px(13.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(TEXT)),
                        )
                        .child(
                            one_line(command.description, description_width)
                                .text_size(px(12.5))
                                .text_color(rgb(MUTED)),
                        )
                        .child(glyph(Glyph::ChevronRight, 14.0, FAINT))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_command = Some(command_id.clone());
                            this.detail_open = true;
                            cx.notify();
                        }))
                        .into_any_element()
                })
                .collect();
            groups.push(plain_list().children(rows).into_any_element());
        }

        let no_commands = groups.is_empty();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(pane_header("Voice commands"))
            .child(page_list(
                "commands-list",
                div()
                    .w(px(page_width(window)))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .when_some(last_error, |column, error| {
                        column.child(
                            compact_panel()
                                .mb_3()
                                .child(error_message("Personal commands are not loading.", error)),
                        )
                    })
                    .child(commands_settings.mb_3())
                    .child(self.command_search.entity.clone())
                    .when(no_commands, |column| {
                        column.child(empty_card(if query.is_empty() {
                            "No commands yet."
                        } else {
                            "No matching commands."
                        }))
                    })
                    .children(groups),
            ))
            .into_any_element()
    }

    fn render_command_detail(&self, selected: Option<&str>, context_label: &str) -> AnyElement {
        let Some(command) =
            selected.and_then(|id| self.commands.iter().find(|command| command.id == id))
        else {
            return detail_placeholder("Select a command.");
        };
        let (task_glyph, task_tint) = command_group_style(&command.task);
        let heading = |label: &'static str| {
            div()
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(MUTED))
                .child(label)
        };
        let aliases = command.aliases.clone();
        div()
            .pb_8()
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(glyph_badge(task_glyph, 44.0, task_tint))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(18.0))
                                    .font_weight(FontWeight::BOLD)
                                    .child(command.phrase.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(rgb(MUTED))
                                    .child(command.description.clone()),
                            ),
                    ),
            )
            .child(
                div().flex().flex_col().gap_2().child(heading("Say")).child(
                    div()
                        .w_full()
                        .px_4()
                        .py(px(14.0))
                        .flex()
                        .items_center()
                        .gap_3()
                        .rounded(px(12.0))
                        .border_1()
                        .border_color(tinted(task_tint, 0.3))
                        .bg(tone(CANVAS))
                        .child(glyph(Glyph::Mic, 15.0, ACCENT_SOFT))
                        .child(
                            div()
                                .text_size(px(15.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(TEXT))
                                .child(format!("\u{201c}{}\u{201d}", command.phrase)),
                        ),
                ),
            )
            .when(!aliases.is_empty(), |detail| {
                detail.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(heading("Or say"))
                        .child(
                            div().flex().flex_wrap().gap_2().children(
                                aliases
                                    .into_iter()
                                    .map(|alias| chip(format!("\u{201c}{alias}\u{201d}"))),
                            ),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(detail_row("Group", command.task.clone()))
                    .child(match &command.scope {
                        CommandScope::Application(name) => detail_row_with(
                            "Works in",
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(application_icon(
                                    self.application_named(name),
                                    Some(name),
                                    16.0,
                                ))
                                .child(name.clone())
                                .into_any_element(),
                        ),
                        scope => detail_row("Works in", command_scope(scope)),
                    })
                    .child(detail_row("Current app", context_label.to_string())),
            )
            .into_any_element()
    }

    fn command_search_input(cx: &mut Context<Self>) -> ProcessingInput {
        let entity = cx.new(|cx| TextInput::picker(cx, "Search commands", ""));
        let changed = cx.subscribe(&entity, |_, _, _: &TextChanged, cx| {
            cx.notify();
        });
        ProcessingInput {
            entity,
            _subscriptions: vec![changed],
        }
    }

    /// Case-insensitive match over everything a person might remember about a
    /// command: its phrase, aliases, description, and group.
    fn command_matches(command: &CatalogCommand, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        let scope = match &command.scope {
            CommandScope::Sleeping | CommandScope::Global => "global",
            CommandScope::Application(name) => name,
            CommandScope::Browser(host) => host,
        };
        command.phrase.to_lowercase().contains(query)
            || command.description.to_lowercase().contains(query)
            || command.task.to_lowercase().contains(query)
            || scope.to_lowercase().contains(query)
            || command
                .aliases
                .iter()
                .any(|alias| alias.to_lowercase().contains(query))
    }

    fn current_context(&self) -> (Option<String>, Option<String>) {
        self.current_context.clone()
    }

    fn current_context_label(&self) -> String {
        let (application, browser_host) = self.current_context();
        match (application, browser_host) {
            (Some(application), Some(host)) => format!("{application} / {host}"),
            (Some(application), None) => application,
            _ => "Unavailable".into(),
        }
    }

    fn render_activity(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let refresh = glyph_button(Glyph::Redo, "Refresh")
            .id("refresh-activity")
            .on_click(cx.listener(|this, _, _, cx| {
                this.reload_events();
                cx.notify();
            }))
            .into_any_element();
        let header_action = div()
            .flex()
            .items_center()
            .gap_4()
            .when_some(self.activity.state_label(), |actions, status| {
                let active = self.activity.state != Some(VoiceState::Stopping);
                actions.child(listener_status(
                    status,
                    self.activity.device.clone().unwrap_or_default(),
                    active,
                ))
            })
            .child(refresh)
            .into_any_element();
        let rows: Vec<AnyElement> = self
            .events
            .iter()
            .enumerate()
            .map(|(index, event)| {
                let selected = self.selected_event == Some(index);
                let summary = event_summary(event);
                let age = event_age(event.timestamp_ms());
                let boundary = matches!(event, VoiceEvent::SessionStarted { .. });
                timestamped_list_row(
                    ("activity-event", index),
                    selected,
                    age,
                    div()
                        .flex_1()
                        .text_size(if boundary { px(11.0) } else { px(12.0) })
                        .font_weight(if boundary {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if boundary { rgb(FAINT) } else { rgb(TEXT_SOFT) })
                        .line_height(px(18.0))
                        .child(summary),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected_event = Some(index);
                    cx.notify();
                }))
                .into_any_element()
            })
            .collect();

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(pane_header_with_action("Activity", Some(header_action)))
            .child(
                pane_body().p_5().child(
                    pane_content()
                        .flex_row()
                        .gap_5()
                        .child(pane_list_card(
                            "activity-list",
                            (self.events.is_empty() && self.activity.error.is_none())
                                .then_some("No activity yet."),
                            "Activity could not be loaded.",
                            self.activity.error.clone(),
                            rows,
                        ))
                        .child(
                            compact_panel()
                                .flex_1()
                                .min_w(px(0.0))
                                .h_full()
                                .flex()
                                .flex_col()
                                .child(self.render_event_detail()),
                        ),
                ),
            )
            .into_any_element()
    }

    fn render_event_detail(&self) -> AnyElement {
        let Some(event) = self.selected_event.and_then(|index| self.events.get(index)) else {
            return detail_placeholder("Select an activity row.");
        };
        let raw = serde_json::to_string(event).unwrap_or_else(|error| error.to_string());
        div()
            .id("activity-detail")
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .overflow_y_scroll()
            .px_6()
            .py_6()
            .child(
                div()
                    .text_size(px(18.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(px(24.0))
                    .child(event_summary(event)),
            )
            .child(
                div()
                    .pt_6()
                    .child(detail_row("Event", event.kind()))
                    .child(detail_row(
                        "Timestamp",
                        format!("{} ms", event.timestamp_ms()),
                    )),
            )
            .child(
                div()
                    .mt_6()
                    .pt_5()
                    .border_t_1()
                    .border_color(tone(LINE))
                    .child(section_label("Raw event"))
                    .child(
                        div()
                            .pt_3()
                            .text_size(px(11.0))
                            .line_height(px(18.0))
                            .text_color(rgb(MUTED))
                            .child(raw),
                    ),
            )
            .into_any_element()
    }
    fn apply_hud_lab(&self) {
        self.indicator
            .send(DictationIndicatorEvent::Configure(self.hud_tuning));
        self.indicator.send(DictationIndicatorEvent::Reset);
        match self.hud_demo {
            HudDemoState::Recording => {
                for job_id in 0..self.hud_queued as u64 {
                    self.indicator
                        .send(DictationIndicatorEvent::Submitted { job_id });
                    self.indicator
                        .send(DictationIndicatorEvent::Transcribing { job_id });
                }
                self.indicator.send(DictationIndicatorEvent::Started);
                self.indicator.send(DictationIndicatorEvent::Meter {
                    average: 0.08,
                    peak: 0.42,
                });
            }
            HudDemoState::Transcribing | HudDemoState::Processing => {
                self.indicator
                    .send(DictationIndicatorEvent::Submitted { job_id: 0 });
                self.indicator.send(match self.hud_demo {
                    HudDemoState::Transcribing => {
                        DictationIndicatorEvent::Transcribing { job_id: 0 }
                    }
                    HudDemoState::Processing => DictationIndicatorEvent::Processing { job_id: 0 },
                    HudDemoState::Recording => unreachable!(),
                });
                for job_id in 1..=self.hud_queued as u64 {
                    self.indicator
                        .send(DictationIndicatorEvent::Submitted { job_id });
                    self.indicator
                        .send(DictationIndicatorEvent::Transcribing { job_id });
                }
            }
        }
    }

    fn hud_control_value(&self, control: HudControl) -> f32 {
        match control {
            HudControl::LineCount => (self.hud_tuning.line_count - 1.0) / 5.0,
            HudControl::Curvature => self.hud_tuning.curvature,
            HudControl::Speed => self.hud_tuning.speed / HUD_MAX_SPEED,
            HudControl::Blur => 1.0 - self.hud_tuning.sharpness,
            HudControl::Glow => self.hud_tuning.glow,
            HudControl::Depth => self.hud_tuning.depth,
            HudControl::LightAngle => self.hud_tuning.light_angle,
            HudControl::Outline => self.hud_tuning.outline,
        }
        .clamp(0.0, 1.0)
    }

    fn set_hud_control(&mut self, control: HudControl, value: f32, cx: &mut Context<Self>) {
        let value = value.clamp(0.0, 1.0);
        match control {
            HudControl::LineCount => self.hud_tuning.line_count = (1.0 + value * 5.0).round(),
            HudControl::Curvature => self.hud_tuning.curvature = value,
            HudControl::Speed => self.hud_tuning.speed = value * HUD_MAX_SPEED,
            HudControl::Blur => self.hud_tuning.sharpness = 1.0 - value,
            HudControl::Glow => self.hud_tuning.glow = value,
            HudControl::Depth => self.hud_tuning.depth = value,
            HudControl::LightAngle => self.hud_tuning.light_angle = value,
            HudControl::Outline => self.hud_tuning.outline = value,
        }
        self.hud_copied = false;
        self.indicator
            .send(DictationIndicatorEvent::Configure(self.hud_tuning));
        cx.notify();
    }

    fn update_hud_from_pointer(
        &mut self,
        control: HudControl,
        pointer_x: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        const SLIDER_WIDTH: f32 = 360.0;
        // The page panel sits 8 px in from the window's right edge, with a 1 px border.
        let available =
            (f32::from(window.viewport_size().width) - SIDEBAR_WIDTH - 10.0 - 64.0).max(0.0);
        let content_width = available.min(PANE_CONTENT_WIDTH);
        let slider_left = SIDEBAR_WIDTH + 1.0 + 32.0 + (available - content_width) / 2.0;
        self.set_hud_control(control, (pointer_x - slider_left) / SLIDER_WIDTH, cx);
    }

    fn select_hud_style(&mut self, style: usize, cx: &mut Context<Self>) {
        self.hud_tuning = match style {
            0 => HudTuning {
                style: 0.0,
                line_count: 1.0,
                curvature: 0.5,
                speed: 0.7,
                sharpness: 0.42,
                glow: 0.4,
                depth: 0.75,
                light_angle: 0.35,
                outline: 0.25,
            },
            1 => HudTuning::default(),
            _ => HudTuning {
                style: 2.0,
                line_count: 3.0,
                curvature: 0.7,
                speed: 0.9,
                sharpness: 0.64,
                glow: 0.28,
                depth: 0.74,
                light_angle: 0.35,
                outline: 0.3,
            },
        };
        self.hud_copied = false;
        self.apply_hud_lab();
        cx.notify();
    }

    fn hud_preset(&self) -> String {
        format!(
            "hud-v1 style={} lines={:.0} curvature={:.2} speed={:.2} blur={:.2} glow={:.2} depth={:.2} light={:.2} outline={:.2}",
            self.hud_tuning.style as usize,
            self.hud_tuning.line_count,
            self.hud_tuning.curvature,
            self.hud_tuning.speed,
            1.0 - self.hud_tuning.sharpness,
            self.hud_tuning.glow,
            self.hud_tuning.depth,
            self.hud_tuning.light_angle,
            self.hud_tuning.outline,
        )
    }

    fn render_hud_slider(
        &self,
        control: HudControl,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let value = self.hud_control_value(control);
        let display = match control {
            HudControl::LineCount => format!("{:.0}", self.hud_tuning.line_count),
            HudControl::Speed => format!("{:.2}x", self.hud_tuning.speed),
            HudControl::LightAngle => format!("{:.0}°", self.hud_tuning.light_angle * 360.0),
            _ => format!("{:.2}", value),
        };
        div()
            .w(px(360.0))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_size(px(12.0))
                    .child(label)
                    .child(div().text_color(rgb(MUTED)).child(display)),
            )
            .child(
                div()
                    .id(("hud-slider", control as usize))
                    .relative()
                    .w_full()
                    .h(px(18.0))
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .top(px(7.0))
                            .h(px(4.0))
                            .rounded_full()
                            .bg(rgb(0x303030)),
                    )
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top(px(7.0))
                            .w(relative(value))
                            .h(px(4.0))
                            .rounded_full()
                            .bg(rgb(ACCENT)),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(relative(value))
                            .top(px(2.0))
                            .ml(px(-7.0))
                            .size(px(14.0))
                            .rounded_full()
                            .border_2()
                            .border_color(rgb(TEXT))
                            .bg(tone(SURFACE_SELECTED)),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            this.hud_dragging = Some(control);
                            this.update_hud_from_pointer(
                                control,
                                f32::from(event.position.x),
                                window,
                                cx,
                            );
                        }),
                    )
                    .on_mouse_move(
                        cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                            if event.dragging() && this.hud_dragging == Some(control) {
                                this.update_hud_from_pointer(
                                    control,
                                    f32::from(event.position.x),
                                    window,
                                    cx,
                                );
                            }
                        }),
                    ),
            )
            .into_any_element()
    }

    fn render_hud_lab(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let styles = [
            (
                "A",
                "Moving light",
                "A line-free area light travels around the orb.",
            ),
            (
                "B",
                "Meridians",
                "Highlights wrap around the sphere instead of crossing it.",
            ),
            (
                "C",
                "Ribbons",
                "Curved bands retained for comparison and tuning.",
            ),
        ];
        let style_cards =
            styles
                .into_iter()
                .enumerate()
                .map(|(index, (key, name, description))| {
                    let selected = self.hud_tuning.style as usize == index;
                    div()
                        .id(("hud-style", index))
                        .w(px(190.0))
                        .p_3()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .rounded(px(PANEL_RADIUS))
                        .border_1()
                        .border_color(if selected { rgb(ACCENT) } else { tone(LINE) })
                        .bg(tone(if selected { ACCENT_SURFACE } else { SURFACE }))
                        .hover(|card| card.bg(tone(SURFACE_HOVER)))
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(rgb(ACCENT_SOFT))
                                .child(key),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(name),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(rgb(MUTED))
                                .child(description),
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.select_hud_style(index, cx)),
                        )
                });
        let state_button = |state, label: &'static str, index: usize| {
            segmented_item(self.hud_demo == state)
                .id(("hud-state", index))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.hud_demo = state;
                    this.apply_hud_lab();
                    cx.notify();
                }))
        };
        let queue_buttons = (0..=3).map(|count| {
            segmented_item(self.hud_queued == count)
                .id(("hud-queue", count))
                .child(count.to_string())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.hud_queued = count;
                    this.apply_hud_lab();
                    cx.notify();
                }))
        });
        let preset = self.hud_preset();
        let copied = self.hud_copied;

        div()
            .size_full()
            .flex()
            .flex_col()
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.hud_dragging = None;
                }),
            )
            .child(pane_header_with_action(
                "HUD Lab",
                Some(
                    glyph_button(
                        if copied { Glyph::Check } else { Glyph::Copy },
                        if copied { "Copied" } else { "Copy preset" },
                    )
                    .id("copy-hud-preset")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Ok(mut clipboard) = arboard::Clipboard::new() {
                            let _ = clipboard.set_text(this.hud_preset());
                            this.hud_copied = true;
                            cx.notify();
                        }
                    }))
                    .into_any_element(),
                ),
            ))
            .child(
                pane_body().child(
                    div()
                        .id("hud-lab-scroll")
                        .flex_1()
                        .overflow_y_scroll()
                        .px_8()
                        .py_6()
                        .child(
                            div().w_full().flex().justify_center().child(
                                pane_content()
                                    .gap_6()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_4()
                                            .child(segmented_control().children([
                                                state_button(
                                                    HudDemoState::Recording,
                                                    "Recording",
                                                    0,
                                                ),
                                                state_button(
                                                    HudDemoState::Transcribing,
                                                    "Transcribing",
                                                    1,
                                                ),
                                                state_button(
                                                    HudDemoState::Processing,
                                                    "Processing",
                                                    2,
                                                ),
                                            ]))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(
                                                        div()
                                                            .text_size(px(11.0))
                                                            .text_color(rgb(MUTED))
                                                            .child("Queued"),
                                                    )
                                                    .child(
                                                        segmented_control().children(queue_buttons),
                                                    ),
                                            ),
                                    )
                                    .child(div().flex().gap_3().children(style_cards))
                                    .child(div().flex().child(
                                        div().flex().flex_col().gap_4().children([
                                            self.render_hud_slider(
                                                HudControl::LineCount,
                                                "Line count",
                                                cx,
                                            ),
                                            self.render_hud_slider(
                                                HudControl::Curvature,
                                                "Curvature",
                                                cx,
                                            ),
                                            self.render_hud_slider(HudControl::Speed, "Speed", cx),
                                            self.render_hud_slider(
                                                HudControl::Blur,
                                                "Highlight blur",
                                                cx,
                                            ),
                                            self.render_hud_slider(
                                                HudControl::Glow,
                                                "Line glow",
                                                cx,
                                            ),
                                            self.render_hud_slider(
                                                HudControl::Depth,
                                                "Sphere depth",
                                                cx,
                                            ),
                                            self.render_hud_slider(
                                                HudControl::LightAngle,
                                                "Light angle",
                                                cx,
                                            ),
                                            self.render_hud_slider(
                                                HudControl::Outline,
                                                "Sphere outline",
                                                cx,
                                            ),
                                        ]),
                                    ))
                                    .child(
                                        div()
                                            .p_3()
                                            .rounded(px(PANEL_RADIUS))
                                            .border_1()
                                            .border_color(tone(LINE))
                                            .bg(tone(SURFACE))
                                            .font_family("SF Mono")
                                            .text_size(px(10.0))
                                            .text_color(rgb(TEXT_SOFT))
                                            .child(preset),
                                    ),
                            ),
                        ),
                ),
            )
            .into_any_element()
    }
}

fn application_catalog_load_needed(
    preview: bool,
    catalog: &ApplicationCatalogState,
    receiver_pending: bool,
) -> bool {
    !preview && matches!(catalog, ApplicationCatalogState::Loading) && !receiver_pending
}

impl Drop for AppWindow {
    fn drop(&mut self) {
        if !self.preview
            && self.settings_dirty
            && let Err(error) = self.settings_candidate().save()
        {
            tracing::error!(%error, "could not flush app settings while closing window");
        }
        if !self.preview {
            crate::app_settings::set_hotkey_capture_active(false);
            crate::app_settings::set_dock_icon_visible(crate::app_settings::dock_icon_visible(
                self.settings.show_dock_icon,
                crate::status_item::installed(),
            ));
        }
    }
}

impl TranscriptionPickerDelegate for AppWindow {
    fn cancel_transcription_preparation(&mut self) {
        self.cancel_transcription_download();
    }

    fn choose_transcription_model(
        &mut self,
        model: TranscriptionModelId,
        language: String,
        cx: &mut Context<Self>,
    ) {
        AppWindow::choose_transcription_model(self, definition(model), language, cx);
    }

    fn delete_transcription_model(&mut self, model: TranscriptionModelId, _cx: &mut Context<Self>) {
        AppWindow::delete_transcription_model(self, definition(model));
    }

    fn dismiss_transcription_picker(&mut self, cx: &mut Context<Self>) {
        AppWindow::dismiss_transcription_picker(self, cx);
    }

    fn select_transcription_language(&mut self, language: String, cx: &mut Context<Self>) {
        if self.transcription_picker_language.as_deref() != Some(&language) {
            self.cancel_transcription_download();
            self.transcription_picker_language = Some(language);
            self.clear_transcription_error();
            cx.notify();
        }
    }
}

impl AppWindow {
    fn render_pane(
        &mut self,
        pane: Pane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match pane {
            Pane::HudLab => self.render_hud_lab(cx),
            Pane::Meetings => self.render_meetings(window, cx),
            Pane::Commands => self.render_commands(window, cx),
            Pane::Dictionary | Pane::Snippets => self.render_dictionary(window, cx),
            Pane::Transforms => self.render_transforms(window, cx),
            Pane::Typing => self.render_typing(window, cx),
            Pane::Activity => self.render_activity(cx),
            Pane::History => self.render_history(window, cx),
            Pane::Modes => self.render_modes(window, cx),
            Pane::Settings => self.render_settings(window, cx),
            Pane::Advanced => self.render_advanced(window, cx),
            Pane::General => self.render_general(window, cx),
            Pane::Appearance => self.render_appearance(window, cx),
            Pane::Sounds => self.render_sounds(window, cx),
            Pane::Profile => self.render_profile(window, cx),
            Pane::Home => self.render_home(window, cx),
            Pane::Account => self.render_account(),
        }
    }
}

impl Render for AppWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::desktop_ui::apply_theme(self.settings.theme, window.appearance());
        let model_notice = self.render_model_notice(cx);
        let content = self.render_pane(self.main_pane, window, cx);
        let settings_sheet = self.pane.is_sheet().then(|| {
            let body = self.render_pane(self.pane, window, cx);
            self.render_settings_sheet(body, window.viewport_size(), cx)
        });
        let transcription_picker = self
            .transcription_picker_language
            .clone()
            .map(|language| self.render_transcription_picker(&language, cx));
        let setup = self.setup_visible.then(|| self.render_setup(cx));
        let mode_context_menu = (self.pane == Pane::Modes)
            .then(|| self.render_mode_context_menu(cx))
            .flatten();
        window_frame()
            .track_focus(&self.window_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key != "escape" {
                    return;
                }
                if this.history_retention_open {
                    this.history_retention_open = false;
                    cx.stop_propagation();
                    cx.notify();
                } else if this.mode_context_menu.take().is_some()
                    || this.pending_microphone_policy.take().is_some()
                {
                    cx.stop_propagation();
                    cx.notify();
                } else if this.transcription_picker_language.is_some() {
                    cx.stop_propagation();
                    this.dismiss_transcription_picker(cx);
                } else if this.shows_detail(this.pane) {
                    cx.stop_propagation();
                    this.close_detail(cx);
                } else if this.pane.is_sheet() {
                    cx.stop_propagation();
                    this.close_settings_sheet(cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    let help_was_open = std::mem::take(&mut this.help_menu_open);
                    if this.mode_context_menu.take().is_some() || help_was_open {
                        cx.notify();
                    }
                }),
            )
            // The page is drawn over the title bar, so a double-click there reaches Hello, not
            // macOS. Do what the Mac is set to do (Zoom unless changed in Desktop & Dock).
            .on_mouse_down(MouseButton::Left, |event: &MouseDownEvent, window, _| {
                if event.click_count == 2 && event.position.y < px(TITLE_BAR_HEIGHT) {
                    window.titlebar_double_click();
                }
            })
            .on_action(|_: &CloseWindow, window, _| window.remove_window())
            .on_action(|_: &MinimizeWindow, window, _| window.minimize_window())
            .on_action(|_: &ZoomWindow, window, _| window.zoom_window())
            .on_action(|_: &ToggleFullscreen, window, _| window.toggle_fullscreen())
            .on_action(cx.listener(|this, _: &ShowSettings, window, cx| {
                this.select_pane(Pane::Settings, cx);
                window.activate_window();
            }))
            .on_action(cx.listener(|this, _: &ShowModes, window, cx| {
                this.select_pane(Pane::Modes, cx);
                window.activate_window();
            }))
            .on_action(cx.listener(|this, _: &ShowCommands, window, cx| {
                this.select_pane(Pane::Commands, cx);
                window.activate_window();
            }))
            .on_action(cx.listener(|this, _: &StartMeetingNotes, window, cx| {
                this.select_pane(Pane::Meetings, cx);
                if meeting::active(&this.meetings).is_none() {
                    this.start_meeting_notes(cx);
                }
                window.activate_window();
            }))
            .on_action(cx.listener(|this, _: &StopMeetingNotes, _, cx| {
                if meeting::active(&this.meetings)
                    .is_some_and(|meeting| meeting.status == MeetingStatus::Recording)
                {
                    this.meeting_stop_pending = true;
                    if let Err(error) = this.meeting_requests.try_send(MeetingRequest::Stop) {
                        this.meeting_stop_pending = false;
                        log_meeting_request_error(error);
                    }
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleMeetingDetection, _, cx| {
                let enabled = !this.settings.notetaker.detect_meetings;
                this.set_meeting_detection(enabled, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowDictionary, window, cx| {
                this.select_pane(Pane::Dictionary, cx);
                window.activate_window();
            }))
            .on_action(cx.listener(|this, _: &ShowTyping, window, cx| {
                this.select_pane(Pane::Typing, cx);
                window.activate_window();
            }))
            .on_action(cx.listener(|this, _: &ShowNotetaker, window, cx| {
                this.select_pane(Pane::Meetings, cx);
                window.activate_window();
            }))
            .on_action(cx.listener(|this, _: &ShowHistory, window, cx| {
                this.select_pane(Pane::History, cx);
                window.activate_window();
            }))
            .on_action(cx.listener(|this, _: &ShowAppearance, window, cx| {
                this.select_pane(Pane::Appearance, cx);
                window.activate_window();
            }))
            .on_action(cx.listener(|this, _: &ShowGeneral, window, cx| {
                this.select_pane(Pane::General, cx);
                window.activate_window();
            }))
            .on_action(cx.listener(|this, _: &ShowSounds, window, cx| {
                this.select_pane(Pane::Sounds, cx);
                window.activate_window();
            }))
            .on_action(cx.listener(|this, _: &ShowHome, window, cx| {
                this.select_pane(Pane::Home, cx);
                window.activate_window();
            }))
            .on_action(cx.listener(|this, _: &ShowProfile, window, cx| {
                this.select_pane(Pane::Profile, cx);
                window.activate_window();
            }))
            .on_action(cx.listener(|this, _: &IndicatorStyleClassic, _, cx| {
                this.set_indicator_style(IndicatorStyle::Classic, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorStyleWave, _, cx| {
                this.set_indicator_style(IndicatorStyle::Wave, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorStyleOrb, _, cx| {
                this.set_indicator_style(IndicatorStyle::Orb, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorStyleLine, _, cx| {
                this.set_indicator_style(IndicatorStyle::Line, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorStyleDots, _, cx| {
                this.set_indicator_style(IndicatorStyle::Dots, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorStylePulse, _, cx| {
                this.set_indicator_style(IndicatorStyle::Pulse, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorStyleEqualizer, _, cx| {
                this.set_indicator_style(IndicatorStyle::Equalizer, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorStyleSpectrum, _, cx| {
                this.set_indicator_style(IndicatorStyle::Spectrum, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorStyleTwin, _, cx| {
                this.set_indicator_style(IndicatorStyle::Twin, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorStyleMeter, _, cx| {
                this.set_indicator_style(IndicatorStyle::Meter, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorStylePixels, _, cx| {
                this.set_indicator_style(IndicatorStyle::Pixels, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorStyleRipple, _, cx| {
                this.set_indicator_style(IndicatorStyle::Ripple, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorStyleHalo, _, cx| {
                this.set_indicator_style(IndicatorStyle::Halo, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorStyleBlob, _, cx| {
                this.set_indicator_style(IndicatorStyle::Blob, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorStyleComet, _, cx| {
                this.set_indicator_style(IndicatorStyle::Comet, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorStyleDot, _, cx| {
                this.set_indicator_style(IndicatorStyle::Dot, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorStyleAurora, _, cx| {
                this.set_indicator_style(IndicatorStyle::Aurora, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorAlignLeft, _, cx| {
                this.set_indicator_alignment(IndicatorAlignment::Left, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorAlignCenter, _, cx| {
                this.set_indicator_alignment(IndicatorAlignment::Center, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorAlignRight, _, cx| {
                this.set_indicator_alignment(IndicatorAlignment::Right, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorAtTop, _, cx| {
                this.set_indicator_position(IndicatorPosition::Top, cx)
            }))
            .on_action(cx.listener(|this, _: &IndicatorAtBottom, _, cx| {
                this.set_indicator_position(IndicatorPosition::Bottom, cx)
            }))
            .on_action(cx.listener(|this, _: &LanguageAuto, _, cx| {
                this.choose_language(LanguageRouting::Auto, cx)
            }))
            .on_action(cx.listener(|this, _: &LanguageEnglish, _, cx| {
                this.choose_language(LanguageRouting::Main, cx)
            }))
            .on_action(cx.listener(|this, _: &LanguageBangla, _, cx| {
                this.choose_language(LanguageRouting::Second, cx)
            }))
            .child(self.render_navigation(cx))
            .children(self.render_history_undo(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .mt(px(PAGE_TOP))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .children(model_notice)
                    .when_some(self.settings_load_error.clone(), |column, error| {
                        column.child(
                            div()
                                .px_5()
                                .py_2()
                                .debug_selector(|| "settings-error".into())
                                .child(error_message("Settings error:", error)),
                        )
                    })
                    .child(div().flex_1().min_h_0().child(content)),
            )
            .children(settings_sheet)
            .children(setup)
            .children(transcription_picker)
            .children(mode_context_menu)
    }
}

/// Deterministic retained-history fixtures for the History pane preview.
/// Two finished sample meetings in a temporary folder, the newest with a summary.
fn preview_meetings() -> Option<()> {
    let root = std::env::temp_dir().join(format!("hello-meetings-preview-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).ok()?;
    let now = crate::history::now_ms();
    let samples: [(&str, &str, u64, u64, &[(&str, u64, &str)], bool); 2] = [
        (
            "preview-pricing",
            "Pricing review",
            now - 2 * 60 * 60 * 1_000,
            31 * 60 * 1_000,
            &[
                (
                    "microphone",
                    0,
                    "Let's settle the price for the team plan today.",
                ),
                (
                    "system",
                    6_000,
                    "I think eight dollars a seat is fair if we keep the free tier.",
                ),
                (
                    "microphone",
                    15_000,
                    "Agreed. Rina, can you update the pricing page by Friday?",
                ),
                (
                    "system",
                    22_000,
                    "Yes, I'll have it ready Thursday so we can review it.",
                ),
            ],
            true,
        ),
        (
            "preview-untitled",
            "Untitled meeting",
            now - 27 * 60 * 60 * 1_000,
            12 * 60 * 1_000,
            &[
                ("microphone", 0, "Quick check on the launch video."),
                (
                    "system",
                    5_000,
                    "The voice-over is done, only the music is left.",
                ),
            ],
            false,
        ),
    ];
    for (id, title, created, length, lines, summarized) in samples {
        let directory = root.join(id);
        std::fs::create_dir_all(&directory).ok()?;
        let track = serde_json::json!({
            "file": "audio.wav", "sample_rate": null, "first_pts_us": null,
            "last_pts_us": null, "first_arrival_us": null, "samples": 0, "dropped_packets": 0
        });
        let cut_off = summarized && std::env::var_os("HELLO_PREVIEW_CUT_OFF").is_some();
        let manifest = serde_json::json!({
            "schema_version": 1, "id": id, "title": title,
            "status": if cut_off { "interrupted" } else { "complete" },
            "created_at_ms": created, "ended_at_ms": created + length, "duration_ms": length,
            "system": track, "microphone": track, "audio_removed": !cut_off
        });
        std::fs::write(directory.join("manifest.json"), manifest.to_string()).ok()?;
        let details = serde_json::json!({"platform": "Google Meet", "updated_at_ms": created});
        std::fs::write(directory.join("details.json"), details.to_string()).ok()?;
        if cut_off {
            std::fs::write(directory.join("audio.wav"), [0; 4_096]).ok()?;
            continue;
        }
        let mut ndjson = String::new();
        let mut markdown = format!("# {title}\n\n");
        for (source, start, text) in lines.iter() {
            ndjson.push_str(
                &serde_json::json!({
                    "source": source, "start_ms": start, "end_ms": start + 4_000, "text": text
                })
                .to_string(),
            );
            ndjson.push('\n');
            markdown.push_str(&format!("**{source}**  {text}\n"));
        }
        std::fs::write(directory.join("transcript.ndjson"), ndjson).ok()?;
        std::fs::write(directory.join("transcript.md"), markdown).ok()?;
        if summarized {
            let summary = MeetingSummary {
                title: title.to_string(),
                points: vec![
                    "The team plan will cost $8 a seat.".into(),
                    "The free tier stays as it is.".into(),
                    "The new pricing page will be reviewed on Thursday.".into(),
                ],
                todos: vec!["Rina updates the pricing page by Friday.".into()],
                created_at_ms: now,
            };
            std::fs::write(
                directory.join("summary.json"),
                serde_json::to_vec_pretty(&summary).ok()?,
            )
            .ok()?;
        }
    }
    meeting::use_preview_root(root);
    Some(())
}

fn preview_history() -> Option<History> {
    use crate::history::{HistoryDraft, HistoryProcessing, HistoryStore, now_ms};
    let directory =
        std::env::temp_dir().join(format!("hello-history-preview-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).ok()?;
    // `HELLO_PREVIEW_ACTIVITY` fills five months of made-up dictations for Insights.
    let activity = std::env::var_os("HELLO_PREVIEW_ACTIVITY").is_some();
    let mut store = HistoryStore::open(
        directory.join("history.json"),
        if activity {
            HistoryRetention::Forever
        } else {
            HistoryRetention::Week
        },
        now_ms(),
    );
    let now = now_ms();
    if activity {
        let apps = [
            "Notes",
            "Messages",
            "Safari",
            "Mail",
            "TextEdit",
            "Reminders",
        ];
        let mut seed: u64 = 7;
        let mut next = move |range: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % range
        };
        for days_ago in 1..150_u64 {
            // Quieter weekends and a few days off.
            if next(10) < 3 {
                continue;
            }
            for _ in 0..1 + next(14) {
                let words = 4 + next(40) as usize;
                let text = vec!["word"; words].join(" ");
                let _ = store.record(
                    HistoryDraft {
                        kind: HistoryKind::Dictation,
                        raw_text: text.clone(),
                        final_text: text,
                        application: Some(apps[next(apps.len() as u64) as usize].into()),
                        processing: None,
                        audio_ms: 400 * words as u64,
                        inference_ms: 200,
                        total_ms: 700 + next(900),
                    },
                    now.saturating_sub(days_ago * 86_400_000 + next(36_000_000)),
                );
            }
        }
    }
    let fixtures = [
        (
            26 * 60 * 60 * 1_000,
            HistoryKind::Dictation,
            "so um the parser needs a retry when the socket drops",
            "The parser needs a retry when the socket drops.",
            Some("Xcode"),
            Some(("Work notes", 940)),
        ),
        (
            3 * 60 * 60 * 1_000,
            HistoryKind::Send,
            "sounds good shipping it after lunch",
            "Sounds good — shipping it after lunch.",
            Some("Slack"),
            Some(("Messages", 610)),
        ),
        (
            50 * 60 * 1_000,
            HistoryKind::Dictation,
            "ami kal meeting e thakbo na but uh send me the notes",
            "আমি কাল মিটিংয়ে থাকব না, but send me the notes.",
            Some("WhatsApp"),
            Some(("AI polish", 820)),
        ),
        (
            20 * 60 * 1_000,
            HistoryKind::Dictation,
            "add a test for the streak calendar please",
            "Add a test for the streak calendar, please.",
            Some("Claude"),
            Some(("AI polish", 540)),
        ),
        (
            4 * 60 * 1_000,
            HistoryKind::Dictation,
            "so um remember to publish the appcast after validating the artifact and uh \
             double check that the release notes mention the new capture placeholders \
             before anyone downloads it",
            "Remember to publish the appcast after validating the artifact, and double-check \
             that the release notes mention the new capture placeholders before anyone \
             downloads it.",
            Some("Messages"),
            None,
        ),
    ];
    for (age_ms, kind, raw, final_text, application, processing) in fixtures {
        let _ = store.record(
            HistoryDraft {
                kind,
                raw_text: raw.into(),
                final_text: final_text.into(),
                application: application.map(Into::into),
                processing: processing.map(|(profile, latency_ms)| HistoryProcessing {
                    profile: profile.into(),
                    latency_ms,
                    fallback: None,
                }),
                audio_ms: 2_800,
                inference_ms: 96,
                total_ms: 3_400,
            },
            now.saturating_sub(age_ms),
        );
    }
    Some(History::new(store))
}

/// The note above Quit Hello on General: ⌘Q only closes the window, so it says
/// where to open Hello again.
fn background_quit_text(show_menu_bar_icon: bool, show_dock_icon: bool) -> &'static str {
    if show_menu_bar_icon {
        "Hello keeps running in the background, and ⌘Q only closes this window, so your shortcut keeps working. Open it again from the menu bar icon."
    } else if show_dock_icon {
        "Hello keeps running in the background, and ⌘Q only closes this window, so your shortcut keeps working. Open it again from the Dock."
    } else {
        "Hello runs quietly in the background, and ⌘Q only closes this window. To open it again, launch Hello from Applications or Spotlight."
    }
}

fn hotkey_idle_width(keycap_count: usize) -> f32 {
    // The padding, the gap and the pencil.
    40.0 + hotkey_keycaps_width(keycap_count)
}

const fn hotkey_kind_index(kind: HotkeyKind) -> usize {
    match kind {
        HotkeyKind::Dictation => 0,
        HotkeyKind::PasteLast => 1,
        HotkeyKind::MeetingNotes => 2,
    }
}

const fn hotkey_side_index(side: ModifierSide) -> usize {
    match side {
        ModifierSide::Left => 0,
        ModifierSide::Either => 1,
        ModifierSide::Right => 2,
    }
}

fn standalone_modifier_side(binding: &HotkeyBinding) -> Option<ModifierSide> {
    if binding.key.is_some() || binding.modifiers.count() != 1 {
        return None;
    }
    binding
        .modifiers
        .control
        .or(binding.modifiers.option)
        .or(binding.modifiers.shift)
        .or(binding.modifiers.command)
}

fn set_standalone_modifier_side(binding: &mut HotkeyBinding, side: ModifierSide) {
    if standalone_modifier_side(binding).is_none() {
        return;
    }
    if binding.modifiers.control.is_some() {
        binding.modifiers.control = Some(side);
    } else if binding.modifiers.option.is_some() {
        binding.modifiers.option = Some(side);
    } else if binding.modifiers.shift.is_some() {
        binding.modifiers.shift = Some(side);
    } else if binding.modifiers.command.is_some() {
        binding.modifiers.command = Some(side);
    }
}

/// What a preview shows under the shortcuts with `HELLO_PREVIEW_SHORTCUT_CLASHES`.
fn sample_shortcut_clashes() -> [Vec<crate::shortcut_clashes::Clash>; 3] {
    use crate::shortcut_clashes::Clash;
    [
        Vec::new(),
        vec![Clash {
            owner: "Safari".into(),
            action: "Edit \u{203a} Paste and Match Style".into(),
        }],
        vec![
            Clash {
                owner: "macOS".into(),
                action: "Copy picture of selected area to the clipboard".into(),
            },
            Clash {
                owner: "Notes".into(),
                action: "Format \u{203a} Checklist".into(),
            },
        ],
    ]
}

/// Plain lines naming what else uses a shortcut: one for macOS, one for open apps.
fn shortcut_clash_lines(clashes: &[crate::shortcut_clashes::Clash]) -> Vec<String> {
    let mut lines = Vec::new();
    let macos: Vec<&str> = clashes
        .iter()
        .filter(|clash| clash.is_macos())
        .map(|clash| clash.action.as_str())
        .collect();
    if let Some(first) = macos.first() {
        let more = match macos.len() {
            1 => String::new(),
            2 => " and one more".into(),
            n => format!(" and {} more", n - 1),
        };
        lines.push(format!(
            "macOS also uses these keys for \u{201c}{first}\u{201d}{more}, and may act on them first. Change one in System Settings \u{203a} Keyboard."
        ));
    }
    let apps: Vec<_> = clashes.iter().filter(|clash| !clash.is_macos()).collect();
    if let Some(first) = apps.first() {
        let more = match apps.len() {
            1 => String::new(),
            2 => format!(" and {}", apps[1].owner),
            n => format!(" and {} other apps", n - 1),
        };
        lines.push(format!(
            "Also a shortcut in {} ({}){more}.",
            first.owner, first.action
        ));
    }
    lines
}

/// The Hello shortcut that already uses `binding`, as the message to show, or `None`.
fn hotkey_binding_conflicts(
    settings: &AppSettings,
    kind: HotkeyKind,
    binding: &HotkeyBinding,
) -> Option<&'static str> {
    let mut others: Vec<(&'static str, HotkeyBinding)> = Vec::new();
    if kind != HotkeyKind::Dictation {
        others.push(("Used by Dictation", settings.dictation_hotkey.clone()));
    }
    if kind != HotkeyKind::PasteLast
        && let Some(paste) = &settings.paste_last_hotkey
    {
        others.push(("Used by Paste last dictation", paste.clone()));
    }
    if kind != HotkeyKind::MeetingNotes
        && let Some(meeting) = &settings.meeting_notes_hotkey
    {
        others.push(("Used by Take notes", meeting.clone()));
    }
    if crate::DEVELOPER_FEATURES_ENABLED {
        others.push((
            "Used by Paste meeting notes",
            HotkeyBinding::paste_meeting_default(),
        ));
    }
    if let Some((used_by, _)) = others
        .into_iter()
        .find(|(_, other)| crate::app_settings::hotkey_conflicts(binding, [other.clone()]))
    {
        return Some(used_by);
    }
    // ⌥1 to ⌥9 belong to Transforms while they are on.
    let option_alone = HotkeyModifiers {
        option: Some(ModifierSide::Either),
        ..Default::default()
    };
    (settings.transforms.enabled
        && binding.modifiers.without_side_constraints() == option_alone
        && binding
            .key
            .as_ref()
            .is_some_and(|key| crate::transforms::slot_for_key(key.code).is_some()))
    .then_some("Used by Transforms")
}

fn hotkey_binding(settings: &AppSettings, kind: HotkeyKind) -> Option<&HotkeyBinding> {
    match kind {
        HotkeyKind::Dictation => Some(&settings.dictation_hotkey),
        HotkeyKind::PasteLast => settings.paste_last_hotkey.as_ref(),
        HotkeyKind::MeetingNotes => settings.meeting_notes_hotkey.as_ref(),
    }
}

fn hotkey_side_binding(
    settings: &AppSettings,
    kind: HotkeyKind,
    side: ModifierSide,
) -> Option<HotkeyBinding> {
    let mut binding = hotkey_binding(settings, kind)?.clone();
    standalone_modifier_side(&binding)?;
    set_standalone_modifier_side(&mut binding, side);
    hotkey_binding_conflicts(settings, kind, &binding)
        .is_none()
        .then_some(binding)
}

fn hotkey_control_width(active: bool, idle_width: f32, animated_width: f32) -> f32 {
    if active { animated_width } else { idle_width }
}

fn hotkey_control_intensity(active: bool, intensity: f32) -> f32 {
    if active { intensity } else { 0.0 }
}

fn hotkey_capture_width(keycap_count: usize) -> f32 {
    if keycap_count == 0 {
        180.0
    } else {
        236.0 + hotkey_keycaps_width(keycap_count)
    }
}

fn hotkey_saved_width(keycap_count: usize) -> f32 {
    (53.0 + hotkey_keycaps_width(keycap_count)).max(HOTKEY_MIN_WIDTH)
}

fn hotkey_keycaps_width(keycap_count: usize) -> f32 {
    if keycap_count == 0 {
        0.0
    } else {
        34.0 * keycap_count as f32 + 3.0 * keycap_count.saturating_sub(1) as f32
    }
}

fn recording_audio_index(behavior: RecordingAudioBehavior) -> usize {
    match behavior {
        RecordingAudioBehavior::Mute => 0,
        RecordingAudioBehavior::PauseMedia => 1,
        RecordingAudioBehavior::DoNothing => 2,
    }
}

/// Every setting the sidebar search can find, in sidebar order.
const SETTINGS_INDEX: &[SearchEntry<Pane>] = &[
    SearchEntry {
        title: "Launch at login",
        page: Pane::General,
        keywords: "startup start open automatically boot login",
    },
    SearchEntry {
        title: "Show menu bar icon",
        page: Pane::General,
        keywords: "menu bar status icon tray",
    },
    SearchEntry {
        title: "Show Dock icon",
        page: Pane::General,
        keywords: "dock icon hide",
    },
    SearchEntry {
        title: "Quit Hello",
        page: Pane::General,
        keywords: "quit exit close stop background running",
    },
    SearchEntry {
        title: "Check for updates",
        page: Pane::General,
        keywords: "update version upgrade about new",
    },
    SearchEntry {
        title: "Speech model",
        page: Pane::Settings,
        keywords: "local transcription model parakeet whisper download english language",
    },
    SearchEntry {
        title: "Microphone",
        page: Pane::Settings,
        keywords: "mic input device headset airpods audio",
    },
    SearchEntry {
        title: "Recognition hints",
        page: Pane::Settings,
        keywords: "names terms vocabulary spelling hints",
    },
    SearchEntry {
        title: "Bangla + English",
        page: Pane::Settings,
        keywords: "bangla bengali language mixed bilingual two languages",
    },
    SearchEntry {
        title: "Language",
        page: Pane::Settings,
        keywords: "auto detect detector language",
    },
    SearchEntry {
        title: "Dictation shortcut",
        page: Pane::Settings,
        keywords: "hotkey shortcut key option fn hold keyboard",
    },
    SearchEntry {
        title: "Hands-free",
        page: Pane::Settings,
        keywords: "hands free lock double tap continuous",
    },
    SearchEntry {
        title: "Paste last dictation",
        page: Pane::Settings,
        keywords: "repaste paste again last shortcut",
    },
    SearchEntry {
        title: "Learn from your fixes",
        page: Pane::Advanced,
        keywords: "learn corrections edits dictionary names spelling automatic",
    },
    SearchEntry {
        title: "Names on screen",
        page: Pane::Advanced,
        keywords: "screen names context window spelling hints",
    },
    SearchEntry {
        title: "Take notes shortcut",
        page: Pane::Settings,
        keywords: "meeting notetaker shortcut start stop record option m",
    },
    SearchEntry {
        title: "While dictating",
        page: Pane::Settings,
        keywords: "mute pause music media audio volume",
    },
    SearchEntry {
        title: "Remove filler words",
        page: Pane::Advanced,
        keywords: "um uh erm fillers clean smart editing",
    },
    SearchEntry {
        title: "Scratch that",
        page: Pane::Advanced,
        keywords: "delete undo sentence smart editing",
    },
    SearchEntry {
        title: "Spoken line breaks",
        page: Pane::Advanced,
        keywords: "new line paragraph enter smart editing",
    },
    SearchEntry {
        title: "Numbered lists",
        page: Pane::Advanced,
        keywords: "list number bullet smart editing",
    },
    SearchEntry {
        title: "End with a full stop",
        page: Pane::Advanced,
        keywords: "period punctuation dot smart editing",
    },
    SearchEntry {
        title: "Press enter by voice",
        page: Pane::Advanced,
        keywords: "press enter return send submit message smart editing",
    },
    SearchEntry {
        title: "Bangla full stop",
        page: Pane::Advanced,
        keywords: "dari danda punctuation bengali",
    },
    SearchEntry {
        title: "Numbers in Bangla",
        page: Pane::Advanced,
        keywords: "digits numerals bengali",
    },
    SearchEntry {
        title: "Help tune Bangla",
        page: Pane::Settings,
        keywords: "samples recordings improve accuracy bengali",
    },
    SearchEntry {
        title: "Dictionary words",
        page: Pane::Dictionary,
        keywords: "words names terms spelling custom vocabulary add word",
    },
    SearchEntry {
        title: "Snippets",
        page: Pane::Snippets,
        keywords: "snippet text expansion phrase address signature sign off",
    },
    SearchEntry {
        title: "Transforms",
        page: Pane::Transforms,
        keywords: "rewrite selected text shorter formal translate writing option number",
    },
    SearchEntry {
        title: "Modes",
        page: Pane::Modes,
        keywords: "per app style replacements transformations rules text rules mode",
    },
    SearchEntry {
        title: "Microphone mode",
        page: Pane::Advanced,
        keywords: "keep ready release idle microphone open",
    },
    SearchEntry {
        title: "Voice commands",
        page: Pane::Commands,
        keywords: "commands voice control send stop personal",
    },
    SearchEntry {
        title: "Suggest while typing",
        page: Pane::Typing,
        keywords: "autocomplete prediction tab suggestions hello type",
    },
    SearchEntry {
        title: "Check grammar",
        page: Pane::Typing,
        keywords: "grammar spelling mistakes proofread fix correct english",
    },
    SearchEntry {
        title: "Finish my sentence",
        page: Pane::Typing,
        keywords: "complete sentence phrase autocomplete ai option tab",
    },
    SearchEntry {
        title: "Learn from what you type",
        page: Pane::Typing,
        keywords: "learning privacy words typing",
    },
    SearchEntry {
        title: "Forget everything",
        page: Pane::Typing,
        keywords: "reset clear learned data delete typing",
    },
    SearchEntry {
        title: "Detect meetings",
        page: Pane::Meetings,
        keywords: "meeting zoom teams meet call record notes notetaker",
    },
    SearchEntry {
        title: "Keep audio",
        page: Pane::Meetings,
        keywords: "audio recordings retention days storage meeting",
    },
    SearchEntry {
        title: "Use Calendar",
        page: Pane::Meetings,
        keywords: "calendar events attendees invites meeting",
    },
    SearchEntry {
        title: "Tell speakers apart",
        page: Pane::Meetings,
        keywords: "speakers voices who spoke meeting",
    },
    SearchEntry {
        title: "Take notes",
        page: Pane::Meetings,
        keywords: "record meeting start notes notetaker",
    },
    SearchEntry {
        title: "History",
        page: Pane::History,
        keywords: "past dictations transcripts search copy",
    },
    SearchEntry {
        title: "Keep history",
        page: Pane::History,
        keywords: "retention days delete clear privacy history",
    },
    SearchEntry {
        title: "Use AI polish",
        page: Pane::Settings,
        keywords: "ai polish clean up tidy rewrite grammar fillers punctuation model llm",
    },
    SearchEntry {
        title: "Keep the AI ready",
        page: Pane::Settings,
        keywords: "ai polish keep loaded memory unload model ready faster speed wait",
    },
    SearchEntry {
        title: "Share with AI apps",
        page: Pane::General,
        keywords: "mcp ai apps assistant connect notes meetings dictations share",
    },
    SearchEntry {
        title: "Theme",
        page: Pane::Appearance,
        keywords: "dark light auto mode colours colors appearance",
    },
    SearchEntry {
        title: "Indicator position",
        page: Pane::Appearance,
        keywords: "top bottom left right center place screen hud",
    },
    SearchEntry {
        title: "Indicator style",
        page: Pane::Appearance,
        keywords: "wave orb line dots pulse classic hud animation",
    },
    SearchEntry {
        title: "Sound volume",
        page: Pane::Sounds,
        keywords: "volume loud quiet mute tones sound",
    },
    SearchEntry {
        title: "Dictation sounds",
        page: Pane::Sounds,
        keywords: "sound theme chime glass marimba pop arcade classic soft",
    },
    SearchEntry {
        title: "Display name",
        page: Pane::Account,
        keywords: "name profile account",
    },
];

const SMART_EDITING_ROWS: [(&str, &str); 7] = [
    ("Remove filler words", "Drop um, uh, and erm from dictation"),
    (
        "Scratch that",
        "Say \u{201c}scratch that\u{201d} to delete the sentence before it",
    ),
    (
        "Spoken line breaks",
        "Say \u{201c}new line\u{201d} or \u{201c}new paragraph\u{201d}",
    ),
    (
        "Numbered lists",
        "Say \u{201c}number one\u{2026} number two\u{2026}\u{201d} to make a list",
    ),
    (
        "End with a full stop",
        "Add a full stop when you stop mid-sentence",
    ),
    (
        "Bangla full stop",
        "Write \u{0964} instead of a full stop after Bangla",
    ),
    (
        "Press enter by voice",
        "End with \u{201c}press enter\u{201d} to paste and press Return, for example to send a chat message",
    ),
];

fn smart_editing_flags(options: SmartEditing) -> [bool; SMART_EDITING_ROWS.len()] {
    [
        options.remove_fillers,
        options.scratch_that,
        options.spoken_line_breaks,
        options.numbered_lists,
        options.end_with_period,
        options.bangla_punctuation,
        options.press_enter,
    ]
}

fn smart_editing_with_flags(
    options: SmartEditing,
    flags: [bool; SMART_EDITING_ROWS.len()],
) -> SmartEditing {
    SmartEditing {
        remove_fillers: flags[0],
        scratch_that: flags[1],
        spoken_line_breaks: flags[2],
        numbered_lists: flags[3],
        end_with_period: flags[4],
        bangla_punctuation: flags[5],
        press_enter: flags[6],
        ..options
    }
}

fn polish_length_index(length: crate::polish::PolishLength) -> usize {
    crate::polish::PolishLength::ALL
        .iter()
        .position(|candidate| *candidate == length)
        .unwrap_or(0)
}

fn bangla_digits_index(choice: BanglaDigits) -> usize {
    BanglaDigits::ALL
        .iter()
        .position(|candidate| *candidate == choice)
        .unwrap_or(0)
}

/// Room for the app's icon and name in a History row.
const HISTORY_APP_WIDTH: f32 = 128.0;
/// Apps offered in History's filter menu, most used first.
const HISTORY_FILTER_APPS: usize = 8;
/// How many of the newest dictations Home lists.
const HOME_RECENT_ENTRIES: usize = 30;
/// About how many characters two lines of a History row hold, less what wrapping at words loses.
fn history_preview_chars(width: f32) -> usize {
    ((width / 7.0) * 2.0 - 10.0).max(40.0) as usize
}

/// A History row's text: one line of words, shortened at a word with "…" so the two
/// visible lines never stop in the middle of a word.
fn history_preview(text: &str, limit: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= limit {
        return flat;
    }
    let cut = flat
        .char_indices()
        .nth(limit)
        .map_or(flat.len(), |(index, _)| index);
    let head = &flat[..cut];
    let head = match head.rfind(' ') {
        Some(space) if space > cut / 2 => &head[..space],
        _ => head,
    };
    format!(
        "{}\u{2026}",
        head.trim_end_matches([',', ';', ':', '-', ' '])
    )
}

/// A meeting's transcript file ("**00:12 Name**  words" lines) as "Name: words" lines.
fn transcript_from_markdown(markdown: &str) -> String {
    markdown
        .lines()
        .filter_map(|line| {
            let rest = line.trim().strip_prefix("**")?;
            let (label, text) = rest.split_once("**")?;
            let name = label.split_once(' ').map_or(label, |(_, name)| name).trim();
            let text = text.trim();
            (!text.is_empty()).then(|| format!("{name}: {text}\n"))
        })
        .collect()
}

/// A small icon button for a row's hover bar.
fn hover_icon(id: (&'static str, usize), icon: Glyph, color: u32) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .size(px(26.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .cursor_pointer()
        .hover(|button| button.bg(rgb(0x3a3a40)))
        .child(glyph(icon, 14.0, color))
}

/// Buttons floating at a row's top right that show while the pointer is over the row
/// (`group`), or always when `keep` is set. The row needs `.relative()` and `.group(group)`.
fn hover_bar(group: SharedString, keep: bool) -> Div {
    div()
        .absolute()
        .top(px(6.0))
        .right(px(6.0))
        .p(px(2.0))
        .flex()
        .gap(px(2.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(tone(LINE))
        .bg(rgb(POPOVER))
        .shadow_sm()
        .when(!keep, |bar| {
            bar.invisible().group_hover(group, |style| style.visible())
        })
}

/// A line glyph in pure white, for the dark banners that stay dark in both themes.
fn glyph_white(icon: Glyph, size: f32) -> AnyElement {
    div()
        .size(px(size))
        .flex_none()
        .child(glyph(icon, size, 0xffffff))
        .into_any_element()
}

/// A "working on it" label shaped like a header button.
fn busy_chip(label: &'static str) -> AnyElement {
    icon_chip(glyph(Glyph::Clock, 12.0, 0x98989d), label)
        .h(px(30.0))
        .into_any_element()
}

/// One meeting as a Markdown file: the summary and to-dos (when written), your notes and
/// the transcript.
fn meeting_markdown(
    meeting: &MeetingManifest,
    summary: Option<&MeetingSummary>,
    notes: &str,
    transcript: &str,
) -> String {
    let mut markdown = format!(
        "# {}\n\n{} at {} · {}\n",
        meeting.title,
        history_day_label(meeting.created_at_ms),
        clock_time(meeting.created_at_ms),
        meeting_length_label(meeting_duration(meeting))
    );
    if let Some(summary) = summary {
        if !summary.points.is_empty() {
            markdown.push_str("\n## Summary\n\n");
            for point in &summary.points {
                markdown.push_str(&format!("- {point}\n"));
            }
        }
        if !summary.todos.is_empty() {
            markdown.push_str("\n## To-dos\n\n");
            for todo in &summary.todos {
                markdown.push_str(&format!("- [ ] {todo}\n"));
            }
        }
    }
    if !notes.trim().is_empty() {
        markdown.push_str("\n## My notes\n\n");
        markdown.push_str(notes.trim());
        markdown.push('\n');
    }
    // The transcript file starts with its own "# title" line.
    let body = transcript
        .strip_prefix('#')
        .and_then(|rest| rest.split_once('\n'))
        .map_or(transcript, |(_, body)| body)
        .trim();
    if !body.is_empty() {
        markdown.push_str("\n## Transcript\n\n");
        for line in body.lines().filter(|line| !line.trim().is_empty()) {
            markdown.push_str(line.trim());
            markdown.push_str("\n\n");
        }
    }
    markdown
}

/// A file name for an exported meeting: its title without characters Finder dislikes,
/// then the date.
fn export_file_name(title: &str, created_at_ms: u64) -> String {
    let cleaned: String = title
        .chars()
        .map(|character| match character {
            '/' | ':' | '\\' | '\n' | '\r' | '\t' => ' ',
            other => other,
        })
        .collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned: String = cleaned.chars().take(60).collect();
    let cleaned = if cleaned.is_empty() {
        "Meeting".to_string()
    } else {
        cleaned
    };
    match local_time(created_at_ms) {
        Some(fields) => format!(
            "{cleaned} {:04}-{:02}-{:02}",
            fields.tm_year + 1900,
            fields.tm_mon + 1,
            fields.tm_mday
        ),
        None => cleaned,
    }
}

fn format_duration_ms(ms: u64) -> String {
    if ms >= 1_000 {
        format!("{:.1} s", ms as f64 / 1_000.0)
    } else {
        format!("{ms} ms")
    }
}

/// The local calendar fields for a millisecond timestamp.
fn local_time(timestamp_ms: u64) -> Option<libc::tm> {
    let seconds = (timestamp_ms / 1_000) as libc::time_t;
    // SAFETY: localtime_r only writes into the zeroed struct we own.
    let mut fields: libc::tm = unsafe { std::mem::zeroed() };
    let result = unsafe { libc::localtime_r(&seconds, &mut fields) };
    (!result.is_null()).then_some(fields)
}

fn local_day_number(fields: &libc::tm, timestamp_ms: u64) -> i64 {
    (timestamp_ms / 1_000) as i64 + fields.tm_gmtoff as i64
}

/// "Today", "Yesterday", a weekday within the last week, else a date.
fn history_day_label(timestamp_ms: u64) -> String {
    const WEEKDAYS: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let now = now_ms();
    let (Some(entry), Some(today)) = (local_time(timestamp_ms), local_time(now)) else {
        return "Earlier".into();
    };
    let days_ago = local_day_number(&today, now).div_euclid(86_400)
        - local_day_number(&entry, timestamp_ms).div_euclid(86_400);
    match days_ago {
        ..=0 => "Today".into(),
        1 => "Yesterday".into(),
        2..=6 => WEEKDAYS[entry.tm_wday.rem_euclid(7) as usize].into(),
        _ => {
            let month = MONTHS[entry.tm_mon.rem_euclid(12) as usize];
            if entry.tm_year == today.tm_year {
                format!("{month} {}", entry.tm_mday)
            } else {
                format!("{month} {}, {}", entry.tm_mday, entry.tm_year + 1900)
            }
        }
    }
}

/// Local clock time such as "3:42 PM".
fn clock_time(timestamp_ms: u64) -> String {
    let Some(fields) = local_time(timestamp_ms) else {
        return event_age(timestamp_ms);
    };
    let hour = fields.tm_hour.rem_euclid(24);
    let display = match hour % 12 {
        0 => 12,
        other => other,
    };
    format!(
        "{display}:{:02} {}",
        fields.tm_min,
        if hour < 12 { "AM" } else { "PM" }
    )
}

fn format_count(count: usize) -> String {
    let digits = count.to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// Hello's release number, shown in the app and used for updates. Keep it equal to
/// CFBundleShortVersionString in app/Info.plist and the version in Cargo.toml.
pub(crate) const APP_VERSION: &str = "1.3.8";

/// Hello's logo for the top of the sidebar: the app icon's body without its shadow margin
/// (`branding/make-icon.py` draws it). Decoded once and shared, so the window doesn't redo
/// it on every frame.
fn app_mark() -> Arc<gpui::Image> {
    static MARK: std::sync::LazyLock<Arc<gpui::Image>> = std::sync::LazyLock::new(|| {
        Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            include_bytes!("../branding/AppMark.png").to_vec(),
        ))
    });
    MARK.clone()
}

fn theme_index(theme: ColorTheme) -> usize {
    ColorTheme::ALL
        .iter()
        .position(|option| *option == theme)
        .unwrap_or(0)
}

fn indicator_alignment_index(alignment: IndicatorAlignment) -> usize {
    match alignment {
        IndicatorAlignment::Left => 0,
        IndicatorAlignment::Center => 1,
        IndicatorAlignment::Right => 2,
    }
}

fn indicator_position_index(position: IndicatorPosition) -> usize {
    match position {
        IndicatorPosition::Top => 0,
        IndicatorPosition::Bottom => 1,
    }
}

/// The profile name, falling back to the macOS account's full name.
fn profile_display_name(settings: &AppSettings) -> String {
    let chosen = settings.profile_name.trim();
    if !chosen.is_empty() {
        return chosen.to_string();
    }
    #[cfg(target_os = "macos")]
    {
        let full_name = objc2_foundation::NSFullUserName().to_string();
        if !full_name.trim().is_empty() {
            return full_name.trim().to_string();
        }
    }
    "You".to_string()
}

fn profile_initials(name: &str) -> String {
    let initials: String = name
        .split_whitespace()
        .filter_map(|word| word.chars().find(|c| c.is_alphanumeric()))
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();
    if initials.is_empty() {
        "?".to_string()
    } else {
        initials
    }
}

/// Opens a web address or a folder with the Mac's default app.
fn open_externally(target: &str) {
    if let Err(error) = ProcessCommand::new("/usr/bin/open").arg(target).spawn() {
        tracing::warn!(%error, target, "could not open");
    }
}

fn profile_avatar(name: &str, diameter: f32) -> AnyElement {
    div()
        .size(px(diameter))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(linear_gradient(
            135.0,
            linear_color_stop(rgb(0x5b6cff), 0.0),
            linear_color_stop(rgb(0xb44cff), 1.0),
        ))
        .text_size(px(diameter * 0.38))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(0xffffff))
        .child(profile_initials(name))
        .into_any_element()
}

/// Simulated speech loudness that drives the Appearance previews.
fn preview_level(time: f32) -> f32 {
    (0.55 + 0.45 * (time * 2.1).sin() * (time * 0.7 + 1.0).sin()).clamp(0.0, 1.0)
}

/// The Appearance previews are drawn larger than the real indicator so the
/// shapes read clearly inside the cards.
const PREVIEW_SCALE: f32 = 1.4;

fn preview_px(value: f32) -> Pixels {
    px(value * PREVIEW_SCALE)
}

fn preview_pill(width: f32, height: f32) -> Div {
    div()
        .w(preview_px(width))
        .h(preview_px(height))
        .flex_none()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(gpui::rgb(0x09090a))
        .border_1()
        .border_color(gpui::rgba(0xffffff2e))
        .shadow(vec![gpui::BoxShadow {
            color: gpui::hsla(0.0, 0.0, 0.0, 0.55),
            offset: gpui::point(px(0.0), px(4.0)),
            blur_radius: px(12.0),
            spread_radius: px(0.0),
        }])
}

/// Indicator style cards per row on the Appearance page.
const STYLE_COLUMNS: usize = 5;

fn position_choice(
    title: &'static str,
    description: &'static str,
    control: impl IntoElement,
) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .min_w(px(0.0))
                .child(settings_copy(title, description)),
        )
        .child(control)
}

/// A small screen with the six places the indicator can sit; click one to move it there.
fn indicator_position_map(
    position: IndicatorPosition,
    alignment: IndicatorAlignment,
    cx: &mut Context<AppWindow>,
) -> Div {
    const WIDTH: f32 = 212.0;
    const HEIGHT: f32 = 128.0;
    const SPOT_WIDTH: f32 = 60.0;
    const SPOT_HEIGHT: f32 = 24.0;
    const DOCK_WIDTH: f32 = 84.0;
    let spots = IndicatorPosition::ALL.into_iter().flat_map(|vertical| {
        IndicatorAlignment::ALL
            .into_iter()
            .map(move |horizontal| (vertical, horizontal))
    });
    // A desktop in fixed colors, so it reads as a screen in both themes.
    div()
        .relative()
        .flex_none()
        .w(px(WIDTH))
        .h(px(HEIGHT))
        .rounded(px(10.0))
        .overflow_hidden()
        .border_1()
        .border_color(tone(LINE))
        .bg(linear_gradient(
            150.0,
            linear_color_stop(gpui::rgb(0x34478f), 0.0),
            linear_color_stop(gpui::rgb(0x8a3f7c), 1.0),
        ))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w_full()
                .h(px(7.0))
                .rounded_t(px(9.0))
                .bg(gpui::rgba(0xffffff33)),
        )
        .child(
            div()
                .absolute()
                .bottom(px(4.0))
                .left(px((WIDTH - DOCK_WIDTH) / 2.0))
                .w(px(DOCK_WIDTH))
                .h(px(10.0))
                .rounded(px(4.0))
                .bg(gpui::rgba(0xffffff38)),
        )
        .children(spots.enumerate().map(|(index, (vertical, horizontal))| {
            let selected = vertical == position && horizontal == alignment;
            let left = match horizontal {
                IndicatorAlignment::Left => 8.0,
                IndicatorAlignment::Center => (WIDTH - SPOT_WIDTH) / 2.0,
                IndicatorAlignment::Right => WIDTH - SPOT_WIDTH - 8.0,
            };
            let top = match vertical {
                IndicatorPosition::Top => 11.0,
                IndicatorPosition::Bottom => HEIGHT - SPOT_HEIGHT - 18.0,
            };
            let marker = if selected {
                div()
                    .w(px(32.0))
                    .h(px(11.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(2.0))
                    .rounded_full()
                    .bg(gpui::rgb(0x0b0b0c))
                    .border_1()
                    .border_color(gpui::rgba(0xffffff80))
                    .children([3.0, 6.0, 4.0, 7.0, 3.0].map(|height| {
                        div()
                            .w(px(1.5))
                            .h(px(height))
                            .rounded_full()
                            .bg(gpui::rgb(0xffffff))
                    }))
            } else {
                div()
                    .size(px(6.0))
                    .rounded_full()
                    .bg(gpui::rgba(0xffffff66))
            };
            div()
                .id(("indicator-place", index))
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(SPOT_WIDTH))
                .h(px(SPOT_HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.0))
                .cursor_pointer()
                .when(!selected, |spot| {
                    spot.hover(|spot| spot.bg(gpui::rgba(0xffffff26)))
                })
                .child(marker)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_indicator_place(vertical, horizontal, cx)
                }))
        }))
}

/// Blue to violet to pink, as in the indicator shader.
fn indicator_palette(t: f32, alpha: f32) -> gpui::Rgba {
    let blue = [0.32, 0.56, 1.0];
    let violet = [0.74, 0.42, 1.0];
    let pink = [1.0, 0.46, 0.72];
    let t = t.clamp(0.0, 1.0);
    let (from, to, f) = if t < 0.5 {
        (blue, violet, t * 2.0)
    } else {
        (violet, pink, t * 2.0 - 1.0)
    };
    gpui::Rgba {
        r: from[0] + (to[0] - from[0]) * f,
        g: from[1] + (to[1] - from[1]) * f,
        b: from[2] + (to[2] - from[2]) * f,
        a: alpha,
    }
}

fn white(alpha: f32) -> gpui::Rgba {
    gpui::Rgba {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: alpha.clamp(0.0, 1.0),
    }
}

/// Paints a preview in points around the pill's center, with y growing downward like
/// the indicator shader, scaled like the other previews.
struct PreviewPainter<'a> {
    window: &'a mut Window,
    center: gpui::Point<Pixels>,
}

impl PreviewPainter<'_> {
    fn at(&self, x: f32, y: f32) -> gpui::Point<Pixels> {
        gpui::point(self.center.x + preview_px(x), self.center.y + preview_px(y))
    }

    fn rounded(
        &mut self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: impl Into<gpui::Background>,
    ) {
        let bounds = gpui::Bounds::new(
            self.at(x - width / 2.0, y - height / 2.0),
            size(preview_px(width), preview_px(height)),
        );
        self.window.paint_quad(
            gpui::fill(bounds, color)
                .corner_radii(gpui::Corners::all(preview_px(width.min(height) / 2.0))),
        );
    }

    fn dot(&mut self, x: f32, y: f32, radius: f32, color: impl Into<gpui::Background>) {
        self.rounded(x, y, radius * 2.0, radius * 2.0, color);
    }

    fn ring(&mut self, radius: f32, thickness: f32, color: gpui::Rgba) {
        let bounds = gpui::Bounds::new(
            self.at(-radius, -radius),
            size(preview_px(radius * 2.0), preview_px(radius * 2.0)),
        );
        self.window.paint_quad(gpui::quad(
            bounds,
            gpui::Corners::all(preview_px(radius)),
            gpui::transparent_black(),
            gpui::Edges::all(preview_px(thickness)),
            color,
            gpui::BorderStyle::Solid,
        ));
    }

    fn trace(
        &mut self,
        points: impl IntoIterator<Item = (f32, f32)>,
        width: f32,
        color: impl Into<gpui::Background>,
    ) {
        let mut path = gpui::PathBuilder::stroke(preview_px(width));
        for (index, (x, y)) in points.into_iter().enumerate() {
            let point = self.at(x, y);
            if index == 0 {
                path.move_to(point);
            } else {
                path.line_to(point);
            }
        }
        if let Ok(path) = path.build() {
            self.window.paint_path(path, color);
        }
    }

    fn shape(
        &mut self,
        points: impl IntoIterator<Item = (f32, f32)>,
        color: impl Into<gpui::Background>,
    ) {
        let mut path = gpui::PathBuilder::fill();
        for (index, (x, y)) in points.into_iter().enumerate() {
            let point = self.at(x, y);
            if index == 0 {
                path.move_to(point);
            } else {
                path.line_to(point);
            }
        }
        path.close();
        if let Ok(path) = path.build() {
            self.window.paint_path(path, color);
        }
    }
}

/// A preview pill sized like the real indicator, painted by `paint`.
fn painted_preview(
    style: IndicatorStyle,
    paint: impl Fn(&mut PreviewPainter) + 'static,
) -> AnyElement {
    let (width, height) = crate::dictation_indicator::hud_size(style);
    preview_pill(width, height)
        .child(
            gpui::canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    paint(&mut PreviewPainter {
                        window,
                        center: bounds.center(),
                    })
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
        .into_any_element()
}

fn pulse_shape(d: f32) -> f32 {
    (-(d / 1.5).powi(2)).exp2()
        - 0.35 * (-((d + 3.6) / 1.7).powi(2)).exp2()
        - 0.45 * (-((d - 3.2) / 1.7).powi(2)).exp2()
}

/// Points along -half..half, `steps` apart.
fn span(half: f32, steps: usize) -> impl Iterator<Item = f32> {
    (0..=steps).map(move |index| -half + index as f32 * (2.0 * half / steps as f32))
}

/// Live previews of the styles added in 1.0.4. They follow the shader's shapes and
/// motion at preview scale.
fn painted_indicator_preview(style: IndicatorStyle, time: f32, level: f32) -> AnyElement {
    painted_preview(style, move |paint| match style {
        IndicatorStyle::Pulse => {
            let half = 26.0;
            let head = -half + 2.0 * half * (time * 0.9).fract();
            let amplitude = 8.0 * level.max(0.14);
            paint.trace(
                span(half, 96).map(|x| (x, -amplitude * pulse_shape(x - head))),
                1.4,
                white(0.95),
            );
        }
        IndicatorStyle::Equalizer => {
            for index in 0..7 {
                let slot = index as f32 - 3.0;
                let jitter = 0.5 + 0.5 * (time * 11.0 + slot * 2.3).sin();
                let amount = (level * (0.45 + 0.55 * jitter)).max(0.12);
                let height = (16.0 * amount).max(3.6);
                paint.rounded(slot * 6.6, 8.0 - height / 2.0, 3.6, height, white(0.95));
            }
        }
        IndicatorStyle::Spectrum => {
            for index in 0..11 {
                let slot = index as f32 - 5.0;
                let envelope = 1.0 - slot.abs() / 5.0 * 0.6;
                let jitter = 0.6 + 0.4 * (time * 13.0 + slot * 1.3).sin();
                let amount = (level * envelope * jitter).max(0.1);
                paint.rounded(
                    slot * 4.4,
                    0.0,
                    2.2,
                    2.2 + 17.8 * amount,
                    indicator_palette(index as f32 / 10.0, 1.0),
                );
            }
        }
        IndicatorStyle::Twin => {
            let half = 25.0;
            for (index, color) in [(0, gpui::rgb(0x5c9eff)), (1, gpui::rgb(0xff7abd))] {
                let direction = if index == 0 { 1.0 } else { -1.0 };
                let amplitude = 7.0 * level.max(0.1);
                paint.trace(
                    span(half, 64).map(|x| {
                        let taper = 1.0 - (x / half).powi(2);
                        let phase = x * 0.36 - direction * time * 7.0 + index as f32 * 1.6;
                        (x, amplitude * taper * phase.sin())
                    }),
                    1.3,
                    color,
                );
            }
        }
        IndicatorStyle::Meter => {
            let half = 23.0;
            paint.rounded(0.0, 0.0, half * 2.0, 4.4, white(0.14));
            let fill = (2.0 * half * level.max(0.05)).max(4.4);
            paint.rounded(
                -half + fill / 2.0,
                0.0,
                fill,
                4.4,
                linear_gradient(
                    90.0,
                    linear_color_stop(indicator_palette(0.0, 1.0), 0.0),
                    linear_color_stop(indicator_palette(1.0, 1.0), 1.0),
                ),
            );
        }
        IndicatorStyle::Pixels => {
            for column in 0..9 {
                let slot = column as f32 - 4.0;
                let envelope = 1.0 - slot.abs() / 4.0 * 0.5;
                let jitter = 0.55 + 0.45 * (time * 12.0 + slot * 1.9).sin();
                let lit_rows = (level * envelope * jitter * 4.0).max(0.6);
                for row in 0..4 {
                    let from_bottom = 3 - row;
                    let y = (row as f32 - 1.5) * 4.6;
                    paint.rounded(slot * 4.6, y, 3.0, 3.0, white(0.12));
                    if (from_bottom as f32) + 0.5 <= lit_rows {
                        paint.rounded(
                            slot * 4.6,
                            y,
                            3.0,
                            3.0,
                            indicator_palette(from_bottom as f32 / 3.0, 0.95),
                        );
                    }
                }
            }
        }
        IndicatorStyle::Ripple => {
            for index in 0..3 {
                let progress = (time * (0.5 + 0.9 * level) + index as f32 / 3.0).fract();
                let radius = (progress * 13.0).max(1.0);
                paint.ring(radius, 0.9, white((1.0 - progress) * (0.35 + 0.65 * level)));
            }
            paint.dot(0.0, 0.0, 2.4 + 2.2 * level, white(1.0));
        }
        IndicatorStyle::Halo => {
            let color = indicator_palette(0.5 + 0.5 * (time * 2.0).sin(), 1.0);
            paint.ring(8.5 + 1.0, 1.4 + 3.6 * level, color);
        }
        IndicatorStyle::Blob => {
            let base = 6.0 + 4.5 * level;
            let points = (0..48).map(|index| {
                let angle = index as f32 / 48.0 * std::f32::consts::TAU;
                let wobble =
                    (angle * 3.0 + time * 2.2).sin() + 0.6 * (angle * 5.0 - time * 3.1).sin();
                let radius = base * (1.0 + 0.12 * wobble * (0.4 + level));
                (radius * angle.cos(), radius * angle.sin())
            });
            paint.shape(
                points,
                linear_gradient(
                    (time * 60.0) % 360.0,
                    linear_color_stop(indicator_palette(0.0, 1.0), 0.0),
                    linear_color_stop(indicator_palette(1.0, 1.0), 1.0),
                ),
            );
        }
        IndicatorStyle::Comet => {
            let radius = 9.0;
            paint.ring(radius, 1.0, white(0.12));
            let head = time * (2.5 + 6.0 * level);
            for index in (0..10).rev() {
                let behind = index as f32 * 0.16;
                let fade = (-behind * 1.4).exp2();
                let angle = head - behind;
                paint.dot(
                    radius * angle.cos(),
                    radius * angle.sin(),
                    (0.6 + 1.0 * fade) * if index == 0 { 1.0 + 0.6 * level } else { 1.0 },
                    if index == 0 {
                        white(1.0)
                    } else {
                        indicator_palette(0.3 + 0.5 * level, fade)
                    },
                );
            }
        }
        IndicatorStyle::Dot => {
            let radius = 2.2 + 3.0 * level;
            paint.dot(
                0.0,
                0.0,
                radius + 1.6 + 2.0 * level,
                gpui::Rgba {
                    r: 0.55,
                    g: 0.75,
                    b: 1.0,
                    a: 0.3,
                },
            );
            paint.dot(0.0, 0.0, radius, white(1.0));
        }
        IndicatorStyle::Aurora => {
            let energy = 0.25 + 0.75 * level;
            let half = 28.0;
            for index in 0..3 {
                let offset = index as f32 * 2.1;
                let speed = 1.6 + 0.4 * index as f32;
                paint.trace(
                    span(half, 48).map(|x| {
                        let fade = 1.0 - (x.abs() / half).powi(4);
                        (
                            x,
                            (x * 0.13 + time * speed + offset).sin() * 5.3 * (0.4 + energy) * fade,
                        )
                    }),
                    2.0 + 3.0 * energy,
                    indicator_palette(index as f32 / 2.0, 0.45 * energy + 0.15),
                );
            }
        }
        _ => {}
    })
}

/// A live miniature of each recording indicator style for the Appearance page.
/// Drawn in the real indicator's colors, which don't change with the theme.
fn indicator_preview(style: IndicatorStyle, time: f32) -> AnyElement {
    let level = preview_level(time);
    match style {
        IndicatorStyle::Classic => div()
            .p(preview_px(3.0))
            .rounded_full()
            .bg(gpui::rgba(0xff2d3a2e))
            .opacity(0.75 + 0.25 * (time * 3.0).sin())
            .child(
                div()
                    .w(preview_px(56.0))
                    .h(preview_px(16.0))
                    .rounded_full()
                    .bg(linear_gradient(
                        90.0,
                        linear_color_stop(gpui::rgb(0xff1f2f), 0.0),
                        linear_color_stop(gpui::rgb(0xff6a3d), 1.0),
                    )),
            )
            .into_any_element(),
        IndicatorStyle::Wave => preview_pill(68.0, 28.0)
            .gap(preview_px(2.6))
            .children((0..9).map(|index| {
                let slot = index as f32 - 4.0;
                let envelope = 1.0 - slot.abs() / 4.0 * 0.55;
                let jitter = 0.6 + 0.4 * (time * 14.0 + slot * 1.7).sin();
                let amount = (level * envelope * jitter).max(0.1);
                div()
                    .w(preview_px(2.4))
                    .h(preview_px(2.4 + 17.6 * amount))
                    .rounded_full()
                    .bg(gpui::rgb(0xffffff))
            }))
            .into_any_element(),
        IndicatorStyle::Orb => {
            let radius = 5.0 + 0.6 * (time * 3.0).sin() + 5.5 * level;
            preview_pill(30.0, 30.0)
                .child(
                    div()
                        .size(preview_px(radius * 2.0))
                        .rounded_full()
                        .bg(linear_gradient(
                            (time * 60.0) % 360.0,
                            linear_color_stop(gpui::rgb(0x528fff), 0.0),
                            linear_color_stop(gpui::rgb(0xd070ff), 1.0),
                        )),
                )
                .into_any_element()
        }
        IndicatorStyle::Line => {
            let amplitude = 7.0 * level.max(0.06);
            preview_pill(68.0, 24.0)
                .child(
                    gpui::canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            const HALF_SPAN: f32 = 25.0;
                            const STEPS: usize = 64;
                            let center = bounds.center();
                            let mut path = gpui::PathBuilder::stroke(preview_px(1.6));
                            for index in 0..=STEPS {
                                let x =
                                    -HALF_SPAN + index as f32 * (2.0 * HALF_SPAN / STEPS as f32);
                                let taper = 1.0 - (x / HALF_SPAN).powi(2);
                                let wave = (x * 0.42 - time * 9.0).sin() * 0.6
                                    + (x * 0.23 + time * 5.3).sin() * 0.3
                                    + (x * 0.71 - time * 13.0).sin() * 0.1;
                                let point = gpui::point(
                                    center.x + preview_px(x),
                                    center.y - preview_px(amplitude * taper * wave),
                                );
                                if index == 0 {
                                    path.move_to(point);
                                } else {
                                    path.line_to(point);
                                }
                            }
                            if let Ok(path) = path.build() {
                                window.paint_path(path, gpui::rgb(0xffffff));
                            }
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
                .into_any_element()
        }
        IndicatorStyle::Dots => preview_pill(52.0, 22.0)
            .gap(preview_px(3.0))
            .children((0..5).map(|index| {
                let slot = index as f32 - 2.0;
                let envelope = 1.0 - slot.abs() / 2.0 * 0.4;
                let jitter = 0.55 + 0.45 * (time * 12.0 + slot * 2.1).sin();
                let hop = 5.0 * level * envelope * jitter;
                div()
                    .relative()
                    .top(preview_px(-hop))
                    .size(preview_px(4.0))
                    .rounded_full()
                    .bg(gpui::rgb(0xffffff))
            }))
            .into_any_element(),
        other => painted_indicator_preview(other, time, level),
    }
}

fn render_profile_tiles(tiles: &[(Glyph, u32, &'static str, String)]) -> AnyElement {
    div()
        .flex_none()
        .flex()
        .flex_row()
        .gap_3()
        .children(tiles.iter().cloned().map(|(_, _, label, value)| {
            compact_panel()
                .flex_1()
                .min_w(px(0.0))
                .px(px(16.0))
                .py(px(14.0))
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .overflow_x_hidden()
                        .truncate()
                        .text_size(px(20.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(TEXT))
                        .child(value),
                )
                .child(small_caps(label.to_string()))
        }))
        .into_any_element()
}

/// A page's big title, as the first thing on the page.
fn page_title(title: String) -> Div {
    div()
        .pb(px(18.0))
        .text_size(px(26.0))
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(TEXT))
        .child(title)
}

/// The warm gradient banner the owner kept from the prototype. It stays dark with white
/// text in both themes.
fn sunset_banner(title: &'static str, body: String) -> AnyElement {
    div()
        .mb(px(22.0))
        .rounded(px(14.0))
        .px(px(28.0))
        .py(px(24.0))
        .bg(linear_gradient(
            125.0,
            linear_color_stop(gpui::rgb(0x7a3a2c), 0.0),
            linear_color_stop(gpui::rgb(0x2a1d3d), 1.0),
        ))
        .child(
            div()
                .text_size(px(20.0))
                .font_weight(FontWeight::BOLD)
                .text_color(gpui::rgb(0xffffff))
                .child(title),
        )
        .child(
            div()
                .mt(px(6.0))
                .max_w(px(540.0))
                .text_size(px(13.0))
                .line_height(px(19.0))
                .text_color(gpui::rgba(0xffffffd1))
                .child(body),
        )
        .into_any_element()
}

/// Small capitals in the faint colour, as a label.
fn small_caps(label: String) -> AnyElement {
    div()
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(FAINT))
        .child(label.to_uppercase())
        .into_any_element()
}

/// A section label above a list on Home.
fn small_caps_label(label: String) -> AnyElement {
    div()
        .pt(px(18.0))
        .pb(px(8.0))
        .px(px(2.0))
        .child(small_caps(label))
        .into_any_element()
}

/// A plain list card: rows separated by thin lines.
fn plain_list() -> Div {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .rounded(px(PANEL_RADIUS))
        .border_1()
        .border_color(tone(LINE))
        .bg(tone(SURFACE))
        .overflow_hidden()
}

/// The width of a page's one column in this window.
fn page_width(window: &Window) -> f32 {
    (f32::from(window.viewport_size().width) - SIDEBAR_WIDTH - 64.0).min(PANE_CONTENT_WIDTH)
}

/// The tab list of the Settings sheet.
const SETTINGS_TABS_WIDTH: f32 = 208.0;

fn settings_sheet_width(viewport: Size<Pixels>) -> f32 {
    (f32::from(viewport.width) - 80.0).clamp(560.0, 900.0)
}

/// The ⋯ button that opens a menu with the less used actions.
fn more_button(open: bool) -> Div {
    header_button(glyph(Glyph::More, 16.0, TEXT))
        .w(px(34.0))
        .px_0()
        .justify_center()
        .when(open, |button| button.bg(tone(SURFACE_SELECTED)))
}

/// The box of a ⋯ menu, below its button. The caller lines up its left or right edge.
fn more_menu(width: f32) -> Div {
    div()
        .absolute()
        .top(px(34.0))
        .w(px(width))
        .p_1()
        .rounded(px(10.0))
        .border_1()
        .border_color(rgba(0xffffff1f))
        .bg(rgb(POPOVER))
        .shadow_lg()
        .occlude()
}

/// The line between two parts of a menu.
fn menu_line() -> Div {
    div().h(px(1.0)).my_1().bg(tone(LINE))
}

/// A tab above a page's content.
fn page_tab(id: impl Into<SharedString>, label: String, selected: bool) -> gpui::Stateful<Div> {
    div()
        .id(id.into())
        .h(px(34.0))
        .mr(px(18.0))
        .flex()
        .flex_col()
        .justify_between()
        .cursor_pointer()
        .child(
            div()
                .pt(px(8.0))
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(if selected { TEXT } else { MUTED }))
                .child(label),
        )
        .child(div().h(px(2.0)).when(selected, |bar| bar.bg(rgb(TEXT))))
}

fn page_tabs() -> Div {
    div().flex().border_b_1().border_color(tone(LINE))
}

/// A page's scrolling column below its header.
fn page_list(id: &'static str, content: Div) -> AnyElement {
    div()
        .id(id)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .child(
            div()
                .w_full()
                .px_8()
                .pb(px(40.0))
                .flex()
                .justify_center()
                .child(content.max_w(px(PANE_CONTENT_WIDTH))),
        )
        .into_any_element()
}

/// What a page says when its list is empty.
fn empty_card(message: &'static str) -> Div {
    plain_list()
        .mt(px(8.0))
        .px_4()
        .py(px(28.0))
        .items_center()
        .text_size(px(13.0))
        .text_color(rgb(MUTED))
        .child(message)
}

/// Text on one line of a known width, ending in "\u{2026}" when it is longer.
fn one_line(text: impl Into<SharedString>, width: f32) -> Div {
    div()
        .w(px(width))
        .flex_none()
        .overflow_hidden()
        .line_clamp(1)
        .text_ellipsis()
        .child(text.into())
}

/// Which calendar Insights shows.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum ActivityView {
    #[default]
    Year,
    Month,
}

const MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const WEEKDAY_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const DAY_NAMES: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// The month `back` months before the one `today` is in.
fn shift_month(today: i64, back: u32) -> (i64, u32) {
    let (year, month, _) = crate::history::civil_date(today);
    let index = year * 12 + i64::from(month) - 1 - i64::from(back);
    (index.div_euclid(12), (index.rem_euclid(12) + 1) as u32)
}

/// How green a day is, 0 (nothing) to 4, against the busiest day shown.
fn activity_level(words: usize, most: usize) -> usize {
    if words == 0 {
        return 0;
    }
    let share = words as f32 / most.max(1) as f32;
    if share > 0.75 {
        4
    } else if share > 0.5 {
        3
    } else if share > 0.25 {
        2
    } else {
        1
    }
}

/// GitHub's contribution greens, for the dark and the light look.
fn activity_color(level: usize) -> gpui::Rgba {
    let light = crate::desktop_ui::is_light();
    gpui::rgb(match (light, level) {
        (true, 0) => 0xebedf0,
        (true, 1) => 0x9be9a8,
        (true, 2) => 0x40c463,
        (true, 3) => 0x30a14e,
        (true, _) => 0x216e39,
        (false, 0) => 0x2a2a2f,
        (false, 1) => 0x0e4429,
        (false, 2) => 0x006d32,
        (false, 3) => 0x26a641,
        (false, _) => 0x39d353,
    })
}

/// "Mon, Dec 21, 2026: 1,245 words in 26 dictations", for a day's hover.
fn activity_day_text(insights: &HistoryInsights, day: i64) -> String {
    let (year, month, date) = crate::history::civil_date(day);
    let when = format!(
        "{}, {} {date}, {year}",
        WEEKDAY_NAMES[crate::history::weekday(day) as usize],
        &MONTH_NAMES[(month - 1) as usize][..3]
    );
    let words = insights.words_on(day);
    if words == 0 {
        return format!("{when}: no dictations");
    }
    let dictations = insights.dictations_on(day);
    format!(
        "{when}: {} {} in {dictations} {}",
        format_count(words),
        if words == 1 { "word" } else { "words" },
        if dictations == 1 {
            "dictation"
        } else {
            "dictations"
        }
    )
}

/// The last year as GitHub draws it: a column per week, Sunday on top, month names above
/// and Mon / Wed / Fri at the side. Fewer weeks when the window is narrow. Returns the grid
/// and its first day.
fn activity_year(insights: &HistoryInsights, today: i64, width: f32) -> (AnyElement, i64) {
    const GAP: f32 = 3.0;
    const LABELS: f32 = 30.0;
    let room = (width - LABELS).max(100.0);
    let mut weeks = 53_i64;
    let mut cell = (room / weeks as f32 - GAP).floor().min(14.0);
    if cell < 8.0 {
        cell = 8.0;
        weeks = ((room / (cell + GAP)).floor() as i64).max(10);
    }
    let first = today - i64::from(crate::history::weekday(today)) - (weeks - 1) * 7;
    let most = (first..=today)
        .map(|day| insights.words_on(day))
        .max()
        .unwrap_or(0);
    let step = cell + GAP;
    // A month's name over the first week that starts in it, when there is room for it.
    let mut months = Vec::new();
    let mut last_label: Option<i64> = None;
    for week in 0..weeks {
        let start = first + week * 7;
        let (_, month, date) = crate::history::civil_date(start);
        let starts_month = date <= 7;
        if (week == 0 && date <= 21) || (week > 0 && starts_month) {
            if last_label.is_none_or(|previous| week - previous >= 3) {
                months.push((week, &MONTH_NAMES[(month - 1) as usize][..3]));
                last_label = Some(week);
            }
        }
    }
    let month_row = div()
        .relative()
        .h(px(16.0))
        .children(months.into_iter().map(|(week, name)| {
            div()
                .absolute()
                .left(px(LABELS + week as f32 * step))
                .top_0()
                .text_size(px(10.5))
                .text_color(rgb(MUTED))
                .child(name)
        }));
    let weekday_column = div()
        .w(px(LABELS))
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(GAP))
        .children((0..7).map(|row| {
            div()
                .h(px(cell))
                .flex()
                .items_center()
                .text_size(px(10.0))
                .text_color(rgb(MUTED))
                .child(match row {
                    1 => "Mon",
                    3 => "Wed",
                    5 => "Fri",
                    _ => "",
                })
        }));
    let grid = div().flex().gap(px(GAP)).children((0..weeks).map(|week| {
        div()
            .flex()
            .flex_col()
            .gap(px(GAP))
            .children((0..7).map(|row| {
                let day = first + week * 7 + row;
                let square = div().size(px(cell)).rounded(px(2.5));
                if day > today {
                    return square.into_any_element();
                }
                let words = insights.words_on(day);
                square
                    .id(("activity-day", day.max(0) as usize))
                    .bg(activity_color(activity_level(words, most)))
                    .when(day == today, |square| {
                        square.border_1().border_color(rgb(MUTED))
                    })
                    .tooltip(hint_text(activity_day_text(insights, day)))
                    .into_any_element()
            }))
    }));
    (
        div()
            .child(month_row)
            .child(div().flex().child(weekday_column).child(grid))
            .into_any_element(),
        first,
    )
}

/// One month as a wall calendar: a square per day with its date and word count, green as
/// in the year view.
fn activity_month(
    insights: &HistoryInsights,
    today: i64,
    year: i64,
    month: u32,
    width: f32,
) -> AnyElement {
    const GAP: f32 = 6.0;
    let first = crate::history::day_of(year, month, 1);
    let length = i64::from(crate::history::days_in_month(year, month));
    let lead = i64::from(crate::history::weekday(first));
    let most = (first..first + length)
        .map(|day| insights.words_on(day))
        .max()
        .unwrap_or(0);
    let cell_width = ((width - 6.0 * GAP) / 7.0).floor();
    let rows = (lead + length + 6) / 7;
    let light = crate::desktop_ui::is_light();
    let head = div()
        .flex()
        .gap(px(GAP))
        .mb(px(6.0))
        .children(WEEKDAY_NAMES.map(|name| {
            div()
                .w(px(cell_width))
                .text_size(px(10.5))
                .text_color(rgb(MUTED))
                .child(name)
        }));
    let weeks = (0..rows).map(|row| {
        div()
            .flex()
            .gap(px(GAP))
            .children((0..7).map(move |column| {
                let slot = row * 7 + column - lead;
                let cell = div().w(px(cell_width)).h(px(54.0)).rounded(px(8.0));
                if slot < 0 || slot >= length {
                    return cell.into_any_element();
                }
                let day = first + slot;
                let date = slot + 1;
                if day > today {
                    return cell
                        .border_1()
                        .border_color(tone(LINE))
                        .p(px(7.0))
                        .text_size(px(11.5))
                        .text_color(rgb(FAINT))
                        .child(date.to_string())
                        .into_any_element();
                }
                let words = insights.words_on(day);
                let level = activity_level(words, most);
                // Dark green squares need light text in either look.
                let strong = level >= 3 || (!light && level >= 1);
                let (text, soft) = if strong {
                    (gpui::rgb(0xffffff), gpui::rgba(0xffffffcc))
                } else if level >= 1 {
                    (rgb(TEXT), rgb(TEXT_SOFT))
                } else {
                    (rgb(TEXT), rgb(MUTED))
                };
                cell.id(("activity-date", day.max(0) as usize))
                    .bg(activity_color(level))
                    .when(day == today, |cell| {
                        cell.border_1().border_color(rgb(MUTED))
                    })
                    .p(px(7.0))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(text)
                            .child(date.to_string()),
                    )
                    .when(words > 0, |cell| {
                        cell.child(
                            div()
                                .truncate()
                                .text_size(px(10.5))
                                .text_color(soft)
                                .child(format!("{} words", format_count(words))),
                        )
                    })
                    .tooltip(hint_text(activity_day_text(insights, day)))
                    .into_any_element()
            }))
    });
    div()
        .child(head)
        .child(div().flex().flex_col().gap(px(GAP)).children(weeks))
        .into_any_element()
}

/// An Insights number card: what it is, the number with its unit in smaller type, and a
/// line saying what it means.
fn insight_card(label: &'static str, value: String, unit: &'static str, note: String) -> Div {
    compact_panel()
        .flex_1()
        .min_w_0()
        .p_4()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .truncate()
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(MUTED))
                .child(label),
        )
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(5.0))
                .overflow_x_hidden()
                .child(
                    div()
                        .flex_none()
                        .text_size(px(22.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(TEXT))
                        .child(value),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(13.0))
                        .text_color(rgb(MUTED))
                        .child(unit),
                ),
        )
        .child(div().text_size(px(12.0)).text_color(rgb(MUTED)).child(note))
}

/// The title of an Insights card and the one line under it.
fn insight_head(title: &'static str, summary: String) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px(15.0))
                .font_weight(FontWeight::BOLD)
                .child(title),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(rgb(MUTED))
                .child(summary),
        )
}

/// A row in an Insights card: a name with a short explanation, and its value on the right.
fn insight_row(index: usize, label: &'static str, note: String, value: String) -> Div {
    div()
        .py(px(10.0))
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .when(index > 0, |row| row.border_t_1().border_color(tone(LINE)))
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                )
                .child(div().text_size(px(11.5)).text_color(rgb(MUTED)).child(note)),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(value),
        )
}

/// A part of a whole as a percentage, with "under 1%" rather than a misleading 0%.
fn share_label(part: usize, whole: usize) -> String {
    let share = part as f32 * 100.0 / whole.max(1) as f32;
    if part > 0 && share < 1.0 {
        "under 1%".to_string()
    } else {
        format!("{share:.0}%")
    }
}

/// Time saved, rounded for reading: "4 h 12 min", "35 min", "Under a minute".
fn saved_label(milliseconds: u64) -> String {
    let minutes = milliseconds / 60_000;
    match minutes {
        0 => "Under a minute".to_string(),
        1..=59 => format!("{minutes} min"),
        _ => format!("{} h {} min", minutes / 60, minutes % 60),
    }
}

/// An hour of the day as people say it: "12 am", "9 am", "3 pm".
fn hour_label(hour: usize) -> String {
    match hour % 24 {
        0 => "12 am".to_string(),
        hour @ 1..=11 => format!("{hour} am"),
        12 => "12 pm".to_string(),
        hour => format!("{} pm", hour - 12),
    }
}

/// Which part of the day an hour is in.
fn part_of_day(hour: usize) -> &'static str {
    match hour {
        5..=11 => "morning",
        12..=16 => "afternoon",
        17..=21 => "evening",
        _ => "night",
    }
}

/// Green bars that grow from the bottom, one per value, with a hover text each.
fn rhythm_bars(
    id: &'static str,
    values: &[usize],
    height: f32,
    gap: f32,
    hover: impl Fn(usize, usize) -> String,
) -> Div {
    let most = values.iter().copied().max().unwrap_or(0);
    div()
        .h(px(height))
        .flex()
        .items_end()
        .gap(px(gap))
        .children(values.iter().enumerate().map(|(index, &words)| {
            let level = activity_level(words, most);
            let share = words as f32 / most.max(1) as f32;
            div()
                .id((id, index))
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_end()
                .tooltip(hint_text(hover(index, words)))
                .child(
                    div()
                        .w_full()
                        .h(px((height * share).max(4.0)))
                        .rounded(px(3.0))
                        .bg(activity_color(level)),
                )
        }))
}

/// Labels under a bar chart, at the given positions only.
fn rhythm_axis(count: usize, gap: f32, label: impl Fn(usize) -> Option<String>) -> Div {
    div()
        .mt(px(6.0))
        .flex()
        .gap(px(gap))
        .children((0..count).map(|index| {
            div()
                .flex_1()
                .min_w_0()
                .whitespace_nowrap()
                .text_size(px(10.5))
                .text_color(rgb(MUTED))
                .child(label(index).unwrap_or_default())
        }))
}

/// When you dictate: words by hour of the day and by day of the week.
fn render_rhythm_card(insights: &HistoryInsights) -> AnyElement {
    let hours = &insights.hourly_words;
    let days = &insights.weekday_words;
    let card = compact_panel().p_4().flex_none();
    if insights.words == 0 {
        return card
            .child(insight_head(
                "When you dictate",
                "Your busiest hours and days will show here.".to_string(),
            ))
            .into_any_element();
    }
    let busiest_hour = (0..24)
        .max_by_key(|&hour| (hours[hour], 24 - hour))
        .unwrap_or(0);
    let busiest_day = (0..7).max_by_key(|&day| (days[day], 7 - day)).unwrap_or(0);
    let mut parts = [
        ("morning", 0usize),
        ("afternoon", 0),
        ("evening", 0),
        ("night", 0),
    ];
    for (hour, words) in hours.iter().enumerate() {
        let part = part_of_day(hour);
        if let Some(slot) = parts.iter_mut().find(|(name, _)| *name == part) {
            slot.1 += words;
        }
    }
    let (part, part_words) = parts
        .iter()
        .copied()
        .max_by_key(|(_, words)| *words)
        .unwrap_or(("morning", 0));
    let summary = format!(
        "Mostly in the {part} ({:.0}% of words) \u{b7} Busiest hour {} \u{b7} Busiest day {}",
        part_words as f32 * 100.0 / insights.words.max(1) as f32,
        hour_label(busiest_hour),
        DAY_NAMES[busiest_day]
    );
    let words_text = |words: usize| {
        format!(
            "{} {}",
            format_count(words),
            if words == 1 { "word" } else { "words" }
        )
    };
    let small_title = |text: &'static str| {
        div()
            .mb(px(8.0))
            .text_size(px(11.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(MUTED))
            .child(text)
    };
    card.child(insight_head("When you dictate", summary))
        .child(
            div()
                .mt_4()
                .child(small_title("By hour of the day"))
                .child(rhythm_bars(
                    "rhythm-hour",
                    hours,
                    64.0,
                    3.0,
                    |hour, words| {
                        format!(
                            "{} to {}: {}",
                            hour_label(hour),
                            hour_label(hour + 1),
                            words_text(words)
                        )
                    },
                ))
                .child(rhythm_axis(24, 3.0, |hour| {
                    (hour % 6 == 0).then(|| hour_label(hour))
                })),
        )
        .child(
            div()
                .mt_4()
                .child(small_title("By day of the week"))
                .child(rhythm_bars("rhythm-day", days, 48.0, 8.0, |day, words| {
                    format!("{}: {}", DAY_NAMES[day], words_text(words))
                }))
                .child(rhythm_axis(7, 8.0, |day| {
                    Some(WEEKDAY_NAMES[day].to_string())
                })),
        )
        .into_any_element()
}

/// How Hello is working for you: wait, AI polish, languages and sizes.
fn render_quality_card(insights: &HistoryInsights) -> AnyElement {
    let mut rows: Vec<(&'static str, String, String)> = Vec::new();
    if let Some(wait) = insights.median_wait_ms() {
        rows.push((
            "Text ready in",
            "Typical wait after you stop talking".to_string(),
            format!("{:.1} s", wait as f32 / 1_000.0),
        ));
    }
    if insights.polished == 0 && insights.polish_fallbacks == 0 {
        rows.push((
            "AI polish",
            "It hasn't changed any of your dictations yet".to_string(),
            "Not used".to_string(),
        ));
    } else {
        rows.push((
            "AI polish",
            "Dictations the local AI tidied before pasting".to_string(),
            share_label(insights.polished, insights.dictations),
        ));
    }
    if insights.polish_fallbacks > 0 {
        rows.push((
            "Polish gave up",
            "Your spoken text was pasted as it was".to_string(),
            format!(
                "{} {}",
                format_count(insights.polish_fallbacks),
                if insights.polish_fallbacks == 1 {
                    "time"
                } else {
                    "times"
                }
            ),
        ));
    }
    if insights.words > 0 {
        let bangla = insights.bangla_share() * 100.0;
        rows.push((
            "Languages",
            if insights.bangla_words == 0 {
                "No Bangla words yet".to_string()
            } else {
                "Share of your words in each language".to_string()
            },
            if insights.bangla_words == 0 {
                "English 100%".to_string()
            } else {
                format!(
                    "English {:.0}% \u{b7} \u{9ac}\u{9be}\u{982}\u{9b2}\u{9be} {bangla:.0}%",
                    100.0 - bangla
                )
            },
        ));
    }
    if insights.dictations > 0 {
        rows.push((
            "Dictation length",
            format!("Longest {} words", format_count(insights.longest_words)),
            format!(
                "{} words on average",
                format_count(insights.words / insights.dictations.max(1))
            ),
        ));
    }
    let summary = if rows.is_empty() {
        "Speed, AI polish and languages will show here.".to_string()
    } else {
        "How fast your text comes and what happens to it".to_string()
    };
    compact_panel()
        .p_4()
        .flex_none()
        .child(insight_head("How Hello is working", summary))
        .child(
            div().mt_2().children(
                rows.into_iter()
                    .enumerate()
                    .map(|(index, (label, note, value))| insight_row(index, label, note, value)),
            ),
        )
        .into_any_element()
}

/// Meetings: notes, time and voices, or one line when there are none.
fn render_meetings_card(count: usize, milliseconds: u64, voices: usize) -> AnyElement {
    let card = compact_panel().p_4().flex_none();
    if count == 0 {
        return card
            .child(insight_head(
                "Meetings",
                "No meeting notes yet. Notetaker writes notes from your calls.".to_string(),
            ))
            .into_any_element();
    }
    card.child(insight_head(
        "Meetings",
        format!(
            "{} {} \u{b7} {} in meetings",
            format_count(count),
            if count == 1 {
                "meeting note"
            } else {
                "meeting notes"
            },
            meeting_length_label(milliseconds)
        ),
    ))
    .child(
        div()
            .mt_2()
            .child(insight_row(
                0,
                "Meeting notes",
                "Calls Notetaker wrote up".to_string(),
                format_count(count),
            ))
            .child(insight_row(
                1,
                "Time in meetings",
                "Length of all recorded calls".to_string(),
                meeting_length_label(milliseconds),
            ))
            .child(insight_row(
                2,
                "Voices known",
                "People Notetaker can name by voice".to_string(),
                format_count(voices),
            )),
    )
    .into_any_element()
}

/// Where you dictate: the apps with the most words, as green bars.
fn render_top_apps(insights: &HistoryInsights, catalog: &ApplicationCatalogState) -> AnyElement {
    const SHOWN: usize = 6;
    let card = compact_panel().p_4().flex_none();
    let apps = &insights.application_words;
    if apps.is_empty() {
        return card
            .child(insight_head(
                "Where you dictate",
                "Apps you dictate into will show here.".to_string(),
            ))
            .into_any_element();
    }
    let total = apps.iter().map(|(_, words)| words).sum::<usize>().max(1);
    let most = apps.first().map_or(1, |(_, words)| (*words).max(1));
    let (top, top_words) = &apps[0];
    let summary = format!(
        "{} {} \u{b7} Most words in {top} ({:.0}%)",
        apps.len(),
        if apps.len() == 1 { "app" } else { "apps" },
        *top_words as f32 * 100.0 / total as f32
    );
    let rows = apps
        .iter()
        .take(SHOWN)
        .enumerate()
        .map(|(index, (name, words))| {
            let dictations = insights
                .applications
                .iter()
                .find(|(known, _)| known == name)
                .map_or(0, |(_, count)| *count);
            div()
                .id(("top-app", index))
                .py(px(7.0))
                .flex()
                .items_center()
                .gap_3()
                .tooltip(hint_text(format!(
                    "{name}: {} words in {} {}",
                    format_count(*words),
                    format_count(dictations),
                    if dictations == 1 {
                        "dictation"
                    } else {
                        "dictations"
                    }
                )))
                .child(application_icon(
                    catalog.application_named(name),
                    Some(name),
                    28.0,
                ))
                .child(
                    div()
                        .w(px(150.0))
                        .flex_none()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(name.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(rgb(MUTED))
                                .child(crate::history::AppKind::of(name).label()),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .h(px(8.0))
                        .rounded_full()
                        .bg(activity_color(0))
                        .child(
                            div()
                                .h_full()
                                .w(relative(*words as f32 / most as f32))
                                .rounded_full()
                                .bg(activity_color(3)),
                        ),
                )
                .child(
                    div()
                        .w(px(130.0))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .text_size(px(12.0))
                        .text_color(rgb(MUTED))
                        .child(format!(
                            "{} words \u{b7} {}",
                            format_count(*words),
                            share_label(*words, total)
                        )),
                )
        });
    let more = apps.len().saturating_sub(SHOWN);
    card.child(insight_head("Where you dictate", summary))
        .child(div().mt_3().children(rows))
        .when(more > 0, |card| {
            card.child(
                div()
                    .mt_1()
                    .text_size(px(11.5))
                    .text_color(rgb(FAINT))
                    .child(format!(
                        "and {more} more {}",
                        if more == 1 { "app" } else { "apps" }
                    )),
            )
        })
        .into_any_element()
}

fn sound_volume_index(settings: &AppSettings) -> usize {
    if !settings.sound_effects {
        return 0;
    }
    crate::desktop_ui::SOUND_VOLUME_STEPS[1..]
        .iter()
        .enumerate()
        .min_by(|(_, (_, left)), (_, (_, right))| {
            (settings.sound_effect_volume - *left)
                .abs()
                .total_cmp(&(settings.sound_effect_volume - *right).abs())
        })
        .map_or(0, |(index, _)| index + 1)
}

fn advance_highlight(current: usize, direction: i32, count: usize) -> usize {
    if direction < 0 {
        current.saturating_sub(1)
    } else {
        (current + 1).min(count - 1)
    }
}

fn mode_row(
    icon: Glyph,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    (first, last): (bool, bool),
    applications: &[String],
    browser_hosts: &[String],
    catalog: &ApplicationCatalogState,
) -> Div {
    let title = title.into();
    let subtitle = subtitle.into();
    let has_activations = !applications.is_empty() || !browser_hosts.is_empty();
    let text = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .w_full()
                .overflow_x_hidden()
                .text_size(px(13.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(TEXT))
                .truncate()
                .child(title),
        )
        .when(has_activations, |column| {
            column.child(mode_activation_icons(applications, browser_hosts, catalog))
        })
        .when(!has_activations, |column| {
            column.child(
                div()
                    .w_full()
                    .overflow_x_hidden()
                    .text_size(px(12.0))
                    .text_color(rgb(MUTED))
                    .truncate()
                    .child(subtitle),
            )
        });
    page_row(first, last)
        .min_h(px(60.0))
        .child(glyph(icon, 16.0, MUTED))
        .child(text)
        .child(glyph(Glyph::ChevronRight, 14.0, FAINT))
}

/// Each custom mode keeps a stable colour by position.
fn mode_tint(index: usize) -> u32 {
    const TINTS: [u32; 6] = [
        TINT_PURPLE,
        TINT_ORANGE,
        TINT_GREEN,
        TINT_PINK,
        TINT_TEAL,
        TINT_INDIGO,
    ];
    TINTS[index % TINTS.len()]
}

fn mode_activation_icons(
    applications: &[String],
    browser_hosts: &[String],
    catalog: &ApplicationCatalogState,
) -> AnyElement {
    let total = applications.len() + browser_hosts.len();
    let visible = total.min(5);
    let mut icons = Vec::with_capacity(visible + usize::from(total > visible));
    for name in applications.iter().take(visible) {
        let application = catalog.application_named(name);
        icons.push(application_icon(application, Some(name), 18.0));
    }
    for host in browser_hosts
        .iter()
        .take(visible.saturating_sub(icons.len()))
    {
        let initial = host
            .chars()
            .find(|character| character.is_alphanumeric())
            .map(|character| character.to_uppercase().to_string())
            .unwrap_or_else(|| "?".into());
        icons.push(
            div()
                .size(px(18.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .border_1()
                .border_color(rgb(0x3f3f3f))
                .bg(rgb(0x282828))
                .text_size(px(8.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(TEXT_SOFT))
                .child(initial)
                .into_any_element(),
        );
    }
    if total > visible {
        icons.push(
            div()
                .h(px(18.0))
                .px_1()
                .flex()
                .items_center()
                .rounded(px(4.0))
                .bg(rgb(0x303030))
                .text_size(px(8.0))
                .text_color(rgb(MUTED))
                .child(format!("+{}", total - visible))
                .into_any_element(),
        );
    }
    div()
        .h(px(18.0))
        .flex()
        .items_center()
        .gap_1()
        .children(icons)
        .into_any_element()
}

fn application_icon(
    application: Option<&InstalledApplication>,
    fallback_name: Option<&str>,
    size: f32,
) -> AnyElement {
    if let Some(icon) = application.and_then(|application| application.icon.as_ref()) {
        return img(icon.clone())
            .size(px(size))
            .rounded(px(size * 0.22))
            .into_any_element();
    }
    let initial = fallback_name
        .and_then(|name| name.chars().find(|character| character.is_alphanumeric()))
        .map(|character| character.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into());
    div()
        .size(px(size))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(size * 0.22))
        .bg(rgb(0x343434))
        .text_size(px(size * 0.42))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(TEXT_SOFT))
        .child(initial)
        .into_any_element()
}

fn mode_settings_mut(settings: &mut AppSettings, selection: ModeSelection) -> &mut DictationMode {
    match selection {
        ModeSelection::Default => &mut settings.dictation_processing.default_mode,
        ModeSelection::Custom(index) => &mut settings.dictation_processing.modes[index],
    }
}

fn input_text(input: &ProcessingInput, cx: &App) -> String {
    input.entity.read(cx).text().trim().to_string()
}

fn browser_hosts(value: &str) -> Vec<String> {
    let mut hosts: Vec<_> = value
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .filter_map(|value| {
            let candidate = if value.contains("://") {
                value.to_owned()
            } else {
                format!("https://{value}")
            };
            url::Url::parse(&candidate)
                .ok()?
                .host_str()
                .map(str::to_lowercase)
        })
        .collect();
    hosts.sort();
    hosts.dedup();
    hosts
}

fn reorder_transformation(values: &mut Vec<String>, id: &str, target_index: usize) -> bool {
    let Some(from) = values.iter().position(|candidate| candidate == id) else {
        return false;
    };
    if from == target_index {
        return false;
    }
    let value = values.remove(from);
    let target = target_index.min(values.len());
    values.insert(target, value);
    true
}

fn apply_mode_inputs(inputs: &ModeInputs, mode: &mut DictationMode, is_default: bool, cx: &App) {
    mode.name = if is_default {
        "Global".into()
    } else {
        input_text(&inputs.name, cx)
    };
    mode.browser_hosts = if is_default {
        Vec::new()
    } else {
        browser_hosts(&input_text(&inputs.browser_hosts, cx))
    };
    mode.replacements = inputs
        .replacements
        .iter()
        .map(|inputs| TextReplacement {
            matched_phrase: inputs.matched_phrase.entity.read(cx).text().to_string(),
            output: inputs.output.entity.read(cx).text().to_string(),
        })
        .collect();
}

fn dictation_model_notice(
    status: SetupStatus,
    preparing: bool,
) -> Option<(&'static str, &'static str)> {
    if status.transcription_model {
        return None;
    }
    Some(if preparing {
        (
            "Preparing speech model",
            "Dictation will be available once your local speech model is ready.",
        )
    } else {
        (
            "Download a speech model to start dictating",
            "The dictation shortcut needs a local speech model. Choose one to download first.",
        )
    })
}

fn command_model_notice(status: &CommandModelStatus) -> Option<(&'static str, &'static str)> {
    match status {
        CommandModelStatus::Disabled | CommandModelStatus::Ready => None,
        CommandModelStatus::Loading => Some((
            "Preparing voice commands",
            "The command model is loading. Hotkey dictation does not require it.",
        )),
        CommandModelStatus::Failed => Some((
            "Voice commands are unavailable",
            "The command model could not load. Retry or turn off commands; hotkey dictation is unaffected.",
        )),
    }
}

fn setup_group_label(label: &'static str) -> Div {
    div()
        .px_1()
        .text_size(px(10.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(MUTED))
        .child(label)
}

fn setup_ready_badge() -> AnyElement {
    div()
        .h(px(28.0))
        .px_3()
        .flex()
        .items_center()
        .rounded_sm()
        .bg(rgb(POSITIVE_SURFACE))
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(POSITIVE))
        .child("Ready")
        .into_any_element()
}

const fn permission_warning_copy(kind: PermissionKind) -> (&'static str, &'static str) {
    match kind {
        PermissionKind::Microphone => (
            "Microphone access is off",
            "Hello cannot record dictation until microphone access is restored.",
        ),
        PermissionKind::InputMonitoring => (
            "Input Monitoring is off",
            "Hello cannot recognize the dictation shortcut in other apps.",
        ),
        PermissionKind::Accessibility => (
            "Accessibility is off",
            "Hello cannot paste completed dictation into the foreground app.",
        ),
    }
}

const fn permission_action_label(action: PermissionAction) -> &'static str {
    match action {
        PermissionAction::RequestMicrophone => "Allow",
        PermissionAction::OpenMicrophoneSettings => "Open Settings",
        PermissionAction::OpenInputMonitoringSettings
        | PermissionAction::OpenAccessibilitySettings => "Allow",
    }
}

const fn permission_action_icon(action: PermissionAction) -> Glyph {
    match action {
        PermissionAction::OpenMicrophoneSettings => Glyph::Gear,
        _ => Glyph::Shield,
    }
}

const fn permission_warning_id(kind: PermissionKind) -> &'static str {
    match kind {
        PermissionKind::Microphone => "permission-warning-microphone",
        PermissionKind::InputMonitoring => "permission-warning-input-monitoring",
        PermissionKind::Accessibility => "permission-warning-accessibility",
    }
}

fn hotkey_modifiers(modifiers: GpuiModifiers) -> HotkeyModifiers {
    hotkey_modifiers_with_flags(modifiers, crate::suppression::physical_modifier_flags())
}

fn hotkey_modifiers_with_flags(modifiers: GpuiModifiers, flags: u64) -> HotkeyModifiers {
    let physical = crate::app_settings::modifiers_from_flags(flags);
    if !physical.is_empty() {
        return physical;
    }
    HotkeyModifiers {
        control: modifiers.control.then_some(Default::default()),
        option: modifiers.alt.then_some(Default::default()),
        shift: modifiers.shift.then_some(Default::default()),
        command: modifiers.platform.then_some(Default::default()),
        function: modifiers.function,
    }
}

fn hotkey_key(key: &str) -> std::result::Result<HotkeyKey, &'static str> {
    let special = match key {
        "space" => Some((49, "Space")),
        "tab" => Some((48, "Tab")),
        "enter" => Some((36, "Return")),
        "backspace" => Some((51, "Delete")),
        "up" => Some((126, "Up")),
        "down" => Some((125, "Down")),
        "left" => Some((123, "Left")),
        "right" => Some((124, "Right")),
        "pageup" => Some((116, "Page Up")),
        "pagedown" => Some((121, "Page Down")),
        "home" => Some((115, "Home")),
        "end" => Some((119, "End")),
        "delete" => Some((117, "Forward Delete")),
        "insert" => Some((114, "Help")),
        "f1" => Some((122, "F1")),
        "f2" => Some((120, "F2")),
        "f3" => Some((99, "F3")),
        "f4" => Some((118, "F4")),
        "f5" => Some((96, "F5")),
        "f6" => Some((97, "F6")),
        "f7" => Some((98, "F7")),
        "f8" => Some((100, "F8")),
        "f9" => Some((101, "F9")),
        "f10" => Some((109, "F10")),
        "f11" => Some((103, "F11")),
        "f12" => Some((111, "F12")),
        "f13" => Some((105, "F13")),
        "f14" => Some((107, "F14")),
        "f15" => Some((113, "F15")),
        "f16" => Some((106, "F16")),
        "f17" => Some((64, "F17")),
        "f18" => Some((79, "F18")),
        "f19" => Some((80, "F19")),
        "f20" => Some((90, "F20")),
        _ => None,
    };
    if let Some((code, label)) = special {
        return Ok(HotkeyKey {
            code,
            label: label.into(),
        });
    }
    let mut characters = key.chars();
    let Some(character) = characters.next() else {
        return Err("Unsupported key");
    };
    if characters.next().is_some() {
        return Err("Unsupported key");
    }
    let code = crate::keyboard::key_code_for(character).map_err(|_| "Unsupported key")?;
    Ok(HotkeyKey {
        code,
        label: character.to_uppercase().collect(),
    })
}

fn is_function_key(label: &str) -> bool {
    label
        .strip_prefix('F')
        .and_then(|number| number.parse::<u8>().ok())
        .is_some_and(|number| (1..=20).contains(&number))
}

impl AppWindow {
    /// The tabs of the Writing page.
    fn writing_tabs(&self, cx: &mut Context<Self>) -> Div {
        page_tabs().children([Pane::Transforms, Pane::Typing].map(|page| {
            page_tab(
                format!("writing-tab-{page:?}"),
                page.label().to_string(),
                self.main_pane == page,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.main_pane != page {
                    this.select_pane(page, cx);
                }
            }))
        }))
    }

    fn render_typing(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let suggest_position = self.typing_suggest_toggle.render_position(window);
        let learn_position = self.typing_learn_toggle.render_position(window);
        let grammar_position = self.typing_grammar_toggle.render_position(window);
        let finish_position = self.typing_finish_toggle.render_position(window);
        let enabled = self.settings.typing.enabled;
        let ai_ready = crate::polish::ready();
        let grammar_row = settings_row(
            "Check grammar",
            if ai_ready {
                "When you stop typing, Hello checks the sentence before the cursor. If something is wrong, it shows the fix. Press Tab to use it."
            } else {
                "Needs AI polish: turn it on in Settings → Dictation first. Then Hello checks the sentence before the cursor when you stop typing."
            },
            toggle(grammar_position),
        )
        .id("typing-grammar")
        .on_click(cx.listener(|this, _, _, cx| {
            let on = !this.settings.typing.check_grammar;
            if this.update_settings(cx, |settings| settings.typing.check_grammar = on) {
                this.typing_grammar_toggle.set_enabled(on);
            }
        }));
        let finish_row = settings_row(
            "Finish my sentence",
            if ai_ready {
                "Stop typing for a moment and the AI writes the rest of your sentence in grey. Press Tab to use it, or keep typing. ⌥Tab asks for it at once. With Suggest while typing off, only ⌥Tab does."
            } else {
                "Needs AI polish: turn it on in Settings → Dictation first. Then the AI writes the rest of your sentence in grey when you stop typing."
            },
            toggle(finish_position),
        )
        .id("typing-finish")
        .border_b_0()
        .on_click(cx.listener(|this, _, _, cx| {
            let on = !this.settings.typing.finish_sentence;
            if this.update_settings(cx, |settings| settings.typing.finish_sentence = on) {
                this.typing_finish_toggle.set_enabled(on);
            }
        }));
        let stats = crate::typing::stats();
        let armed = self.typing_forget_armed;
        let suggest_row = settings_row(
            "Suggest while typing",
            "Grey text right after the cursor, inside the text box you type in. Press Tab to accept it, or keep typing.",
            toggle(suggest_position),
        )
        .id("typing-suggest")
        .on_click(cx.listener(|this, _, _, cx| {
            let enabled = !this.settings.typing.enabled;
            if this.update_settings(cx, |settings| settings.typing.enabled = enabled) {
                this.typing_suggest_toggle.set_enabled(enabled);
            }
        }));
        let learn_row = settings_row(
            "Learn from what you type",
            "Hello remembers the words and phrases you type, on this Mac only. Off, it learns from your dictations alone.",
            toggle(learn_position),
        )
        .id("typing-learn")
        .border_b_0()
        .on_click(cx.listener(|this, _, _, cx| {
            let learn = !this.settings.typing.learn_from_typing;
            if this.update_settings(cx, |settings| settings.typing.learn_from_typing = learn) {
                this.typing_learn_toggle.set_enabled(learn);
            }
        }));
        let (status_title, status_body): (&'static str, &'static str) = if !enabled {
            (
                "Off",
                "Turn on Suggest while typing and Hello starts learning from what you write.",
            )
        } else if stats.words == 0 {
            (
                "Learning",
                "Nothing to suggest yet. Hello stays quiet until it has seen how you write.",
            )
        } else if stats.words < 300 {
            (
                "Still learning",
                "Suggestions are rare at first and get more frequent as Hello sees more of your writing.",
            )
        } else {
            (
                "Ready",
                "Hello suggests words and phrases it has seen you use often.",
            )
        };
        // Short enough for a quarter-width tile: the day goes in the label when it is
        // today or yesterday, otherwise the day is the value.
        let (last_learned_label, last_learned): (&'static str, String) =
            if stats.last_learned_ms == 0 {
                ("Last learned", "Not yet".to_string())
            } else {
                let day = history_day_label(stats.last_learned_ms);
                match day.as_str() {
                    "Today" => ("Last learned today", clock_time(stats.last_learned_ms)),
                    "Yesterday" => ("Last learned yesterday", clock_time(stats.last_learned_ms)),
                    _ => ("Last learned", day),
                }
            };
        let forget = glyph_button(
            Glyph::Trash,
            if armed {
                "Really forget?"
            } else {
                "Forget everything"
            },
        )
        .id("typing-forget")
        .flex_none()
        .when(armed, |button| {
            button
                .border_color(rgb(DANGER_BORDER))
                .bg(rgb(DANGER_SURFACE))
                .text_color(rgb(NEGATIVE))
        })
        .on_click(cx.listener(|this, _, _, cx| {
            if this.typing_forget_armed {
                crate::typing::forget();
                this.typing_forget_armed = false;
            } else {
                this.typing_forget_armed = true;
            }
            cx.notify();
        }));
        settings_pane_titled(
            "Writing",
            "typing-scroll",
            // A plain block like the General page: inside a flex column the rows did not
            // push their toggles to the right edge.
            div()
                .child(self.writing_tabs(cx))
                .child(settings_section_label("SUGGESTIONS"))
                .child(settings_panel().child(suggest_row).child(learn_row))
                .child(settings_section_label("AI HELP"))
                .child(settings_panel().child(grammar_row).child(finish_row))
                .child(settings_section_label("WHAT HELLO HAS LEARNED"))
                .child(render_profile_tiles(&[
                    (
                        Glyph::Text,
                        TINT_BLUE,
                        "Words it knows",
                        format_count(stats.words),
                    ),
                    (
                        Glyph::Layers,
                        TINT_TEAL,
                        "Sentences learned",
                        format_count(stats.sentences as usize),
                    ),
                    (
                        Glyph::Keyboard,
                        TINT_GREEN,
                        "Accepted with Tab",
                        format_count(stats.accepted as usize),
                    ),
                    (Glyph::Clock, TINT_ORANGE, last_learned_label, last_learned),
                ]))
                .child(div().h(px(12.0)))
                .child(
                    settings_panel().child(
                        settings_row(status_title, status_body, div())
                            .id("typing-status")
                            .border_b_0(),
                    ),
                )
                .child(settings_section_label("PRIVACY"))
                .child(
                    settings_panel().child(
                        settings_row(
                            "Everything stays on this Mac",
                            "What Hello learns is kept in its data folder and never leaves your Mac. The grammar check and Finish my sentence use the AI model on this Mac too; to write like you, it sees some everyday sentences from your History, without names or numbers. Password fields and secure keyboard entry are never read. Forget everything moves the learned words to the Trash.",
                            forget,
                        )
                        .border_b_0(),
                    ),
                ),
        )
    }

    fn dictionary_editor(cx: &mut Context<Self>) -> DictionaryEditor {
        let search = cx.new(|cx| TextInput::picker(cx, "Search", ""));
        let changed = cx.subscribe(&search, |_, _, _: &TextChanged, cx| cx.notify());
        let plain = |placeholder: &'static str, cx: &mut Context<Self>| ProcessingInput {
            entity: cx.new(|cx| TextInput::new(cx, placeholder, "")),
            _subscriptions: Vec::new(),
        };
        DictionaryEditor {
            dictionary: Dictionary::default(),
            saved: Dictionary::default(),
            error: None,
            search: ProcessingInput {
                entity: search,
                _subscriptions: vec![changed],
            },
            phrase: plain("Word or phrase, e.g. Anika, Lumora, GitHub", cx),
            heard_as: plain("What Hello writes instead, e.g. Annika, Anica", cx),
            body: ProcessingInput {
                entity: cx.new(|cx| {
                    TextInput::multiline(cx, "The text to paste when you say the phrase", "")
                }),
                _subscriptions: Vec::new(),
            },
            snippet: false,
            snippet_toggle: ToggleSpring::new(false),
            form_open: false,
            editing: None,
            form_error: None,
            tab: DictionaryTab::All,
        }
    }

    /// Reads the file again when the page opens, so edits made elsewhere show up.
    fn reload_dictionary(&mut self, cx: &mut Context<Self>) {
        self.close_dictionary_form(cx);
        if self.preview {
            self.dictionary.dictionary = sample_dictionary();
            return;
        }
        match Dictionary::load() {
            Ok(dictionary) => {
                self.dictionary.saved = dictionary.clone();
                self.dictionary.dictionary = dictionary;
                self.dictionary.error = None;
            }
            Err(error) => self.dictionary.error = Some(error.to_string()),
        }
    }

    fn persist_dictionary(&mut self, cx: &mut Context<Self>) {
        if !self.preview {
            let saved = std::mem::take(&mut self.dictionary.saved);
            match self.dictionary.dictionary.save_from_page(&saved) {
                Ok(()) => self.dictionary.saved = self.dictionary.dictionary.clone(),
                Err(error) => {
                    self.dictionary.saved = saved;
                    self.dictionary.error = Some(error.to_string());
                }
            }
        }
        cx.notify();
    }

    fn set_dictionary_input(input: &ProcessingInput, text: &str, cx: &mut Context<Self>) {
        input
            .entity
            .update(cx, |input, cx| input.set_text(text, cx));
    }

    fn open_dictionary_form(
        &mut self,
        editing: Option<usize>,
        phrase: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entry = editing
            .and_then(|index| self.dictionary.dictionary.entries.get(index).cloned())
            .unwrap_or_else(|| DictionaryEntry::new(phrase));
        Self::set_dictionary_input(&self.dictionary.phrase, &entry.phrase, cx);
        Self::set_dictionary_input(&self.dictionary.heard_as, &entry.heard_as, cx);
        Self::set_dictionary_input(&self.dictionary.body, &entry.body, cx);
        self.dictionary.snippet = entry.snippet;
        self.dictionary.snippet_toggle.set_enabled(entry.snippet);
        self.dictionary.editing = editing;
        self.dictionary.form_open = true;
        self.dictionary.form_error = None;
        self.dictionary.phrase.entity.focus_handle(cx).focus(window);
        cx.notify();
    }

    fn close_dictionary_form(&mut self, cx: &mut Context<Self>) {
        self.dictionary.form_open = false;
        self.dictionary.editing = None;
        self.dictionary.form_error = None;
        cx.notify();
    }

    fn save_dictionary_entry(&mut self, cx: &mut Context<Self>) {
        let phrase = self
            .dictionary
            .phrase
            .entity
            .read(cx)
            .text()
            .trim()
            .to_string();
        let heard_as = self
            .dictionary
            .heard_as
            .entity
            .read(cx)
            .text()
            .trim()
            .to_string();
        let body = self
            .dictionary
            .body
            .entity
            .read(cx)
            .text()
            .trim()
            .to_string();
        let snippet = self.dictionary.snippet;
        if phrase.is_empty() {
            self.dictionary.form_error = Some("Type the word or phrase first.");
            cx.notify();
            return;
        }
        if snippet && body.is_empty() {
            self.dictionary.form_error = Some("A snippet needs the text to paste.");
            cx.notify();
            return;
        }
        let duplicate =
            self.dictionary
                .dictionary
                .entries
                .iter()
                .enumerate()
                .any(|(index, entry)| {
                    Some(index) != self.dictionary.editing
                        && entry.phrase.trim().eq_ignore_ascii_case(&phrase)
                });
        if duplicate {
            self.dictionary.form_error = Some("That word is already in the dictionary.");
            cx.notify();
            return;
        }
        match self.dictionary.editing {
            Some(index) if index < self.dictionary.dictionary.entries.len() => {
                let entry = &mut self.dictionary.dictionary.entries[index];
                entry.phrase = phrase;
                entry.heard_as = heard_as;
                entry.snippet = snippet;
                entry.body = if snippet { body } else { String::new() };
            }
            _ => {
                let mut entry = DictionaryEntry::new(&phrase);
                entry.heard_as = heard_as;
                entry.snippet = snippet;
                entry.body = if snippet { body } else { String::new() };
                self.dictionary.dictionary.entries.push(entry);
            }
        }
        self.close_dictionary_form(cx);
        self.persist_dictionary(cx);
    }

    fn remove_dictionary_entry(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.dictionary.dictionary.entries.len() {
            return;
        }
        self.dictionary.dictionary.entries.remove(index);
        if self.dictionary.editing == Some(index) {
            self.close_dictionary_form(cx);
        } else if let Some(editing) = self.dictionary.editing
            && editing > index
        {
            self.dictionary.editing = Some(editing - 1);
        }
        self.persist_dictionary(cx);
    }

    fn toggle_dictionary_star(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(entry) = self.dictionary.dictionary.entries.get_mut(index) {
            entry.starred = !entry.starred;
            self.persist_dictionary(cx);
        }
    }

    /// "Add to Dictionary" on a History entry: opens the form with the text filled in.
    fn add_history_entry_to_dictionary(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = self
            .history_entries
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.final_text.clone())
        else {
            return;
        };
        let phrase = text
            .trim()
            .trim_end_matches(['.', '!', '?', '\u{0964}'])
            .trim()
            .to_string();
        self.select_pane(Pane::Dictionary, cx);
        self.open_dictionary_form(None, &phrase, window, cx);
    }

    fn render_dictionary_form(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let editing = self.dictionary.editing.is_some();
        let snippet = self.dictionary.snippet;
        let snippet_position = self.dictionary.snippet_toggle.render_position(window);
        let field = |label: &'static str, hint: &'static str, input: Entity<TextInput>| {
            div()
                .w_full()
                .px_4()
                .py_3()
                .border_t_1()
                .border_color(tone(LINE))
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(MUTED))
                        .child(label),
                )
                .child(input)
                .when(!hint.is_empty(), |field| {
                    field.child(div().text_size(px(10.5)).text_color(rgb(FAINT)).child(hint))
                })
        };
        let save = compact_button(if editing {
            icon_label(Glyph::Check, ON_ACCENT, "Save changes")
        } else {
            icon_label(Glyph::Plus, ON_ACCENT, "Add to dictionary")
        })
        .id("dictionary-save")
        .bg(rgb(ACCENT))
        .border_color(rgb(ACCENT))
        .text_color(rgb(ON_ACCENT))
        .on_click(cx.listener(|this, _, _, cx| this.save_dictionary_entry(cx)));
        let cancel = compact_button("Cancel")
            .id("dictionary-cancel")
            .on_click(cx.listener(|this, _, _, cx| this.close_dictionary_form(cx)));
        compact_panel()
            .child(compact_panel_header(
                panel_title(
                    Glyph::Pencil,
                    TINT_TEAL,
                    if editing { "Edit entry" } else { "New entry" },
                    if snippet {
                        "Saying the phrase pastes the snippet text."
                    } else {
                        "Hello listens for this and writes it exactly like this."
                    },
                ),
                None,
            ))
            .child(field(
                if snippet {
                    "Phrase to say"
                } else {
                    "Word or phrase"
                },
                "",
                self.dictionary.phrase.entity.clone(),
            ))
            .when(!snippet, |panel| {
                panel.child(field(
                    "Often heard as",
                    "Optional. Separate several with commas.",
                    self.dictionary.heard_as.entity.clone(),
                ))
            })
            .child(
                settings_row(
                    "Snippet",
                    "Paste a saved text, like an address or sign-off, when you say the phrase.",
                    toggle(snippet_position),
                )
                .border_t_1()
                .border_color(tone(LINE))
                .id("dictionary-snippet")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dictionary.snippet = !this.dictionary.snippet;
                    this.dictionary
                        .snippet_toggle
                        .set_enabled(this.dictionary.snippet);
                    this.dictionary.form_error = None;
                    cx.notify();
                })),
            )
            .when(snippet, |panel| {
                panel.child(field(
                    "Snippet text",
                    "",
                    self.dictionary.body.entity.clone(),
                ))
            })
            .child(
                div()
                    .w_full()
                    .px_4()
                    .py_3()
                    .border_t_1()
                    .border_color(tone(LINE))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(NEGATIVE))
                            .child(self.dictionary.form_error.unwrap_or("")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(cancel)
                            .child(save),
                    ),
            )
            .into_any_element()
    }

    fn render_dictionary(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let snippets_page = self.main_pane == Pane::Snippets;
        let query = self
            .dictionary
            .search
            .entity
            .read(cx)
            .text()
            .trim()
            .to_lowercase();
        let search = div()
            .w(px(200.0))
            .child(self.dictionary.search.entity.clone());
        let add_label = if snippets_page {
            "Add snippet"
        } else {
            "Add word"
        };
        let add = glyph_button(Glyph::Plus, add_label)
            .id("dictionary-add")
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_dictionary_form(None, "", window, cx);
                if snippets_page {
                    this.dictionary.snippet = true;
                    this.dictionary.snippet_toggle.set_enabled(true);
                }
            }));
        let header_action = div()
            .flex()
            .items_center()
            .gap_2()
            .child(search)
            .child(add)
            .into_any_element();
        let form = self
            .dictionary
            .form_open
            .then(|| self.render_dictionary_form(window, cx));
        let tab = self.dictionary.tab;
        let of_page: Vec<(usize, DictionaryEntry)> = self
            .dictionary
            .dictionary
            .sorted()
            .into_iter()
            .filter(|(_, entry)| entry.snippet == snippets_page)
            .map(|(index, entry)| (index, entry.clone()))
            .collect();
        let total = of_page.len();
        let learned_count = self
            .dictionary
            .dictionary
            .entries
            .iter()
            .filter(|entry| entry.learned && !entry.snippet)
            .count();
        let entries: Vec<(usize, DictionaryEntry)> = of_page
            .into_iter()
            .filter(|(_, entry)| {
                snippets_page
                    || match tab {
                        DictionaryTab::All => true,
                        DictionaryTab::Learned => entry.learned,
                    }
            })
            .filter(|(_, entry)| {
                query.is_empty()
                    || entry.phrase.to_lowercase().contains(&query)
                    || entry.heard_as.to_lowercase().contains(&query)
                    || entry.body.to_lowercase().contains(&query)
            })
            .collect();
        let shown = entries.len();
        let editing = self.dictionary.editing;
        let rows = entries
            .into_iter()
            .enumerate()
            .map(|(position, (index, entry))| {
                let detail = if entry.snippet {
                    entry.body.replace('\n', " \u{23ce} ")
                } else if entry.heard_as.trim().is_empty() {
                    "Spelled and capitalised as written".to_string()
                } else if entry.learned {
                    format!(
                        "Learned from your fix of {}",
                        entry.heard_as_list().join(", ")
                    )
                } else {
                    format!("Often heard as {}", entry.heard_as_list().join(", "))
                };
                let star_color = if entry.starred { TINT_ORANGE } else { FAINT };
                let group: SharedString = format!("dictionary-row-{index}").into();
                let keep = editing == Some(index);
                let reveal = |button: gpui::Stateful<Div>, always: bool| {
                    button.when(!always && !keep, |button| {
                        button
                            .invisible()
                            .group_hover(group.clone(), |style| style.visible())
                    })
                };
                div()
                    .id(("dictionary-entry", index))
                    .group(group.clone())
                    .w_full()
                    .px(px(14.0))
                    .py(px(10.0))
                    .flex()
                    .items_center()
                    .gap_3()
                    .when(position + 1 < shown, |row| {
                        row.border_b_1().border_color(tone(LINE))
                    })
                    .hover(|row| row.bg(rgb(crate::desktop_ui::NAV_HOVER)))
                    .when(editing == Some(index), |row| row.bg(tone(SURFACE_SELECTED)))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .when(entry.learned, |line| {
                                        line.child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(rgb(TINT_ORANGE))
                                                .child("\u{2726}"),
                                        )
                                    })
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(TEXT))
                                            .truncate()
                                            .child(entry.phrase.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(rgb(MUTED))
                                    .truncate()
                                    .child(detail),
                            ),
                    )
                    .child(reveal(
                        compact_button(glyph(Glyph::Star, 14.0, star_color))
                            .id(("dictionary-star", index))
                            .size(px(28.0))
                            .px_0()
                            .justify_center()
                            .flex_none()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_dictionary_star(index, cx)
                            })),
                        entry.starred,
                    ))
                    .child(reveal(
                        compact_button(glyph(Glyph::Pencil, 13.0, MUTED))
                            .id(("dictionary-edit", index))
                            .size(px(28.0))
                            .px_0()
                            .justify_center()
                            .flex_none()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_dictionary_form(Some(index), "", window, cx)
                            })),
                        false,
                    ))
                    .child(reveal(
                        compact_button(glyph(Glyph::Trash, 13.0, MUTED))
                            .id(("dictionary-remove", index))
                            .size(px(28.0))
                            .px_0()
                            .justify_center()
                            .flex_none()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.remove_dictionary_entry(index, cx)
                            })),
                        false,
                    ))
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let banner = (total == 0 && !self.dictionary.form_open).then(|| {
            if snippets_page {
                sunset_banner(
                    "Say a phrase, paste a whole text",
                    "Save an address, a sign-off or a link, then say its phrase while dictating \
                     and Hello pastes the text."
                        .into(),
                )
            } else {
                sunset_banner(
                    "Hello learns your words",
                    "Add names, brands and terms Hello should spell your way. When you fix a \
                     name right after dictating it, Hello adds it here by itself."
                        .into(),
                )
            }
        });
        let word_tab = |label: String, which: DictionaryTab| {
            let selected = !snippets_page && which == tab;
            page_tab(format!("dictionary-tab-{which:?}"), label, selected).on_click(cx.listener(
                move |this, _, _, cx| {
                    if this.main_pane != Pane::Dictionary {
                        this.select_pane(Pane::Dictionary, cx);
                    }
                    this.dictionary.tab = which;
                    cx.notify();
                },
            ))
        };
        let tabs = page_tabs()
            .child(word_tab("Words".into(), DictionaryTab::All))
            .child(word_tab(
                if learned_count > 0 {
                    format!("Learned \u{b7} {learned_count}")
                } else {
                    "Learned".into()
                },
                DictionaryTab::Learned,
            ))
            .child(
                page_tab("dictionary-tab-snippets", "Snippets".into(), snippets_page).on_click(
                    cx.listener(|this, _, _, cx| {
                        if this.main_pane != Pane::Snippets {
                            this.select_pane(Pane::Snippets, cx);
                        }
                    }),
                ),
            );
        let empty_message = if total == 0 {
            None
        } else if !query.is_empty() {
            Some("Nothing matches your search.")
        } else if !snippets_page && tab == DictionaryTab::Learned && learned_count == 0 {
            Some("Nothing learned yet. Fix a name right after dictating it and it shows up here.")
        } else {
            None
        };
        let list = (total > 0).then(|| {
            div()
                .rounded(px(PANEL_RADIUS))
                .border_1()
                .border_color(tone(LINE))
                .bg(tone(SURFACE))
                .overflow_hidden()
                .when_some(empty_message, |panel, message| {
                    panel.child(
                        div()
                            .px_4()
                            .py_4()
                            .text_size(px(12.0))
                            .text_color(rgb(MUTED))
                            .child(message),
                    )
                })
                .children(rows)
        });
        let error = self.dictionary.error.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(pane_header_with_action("Dictionary", Some(header_action)))
            .child(
                div()
                    .id("dictionary-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .px_8()
                    .pt_1()
                    .pb_7()
                    .child(
                        div().w_full().flex().justify_center().child(
                            div()
                                .w_full()
                                .max_w(px(PANE_CONTENT_WIDTH))
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_4()
                                .child(tabs)
                                .children(banner)
                                .children(form)
                                .when_some(error, |content, error| {
                                    content.child(compact_panel().child(error_message(
                                        "The dictionary could not be saved.",
                                        error,
                                    )))
                                })
                                .children(list),
                        ),
                    ),
            )
            .into_any_element()
    }
}

impl AppWindow {
    fn edit_transform(&mut self, slot: usize, window: &mut Window, cx: &mut Context<Self>) {
        let item = self
            .settings
            .transforms
            .items
            .get(slot)
            .cloned()
            .unwrap_or_default();
        self.transform_name
            .entity
            .update(cx, |input, cx| input.set_text(&item.name, cx));
        self.transform_instruction
            .entity
            .update(cx, |input, cx| input.set_text(&item.instruction, cx));
        self.transform_editing = Some(slot);
        self.transform_name.entity.focus_handle(cx).focus(window);
        cx.notify();
    }

    fn save_transform(&mut self, cx: &mut Context<Self>) {
        let Some(slot) = self.transform_editing else {
            return;
        };
        let name = self
            .transform_name
            .entity
            .read(cx)
            .text()
            .trim()
            .to_string();
        let instruction = self
            .transform_instruction
            .entity
            .read(cx)
            .text()
            .trim()
            .to_string();
        self.update_settings(cx, |settings| {
            let items = &mut settings.transforms.items;
            while items.len() < crate::transforms::SLOTS {
                items.push(crate::transforms::Transform::default());
            }
            items[slot] = crate::transforms::Transform { name, instruction };
        });
        self.transform_editing = None;
        cx.notify();
    }

    fn render_transforms(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let _ = window;
        let enabled = self.settings.transforms.enabled;
        let ai_ready = crate::polish::ready();
        let switch = div()
            .id("transforms-enabled")
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(MUTED))
                    .child("Use \u{2325}1 to \u{2325}9"),
            )
            .child(toggle(if enabled { 1.0 } else { 0.0 }))
            .on_click(cx.listener(|this, _, _, cx| {
                this.update_settings(cx, |settings| {
                    settings.transforms.enabled = !settings.transforms.enabled
                });
            }))
            .into_any_element();
        let mut items = self.settings.transforms.items.clone();
        items.resize(crate::transforms::SLOTS, Default::default());
        let editing = self.transform_editing;
        let clashes = self.transform_clashes;
        let rows: Vec<AnyElement> = items
            .into_iter()
            .enumerate()
            .map(|(slot, item)| {
                let last = slot + 1 == crate::transforms::SLOTS;
                if editing == Some(slot) {
                    return div()
                        .w_full()
                        .px(px(14.0))
                        .py(px(12.0))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .when(!last, |row| row.border_b_1().border_color(tone(LINE)))
                        .bg(tone(SURFACE_SELECTED))
                        .child(self.transform_name.entity.clone())
                        .child(
                            div()
                                .h(px(72.0))
                                .child(self.transform_instruction.entity.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(compact_button("Cancel").id("transform-cancel").on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.transform_editing = None;
                                        cx.notify();
                                    }),
                                ))
                                .child(glyph_button(Glyph::Check, "Save").id("transform-save").on_click(
                                    cx.listener(|this, _, _, cx| this.save_transform(cx)),
                                )),
                        )
                        .into_any_element();
                }
                let group: SharedString = format!("transform-row-{slot}").into();
                div()
                    .id(("transform", slot))
                    .group(group.clone())
                    .w_full()
                    .px(px(14.0))
                    .py(px(11.0))
                    .flex()
                    .items_center()
                    .gap_3()
                    .when(!last, |row| row.border_b_1().border_color(tone(LINE)))
                    .hover(|row| row.bg(rgb(crate::desktop_ui::NAV_HOVER)))
                    .child(
                        div()
                            .flex_none()
                            .w(px(38.0))
                            .h(px(24.0))
                            .rounded(px(6.0))
                            .bg(rgb(0x2c2c31))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(TEXT_SOFT))
                            .child(format!("\u{2325}{}", slot + 1)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(if item.name.is_empty() {
                                        FAINT
                                    } else {
                                        TEXT
                                    }))
                                    .child(if item.name.is_empty() {
                                        "Empty".to_string()
                                    } else {
                                        item.name.clone()
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(rgb(MUTED))
                                    .truncate()
                                    .child(item.instruction.clone()),
                            )
                            .when(clashes[slot], |column| {
                                column.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(rgb(crate::desktop_ui::TINT_ORANGE))
                                        .child(format!(
                                            "macOS also uses \u{2325}{} on this Mac. Change it in System Settings \u{203a} Keyboard \u{203a} Keyboard Shortcuts.",
                                            slot + 1
                                        )),
                                )
                            }),
                    )
                    .child(
                        compact_button(glyph(Glyph::Pencil, 13.0, MUTED))
                            .id(("transform-edit", slot))
                            .size(px(28.0))
                            .px_0()
                            .justify_center()
                            .flex_none()
                            .invisible()
                            .group_hover(group.clone(), |style| style.visible())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.edit_transform(slot, window, cx)
                            })),
                    )
                    .into_any_element()
            })
            .collect();
        let customised = self.settings.transforms.items != crate::transforms::defaults();
        let notice = if !ai_ready {
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(rgb(MUTED))
                            .child("Transforms use the AI model. Turn on AI polish in Settings › Dictation first."),
                    )
                    .child(
                        glyph_button(Glyph::Gear, "Open Dictation settings")
                            .id("transforms-open-polish")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.select_pane(Pane::Settings, cx)
                            })),
                    )
                    .into_any_element(),
            )
        } else {
            None
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(pane_header_with_action("Writing", Some(switch)))
            .child(
                div()
                    .id("transforms-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .px_8()
                    .pt_1()
                    .pb_7()
                    .child(
                        div().w_full().flex().justify_center().child(
                            div()
                                .w_full()
                                .max_w(px(PANE_CONTENT_WIDTH))
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_4()
                                .child(self.writing_tabs(cx))
                                .child(sunset_banner(
                                    "Rewrite any text with one key",
                                    "Select text in any app and press \u{2325} with a number. The AI \
                                     model on this Mac rewrites it in place. Press \u{2318}Z in the app \
                                     to get the original back."
                                        .into(),
                                ))
                                .children(notice)
                                .child(
                                    settings_panel().child(
                                        settings_row(
                                            "Rewrite selected text by voice",
                                            "Select text, hold the shortcut and say what to do, like \u{201c}make this shorter\u{201d} or \u{201c}translate to English\u{201d}. Hello rewrites the selection instead of typing.",
                                            toggle(if self.settings.transforms.voice { 1.0 } else { 0.0 }),
                                        )
                                        .id("transforms-voice")
                                        .border_b_0()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.update_settings(cx, |settings| {
                                                settings.transforms.voice = !settings.transforms.voice
                                            });
                                        })),
                                    ),
                                )
                                .child(
                                    div()
                                        .rounded(px(PANEL_RADIUS))
                                        .border_1()
                                        .border_color(tone(LINE))
                                        .bg(tone(SURFACE))
                                        .overflow_hidden()
                                        .flex()
                                        .flex_col()
                                        .children(rows),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .child(
                                            div()
                                                .flex_1()
                                                .text_size(px(11.5))
                                                .text_color(rgb(FAINT))
                                                .child(if enabled {
                                                    "While this is on, \u{2325}1 to \u{2325}9 no longer type their symbols."
                                                } else {
                                                    "Off: \u{2325}1 to \u{2325}9 type their usual symbols. Turn on Use \u{2325}1 to \u{2325}9 above."
                                                }),
                                        )
                                        .when(customised, |row| {
                                            row.child(
                                                compact_button(icon_label(Glyph::Reset, TEXT_SOFT, "Reset to defaults"))
                                                    .id("transforms-reset")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.transform_editing = None;
                                                        this.update_settings(cx, |settings| {
                                                            settings.transforms.items =
                                                                crate::transforms::defaults()
                                                        });
                                                    })),
                                            )
                                        }),
                                ),
                        ),
                    ),
            )
            .into_any_element()
    }
}

/// Entries for `hello preview dictionary`.
fn sample_dictionary() -> Dictionary {
    let mut anika = DictionaryEntry::new("Anika");
    anika.heard_as = "Annika, Anica".into();
    anika.starred = true;
    let mut sign_off = DictionaryEntry::new("my sign-off");
    sign_off.snippet = true;
    sign_off.body = "Best regards,\nAlex Rahman".into();
    let mut tanvir = DictionaryEntry::new("Tanvir");
    tanvir.heard_as = "Tamir".into();
    tanvir.learned = true;
    Dictionary {
        entries: vec![
            DictionaryEntry::new("Brightline"),
            anika,
            tanvir,
            DictionaryEntry::new("Lumora"),
            sign_off,
        ],
    }
}

fn detail_placeholder(message: &'static str) -> AnyElement {
    div()
        .flex_1()
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0))
        .text_color(rgb(FAINT))
        .child(message)
        .into_any_element()
}

fn detail_row(label: &'static str, value: impl Into<String>) -> AnyElement {
    detail_row_with(label, value.into().into_any_element())
}

/// A detail row whose value is any element, such as an app's icon and name.
fn detail_row_with(label: &'static str, value: AnyElement) -> AnyElement {
    div()
        .py_3()
        .flex()
        .items_start()
        .gap_4()
        .border_b_1()
        .border_color(tone(LINE))
        .child(
            div()
                .w(px(92.0))
                .flex_none()
                .text_size(px(11.0))
                .text_color(rgb(FAINT))
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .text_size(px(12.0))
                .line_height(px(18.0))
                .text_color(rgb(TEXT_SOFT))
                .child(value),
        )
        .into_any_element()
}

/// Badge glyph and tint for a command group, by what the group does.
fn command_group_style(task: &str) -> (Glyph, u32) {
    let task = task.to_lowercase();
    if task.contains("voice") {
        (Glyph::Sparkles, TINT_PURPLE)
    } else if task.contains("keyboard") || task.contains("key") {
        (Glyph::Keyboard, TINT_BLUE)
    } else if task.contains("dictation") || task.contains("text") {
        (Glyph::Mic, TINT_GREEN)
    } else if task.contains("browser") || task.contains("web") || task.contains("tab") {
        (Glyph::Globe, TINT_TEAL)
    } else if task.contains("window") || task.contains("app") {
        (Glyph::Apps, TINT_ORANGE)
    } else if task.contains("mode") {
        (Glyph::Layers, TINT_INDIGO)
    } else if task.contains("media") || task.contains("music") {
        (Glyph::Speed, TINT_PINK)
    } else {
        (Glyph::Cursor, TINT_GRAY)
    }
}

fn command_task(command: &CommandInfo) -> String {
    if let Some(group) = &command.group {
        return group.clone();
    }
    if command.id.starts_with("mode.") {
        "Voice control".into()
    } else if command.id.starts_with("dictation.") {
        "Dictation".into()
    } else if command.id.starts_with("meeting.") {
        "Meetings".into()
    } else {
        match command.description.as_str() {
            "Open application" => "Open applications",
            "Open website" => "Open websites",
            "Navigate active tab" => "Browser navigation",
            "Use keyboard shortcut" => "Keyboard",
            "Use application shortcut" | "Open application destination" => "Application navigation",
            _ => "Other",
        }
        .into()
    }
}

fn merged_catalog(compiled: &[CatalogCommand], personal: &StatusSnapshot) -> Vec<CatalogCommand> {
    let mut commands = compiled.to_vec();
    commands.extend(personal.catalog.iter().filter_map(|command| {
        let (phrase, aliases) = command.phrases.split_first()?;
        Some(CatalogCommand {
            task: command.group.clone(),
            scope: match &command.context {
                StatusContext::Global => CommandScope::Global,
                StatusContext::Application { application } => {
                    CommandScope::Application(application.clone())
                }
                StatusContext::BrowserHost { browser_host } => {
                    CommandScope::Browser(browser_host.clone())
                }
            },
            phrase: phrase.clone(),
            aliases: aliases.to_vec(),
            description: command.description.clone(),
            id: command.id.clone(),
        })
    }));
    commands
}

fn open_path(path: &std::path::Path) {
    if let Err(error) = ProcessCommand::new("/usr/bin/open").arg(path).spawn() {
        tracing::error!(%error, path = %path.display(), "could not open personal command path");
    }
}

fn command_scope(scope: &CommandScope) -> String {
    match scope {
        CommandScope::Sleeping | CommandScope::Global => "Global".into(),
        CommandScope::Application(application) => application.clone(),
        CommandScope::Browser(host) => host.clone(),
    }
}

/// The badge tint and name colour for one of the other people in a meeting.
fn speaker_tint(speaker: Option<u32>) -> (u32, u32) {
    const PALETTE: [(u32, u32); 6] = [
        (TINT_PURPLE, 0xd7a6f5),
        (TINT_ORANGE, 0xffc069),
        (TINT_GREEN, 0x7ee2a0),
        (TINT_PINK, 0xff8fa8),
        (TINT_TEAL, 0x8fe3f0),
        (TINT_INDIGO, 0xa9a8ff),
    ];
    match speaker {
        Some(id) if id > 0 => PALETTE[(id as usize - 1) % PALETTE.len()],
        _ => PALETTE[0],
    }
}

/// A failed or interrupted note's line in the list: what went wrong, in a few words.
fn meeting_failure_label(meeting: &MeetingManifest) -> String {
    let status = meeting_status(meeting.status);
    let reason = match meeting.error.as_deref() {
        Some(error) if meeting::is_permission_failure(error) => "Hello couldn't hear the call",
        Some(_) if meeting.status == MeetingStatus::Failed => "open it to see why",
        _ if meeting_duration(meeting) >= 1_000 => {
            return format!(
                "{status} after {}",
                meeting_length_label(meeting_duration(meeting))
            );
        }
        _ => "nothing was recorded",
    };
    format!("{status}: {reason}")
}

fn meeting_status(status: MeetingStatus) -> &'static str {
    match status {
        MeetingStatus::Starting => "Starting",
        MeetingStatus::Recording => "Recording",
        MeetingStatus::Transcribing => "Finalizing",
        MeetingStatus::Complete => "Complete",
        MeetingStatus::Interrupted => "Interrupted",
        MeetingStatus::Failed => "Failed",
    }
}

fn pane_list_card(
    id: &'static str,
    empty: Option<&'static str>,
    error_title: &'static str,
    error: Option<String>,
    rows: Vec<AnyElement>,
) -> gpui::Stateful<Div> {
    pane_list(id, empty, error_title, error)
        .rounded(px(PANEL_RADIUS))
        .border_1()
        .border_color(tone(LINE))
        .bg(tone(SURFACE))
        .overflow_x_hidden()
        .when(!rows.is_empty(), |list| {
            list.child(
                div()
                    .w(px(PANE_LIST_WIDTH - 2.0))
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(rows),
            )
        })
}

fn timestamped_list_row(
    id: (&'static str, usize),
    selected: bool,
    age: String,
    body: Div,
) -> gpui::Stateful<Div> {
    list_row(selected)
        .id(id)
        .flex_row()
        .items_start()
        .justify_between()
        .gap_3()
        .child(body.min_w(px(0.0)))
        .child(
            div()
                .flex_none()
                .text_size(px(10.0))
                .text_color(rgb(if selected { TEXT_SOFT } else { FAINT }))
                .child(age),
        )
}

/// "52 min", "1 h 05 min" or "40 s" for a meeting or pause length.
fn meeting_length_label(milliseconds: u64) -> String {
    let seconds = milliseconds / 1_000;
    match seconds {
        0..=59 => format!("{seconds} s"),
        60..=3_599 => format!("{} min", seconds / 60),
        _ => format!("{} h {:02} min", seconds / 3_600, seconds % 3_600 / 60),
    }
}

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

/// Whether macOS lets Hello record system audio for meeting notes.
fn screen_capture_allowed() -> bool {
    // SAFETY: a side-effect-free permission query.
    unsafe { CGPreflightScreenCaptureAccess() }
}

/// Hello's bundle identifier, the key of its privacy entries.
const BUNDLE_ID: &str = "app.hello.dictation";

/// Asks macOS to let Hello hear calls and opens the Screen & System Audio Recording list.
///
/// While Hello is refused, its own entry is cleared first (the owner's choice,
/// 2026-10-18): an entry made for an older signature of Hello shows "on" in System
/// Settings yet denies the capture, and only a fresh entry fixes that. macOS then asks
/// again and stores the current signature. Nothing else in the privacy settings is touched.
fn request_screen_capture_access() {
    if !screen_capture_allowed() {
        match ProcessCommand::new("/usr/bin/tccutil")
            .args(["reset", "ScreenCapture", BUNDLE_ID])
            .output()
        {
            Ok(output) if output.status.success() => {
                tracing::info!("cleared Hello's own screen and audio recording entry");
            }
            Ok(output) => tracing::warn!(
                stderr = %String::from_utf8_lossy(&output.stderr).trim(),
                "could not clear Hello's screen and audio recording entry"
            ),
            Err(error) => tracing::warn!(%error, "could not run tccutil"),
        }
    }
    // SAFETY: shows the system prompt when Hello has no entry; returns current access.
    let _ = unsafe { CGRequestScreenCaptureAccess() };
    if let Err(error) = ProcessCommand::new("/usr/bin/open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
        .spawn()
    {
        tracing::error!(%error, "could not open Screen Recording settings");
    }
}

fn log_meeting_request_error(error: TrySendError<MeetingRequest>) {
    match error {
        TrySendError::Full(_) => tracing::warn!("meeting controller is busy"),
        TrySendError::Disconnected(_) => tracing::error!("meeting controller is unavailable"),
    }
}

fn meeting_duration(meeting: &MeetingManifest) -> u64 {
    meeting.duration_ms.unwrap_or_else(|| {
        if matches!(
            meeting.status,
            MeetingStatus::Starting | MeetingStatus::Recording
        ) {
            now_ms().saturating_sub(meeting.created_at_ms)
        } else {
            meeting
                .ended_at_ms
                .map_or(0, |ended| ended.saturating_sub(meeting.created_at_ms))
        }
    })
}

fn activity_context(reader: &EventReader) -> (Option<String>, Option<String>) {
    reader
        .current_context()
        .map(|(application, browser_url)| {
            (
                application.clone(),
                browser_url
                    .as_deref()
                    .and_then(|url| url::Url::parse(url).ok())
                    .and_then(|url| url.host_str().map(str::to_owned)),
            )
        })
        .unwrap_or_default()
}

fn event_age(timestamp_ms: u64) -> String {
    let seconds = now_ms().saturating_sub(timestamp_ms) / 1_000;
    match seconds {
        0..=59 => format!("{seconds}s ago"),
        60..=3_599 => format!("{}m ago", seconds / 60),
        3_600..=86_399 => format!("{}h ago", seconds / 3_600),
        _ => format!("{}d ago", seconds / 86_400),
    }
}

fn event_summary(event: &VoiceEvent) -> String {
    match event {
        VoiceEvent::SessionStarted { .. } => "Hello session started".into(),
        VoiceEvent::State { state, device, .. } => match state {
            VoiceState::Sleeping => "Voice commands went to sleep".into(),
            VoiceState::Listening => format!("Voice commands resumed on {device}"),
            VoiceState::Dictating => format!("Dictation started on {device}"),
            VoiceState::Transcribing => "Dictation is being transcribed".into(),
            VoiceState::Stopping => "Hello is stopping".into(),
        },
        VoiceEvent::Transcript {
            phase,
            latency_ms,
            text,
            ..
        } => match phase {
            TranscriptPhase::Started => "Speech recognition started".into(),
            TranscriptPhase::Updated => format!("Heard \"{text}\" so far"),
            TranscriptPhase::Completed => format!("Heard \"{text}\" in {latency_ms} ms"),
        },
        VoiceEvent::Command {
            heard,
            command,
            outcome,
            ..
        } => {
            let command = command.as_deref().unwrap_or("an unmatched command");
            match outcome {
                CommandOutcome::Ignored => format!("Ignored \"{heard}\""),
                CommandOutcome::Woke => format!("\"{heard}\" woke Hello"),
                CommandOutcome::Slept => format!("\"{heard}\" put voice commands to sleep"),
                CommandOutcome::Submitted => format!("Sent {command} for \"{heard}\""),
                CommandOutcome::Executed => format!("Ran {command} for \"{heard}\""),
                CommandOutcome::Failed(error) => format!("Could not run {command}: {error}"),
            }
        }
        VoiceEvent::Dictation {
            phase,
            text,
            processing,
            ..
        } => {
            let description = match phase {
                DictationPhase::Started => "Dictation started".into(),
                DictationPhase::Discarded => "A brief dictation was discarded".into(),
                DictationPhase::Cancelled => "Dictation was cancelled".into(),
                DictationPhase::Transcribing => "Dictation is being transcribed".into(),
                DictationPhase::Pasted => text_or("Dictation was pasted", text),
                DictationPhase::Edited => text_or("Selected text was edited", text),
                DictationPhase::Logged => text_or("Journal entry was saved", text),
                DictationPhase::Repasted => text_or("The last dictation was pasted again", text),
                DictationPhase::MeetingPasted => text_or("New meeting transcript was pasted", text),
                DictationPhase::Failed(error) => format!("Dictation failed: {error}"),
            };
            processing
                .as_ref()
                .map_or(description.clone(), |processing| {
                    processing.fallback.as_ref().map_or_else(
                        || {
                            format!(
                                "{description} · {} profile · {} ms",
                                processing.profile, processing.latency_ms
                            )
                        },
                        |error| {
                            format!(
                                "{description} · {} profile fell back to raw after {} ms: {}",
                                processing.profile, processing.latency_ms, error
                            )
                        },
                    )
                })
        }
        VoiceEvent::Context {
            application,
            browser_url,
            ..
        } => match (application, browser_url) {
            (Some(application), Some(url)) => format!("Context changed to {application} / {url}"),
            (Some(application), None) => format!("Context changed to {application}"),
            _ => "Foreground context became unavailable".into(),
        },
        VoiceEvent::ApiServerStarted { port, .. } => {
            format!("Local API started on port {port}")
        }
        VoiceEvent::ApiServerStopped { .. } => "Local API stopped".into(),
        VoiceEvent::ApiAuthFailed { method, path, .. } => {
            format!("Rejected unauthenticated {method} {path}")
        }
    }
}

fn text_or(prefix: &str, text: &str) -> String {
    if text.is_empty() {
        prefix.into()
    } else {
        format!("{prefix}: \"{text}\"")
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_second_click_on_a_menu_button_closes_the_menu() {
        let press = |x: f32, y: f32| {
            gpui::ClickEvent::Mouse(gpui::MouseClickEvent {
                down: MouseDownEvent {
                    position: gpui::point(px(x), px(y)),
                    ..Default::default()
                },
                ..Default::default()
            })
        };
        let closed_here = Some((MenuKey::HomeRow(7), gpui::point(px(40.0), px(12.0))));
        // The press that closed the ⋯ menu is the click on its own button: stay closed.
        assert!(click_closed_menu(
            closed_here,
            MenuKey::HomeRow(7),
            &press(40.0, 12.0)
        ));
        // A later click on the button opens it again.
        assert!(!click_closed_menu(
            None,
            MenuKey::HomeRow(7),
            &press(40.0, 12.0)
        ));
        // Closing one menu by clicking another menu's button opens that other menu.
        assert!(!click_closed_menu(
            closed_here,
            MenuKey::HomeRow(8),
            &press(40.0, 12.0)
        ));
        assert!(!click_closed_menu(
            closed_here,
            MenuKey::HistoryApps,
            &press(40.0, 12.0)
        ));
        // A click somewhere else does not count.
        assert!(!click_closed_menu(
            closed_here,
            MenuKey::HomeRow(7),
            &press(90.0, 12.0)
        ));
        // Keyboard clicks never close a menu.
        assert!(!click_closed_menu(
            closed_here,
            MenuKey::HomeRow(7),
            &gpui::ClickEvent::Keyboard(Default::default())
        ));
    }

    #[gpui::test]
    fn sidebar_icon_buttons_say_their_name_on_hover(cx: &mut gpui::TestAppContext) {
        struct Footer;

        impl Render for Footer {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(
                    sidebar_icon_button(NavigationIcon::Preferences, false)
                        .debug_selector(|| "settings-button".into())
                        .id("settings")
                        .tooltip(hint("Settings")),
                )
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| Footer);
        cx.run_until_parked();
        let button = cx.debug_bounds("settings-button").unwrap();
        assert!(cx.debug_bounds("hint").is_none());
        cx.simulate_mouse_move(button.center(), None, GpuiModifiers::default());
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert!(cx.debug_bounds("hint").is_some());
    }
    use crate::personal_commands::StatusExecution;

    fn editor_fixture(window: &mut Window, cx: &mut Context<AppWindow>) -> AppWindow {
        AppWindow::new(
            PathBuf::from("unused-preview-events.ndjson"),
            crate::config::voice_control(),
            sync_channel(1).0,
            crate::dictation_indicator::channel().0,
            None,
            None,
            Some(AppWindowPreview {
                pane: DeveloperPane::Modes,
                transcription_picker: None,
                onboarding: false,
                confirm_model_deletion: false,
                open_transformation_picker: false,
                select_global_mode: true,
                permissions_missing: false,
                model_missing: false,
                command_model_missing: false,
                open_history_retention: false,
                confirm_release_microphone: false,
                update_available: false,
            }),
            window,
            cx,
        )
    }

    #[gpui::test]
    fn an_item_opens_on_its_own_page_and_goes_back_to_the_list(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(editor_fixture);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                // A dictation stays open behind Settings.
                view.history = preview_history();
                view.select_pane(Pane::History, cx);
                let id = view.history_entries.first().expect("sample history").id;
                assert!(
                    !view.shows_detail(Pane::History),
                    "a page opens on its list"
                );
                view.open_history_entry(id, cx);
                assert!(view.shows_detail(Pane::History));

                // Settings open over the page and leave it as it was.
                view.select_pane(Pane::Advanced, cx);
                assert!(view.shows_detail(Pane::History));

                view.close_settings_sheet(cx);
                assert!(view.shows_detail(Pane::History));
                view.close_detail(cx);
                assert!(!view.shows_detail(Pane::History));

                // Another page starts on its own list.
                view.detail_open = true;
                view.select_pane(Pane::Meetings, cx);
                assert!(!view.detail_open);

                // An item that is gone falls back to the list.
                view.select_pane(Pane::History, cx);
                view.detail_open = true;
                view.selected_history = Some(u64::MAX);
                assert!(!view.shows_detail(Pane::History));
            })
        });
    }

    #[gpui::test]
    fn login_item_response_reconciles_optimistic_toggle_and_unknown_state(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(editor_fixture);
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.launch_at_login_status = None;
                assert!(view.apply_login_item_response(LoginItemResponse {
                    request: LoginItemRequest::Status,
                    result: Ok(LoginItemStatus::Disabled),
                }));
                assert_eq!(view.launch_at_login_status, Some(LoginItemStatus::Disabled));
                view.launch_at_login_toggle.set_enabled(true);
                view.launch_at_login_error = Some("Registration failed".into());
                // Even with unchanged confirmed status and error, rollback needs a redraw.
                assert!(view.apply_login_item_response(LoginItemResponse {
                    request: LoginItemRequest::SetEnabled(true),
                    result: Err(crate::login_item::LoginItemFailure {
                        status: Some(LoginItemStatus::Disabled),
                        message: "Registration failed".into(),
                    }),
                }));
                assert!(!view.launch_at_login_toggle.enabled());
                assert!(!view.apply_login_item_response(LoginItemResponse {
                    request: LoginItemRequest::SetEnabled(true),
                    result: Err(crate::login_item::LoginItemFailure {
                        status: Some(LoginItemStatus::Disabled),
                        message: "Registration failed".into(),
                    }),
                }));
                // Clearing only the error still needs a redraw.
                assert!(view.apply_login_item_response(LoginItemResponse {
                    request: LoginItemRequest::SetEnabled(false),
                    result: Ok(LoginItemStatus::Disabled),
                }));
                assert!(view.launch_at_login_error.is_none());
                assert!(view.apply_login_item_response(LoginItemResponse {
                    request: LoginItemRequest::SetEnabled(true),
                    result: Ok(LoginItemStatus::RequiresApproval),
                }));
                assert_eq!(
                    view.launch_at_login_status,
                    Some(LoginItemStatus::RequiresApproval)
                );
                assert!(view.launch_at_login_error.is_none());
                assert!(view.apply_login_item_response(LoginItemResponse {
                    request: LoginItemRequest::Status,
                    result: Ok(LoginItemStatus::Enabled),
                }));
                assert!(view.launch_at_login_toggle.enabled());
                assert!(!view.apply_login_item_response(LoginItemResponse {
                    request: LoginItemRequest::Status,
                    result: Ok(LoginItemStatus::Enabled),
                }));
            });
        });
    }

    fn reject_settings_save(_: &AppSettings) -> color_eyre::Result<()> {
        Err(color_eyre::eyre::eyre!("fixture persistence failure"))
    }

    #[gpui::test]
    fn model_deletion_confirms_first_and_spares_the_dictation_model(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(editor_fixture);
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.transcription_preview_installed = Some(true);
                view.transcription_picker_language = Some("en".into());
                let current = definition(view.settings.transcription.model);
                let other = crate::transcription_models::choices_for_runtime("en")
                    .into_iter()
                    .map(|choice| choice.model)
                    .find(|model| {
                        matches!(model.runtime, ModelRuntime::Gguf(_)) && model.id != current.id
                    })
                    .unwrap();

                assert_eq!(
                    view.transcription_model_deletion(current, true),
                    ModelDeletion::Unavailable
                );
                assert_eq!(
                    view.transcription_model_deletion(other, false),
                    ModelDeletion::Unavailable
                );
                assert_eq!(
                    view.transcription_model_deletion(other, true),
                    ModelDeletion::Offered
                );

                view.delete_transcription_model(other);
                assert_eq!(
                    view.transcription_model_deletion(other, true),
                    ModelDeletion::Confirming
                );
                view.clear_transcription_error();
                assert_eq!(
                    view.transcription_model_deletion(other, true),
                    ModelDeletion::Offered
                );

                view.delete_transcription_model(other);
                view.delete_transcription_model(other);
                assert_eq!(view.transcription_deletion, None);
                assert_eq!(view.transcription_deletion_error, None);

                view.transcription_status.model = Some(other.id);
                assert_eq!(
                    view.transcription_model_deletion(other, true),
                    ModelDeletion::Unavailable
                );
            });
        });
    }

    #[gpui::test]
    fn activity_log_is_only_read_when_an_observing_pane_needs_it(cx: &mut gpui::TestAppContext) {
        let path = std::env::temp_dir().join(format!(
            "hello-lazy-activity-{}-{}.ndjson",
            std::process::id(),
            now_ms()
        ));
        std::fs::write(&path, b"{\"kind\":\"context\",\"timestamp_ms\":1,\"application\":\"Fixture\",\"browser_url\":null}\n").unwrap();
        let (view, cx) = cx.add_window_view(editor_fixture);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.event_reader = EventReader::open(&path);
                view.pane = Pane::Settings;
                view.reload_events();
                assert!(view.event_reader.events().is_empty());
                view.select_pane(Pane::Commands, cx);
                assert_eq!(view.current_context.0.as_deref(), Some("Fixture"));

                std::fs::write(
                    &path,
                    b"{\"kind\":\"session_started\",\"timestamp_ms\":2}\n",
                )
                .unwrap();
                view.select_pane(Pane::Settings, cx);
                view.reload_events();
                assert_eq!(view.current_context.0.as_deref(), Some("Fixture"));
                view.select_pane(Pane::Activity, cx);
                assert_eq!(view.current_context, (None, None));
                assert_eq!(view.activity.session_started_at, Some(2));
            });
        });
        std::fs::remove_file(path).unwrap();
    }

    #[gpui::test]
    fn failed_shortcut_save_stays_in_capture_and_preserves_pending_edits(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(editor_fixture);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.settings.transcription.recognition_hints = "Unsaved vocabulary".into();
                view.schedule_settings_save(cx);
                let generation = view.settings_save_generation;
                let before = serde_json::to_value(&view.settings).unwrap();
                view.settings_save_override = Some(reject_settings_save);
                view.hotkey_capture = HotkeyCaptureState::Listening {
                    kind: HotkeyKind::Dictation,
                    modifiers: HotkeyModifiers::default(),
                    message: None,
                    started_at: Instant::now(),
                };
                let binding = HotkeyBinding {
                    modifiers: HotkeyModifiers {
                        control: Some(ModifierSide::Either),
                        ..Default::default()
                    },
                    key: None,
                };
                view.save_hotkey_binding(binding.clone(), cx);
                assert!(view.hotkey_capture.is_listening());
                assert_eq!(serde_json::to_value(&view.settings).unwrap(), before);
                assert!(view.settings_dirty);
                assert_eq!(view.settings_save_generation, generation);
                assert_eq!(
                    view.settings_load_error.as_deref(),
                    Some("fixture persistence failure")
                );

                // An immediate retry commits the unrelated draft as well, and only
                // then ends capture and invalidates the earlier debounce.
                view.settings_save_override = None;
                view.save_hotkey_binding(binding.clone(), cx);
                assert!(matches!(
                    view.hotkey_capture,
                    HotkeyCaptureState::Saved { .. }
                ));
                assert_eq!(view.settings.dictation_hotkey, binding);
                assert_eq!(
                    view.settings.transcription.recognition_hints,
                    "Unsaved vocabulary"
                );
                assert!(!view.settings_dirty);
                assert_ne!(view.settings_save_generation, generation);
                assert!(view.settings_load_error.is_none());
            })
        });
    }

    #[gpui::test]
    fn failed_retention_save_keeps_previous_choice_and_reports_the_error(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(editor_fixture);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.settings_save_override = Some(reject_settings_save);
                view.set_history_retention(HistoryRetention::Off, cx);
                assert_eq!(view.settings.history_retention, HistoryRetention::Week);
                assert_eq!(
                    view.settings_load_error.as_deref(),
                    Some("fixture persistence failure")
                );
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("settings-error").is_some());
    }

    #[gpui::test]
    fn mode_rows_preserve_edits_across_add_delete_and_supersede_old_debounces(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(editor_fixture);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let name = view
                    .mode_inputs_for(ModeSelection::Custom(0))
                    .name
                    .entity
                    .clone();
                name.update(cx, |input, cx| input.set_text("Pending mode name", cx));
                view.sync_processing_settings(cx);
                assert!(view.settings_dirty);
                let pending_generation = view.settings_save_generation;

                view.settings_save_override = Some(reject_settings_save);
                assert!(view.add_mode(cx).is_none());
                view.delete_mode(0, cx);
                assert_eq!(view.mode_editors.modes.len(), 1);
                assert_eq!(
                    view.settings_candidate().dictation_processing.modes[0].name,
                    "Pending mode name"
                );
                assert_eq!(
                    view.settings.dictation_processing.modes[0].name,
                    "Work notes"
                );
                assert_eq!(view.settings_save_generation, pending_generation);

                view.settings_save_override = None;
                assert!(view.add_mode(cx) == Some(ModeSelection::Custom(1)));
                assert_eq!(view.mode_editors.modes.len(), 2);
                assert_eq!(
                    view.settings.dictation_processing.modes[0].name,
                    "Pending mode name"
                );
                let second_name = view
                    .mode_inputs_for(ModeSelection::Custom(1))
                    .name
                    .entity
                    .clone();
                second_name.update(cx, |input, cx| input.set_text("Survivor", cx));
                view.sync_processing_settings(cx);
                view.delete_mode(0, cx);
                assert_eq!(view.mode_editors.modes.len(), 1);
                assert_eq!(
                    view.mode_settings(ModeSelection::Custom(0)).name,
                    "Survivor"
                );
                assert_eq!(view.settings.dictation_processing.modes[0].name, "Survivor");
                assert!(!view.settings_dirty);

                // If either obsolete debounce writes, the injected failure becomes
                // visible and makes the assertions below fail.
                view.settings_save_override = Some(reject_settings_save);
            })
        });
        cx.run_until_parked();
        cx.background_executor
            .advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                assert!(view.settings_load_error.is_none());
                assert!(!view.settings_dirty);
                let name = view
                    .mode_inputs_for(ModeSelection::Custom(0))
                    .name
                    .entity
                    .clone();
                name.update(cx, |input, cx| input.set_text("Later draft", cx));
                view.sync_processing_settings(cx);
            })
        });
        cx.run_until_parked();
        cx.background_executor
            .advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                assert!(view.settings_dirty);
                assert_eq!(
                    view.settings_load_error.as_deref(),
                    Some("fixture persistence failure")
                );
                assert_eq!(
                    view.settings_candidate().dictation_processing.modes[0].name,
                    "Later draft"
                );
                assert_eq!(view.settings.dictation_processing.modes[0].name, "Survivor");
            })
        });
    }

    #[gpui::test]
    fn settings_content_stays_inside_the_pane_at_supported_widths(cx: &mut gpui::TestAppContext) {
        struct SettingsLayout;

        impl Render for SettingsLayout {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                window_frame()
                    .child(sidebar_frame().w(px(SIDEBAR_WIDTH)))
                    .child(
                        div().flex_1().min_w_0().h_full().child(settings_pane(
                            div()
                                .child(settings_panel().child(settings_row(
                                    "Microphone",
                                    "Automatically chooses the preferred available input",
                                    disclosure_button("Automatic"),
                                )))
                                .child(settings_copy(
                                    "Release the microphone when idle?",
                                    "Hello will open the microphone when you press the shortcut. This adds a start-up delay and removes pre-roll, so the beginning of speech may be missed if you speak right away.",
                                )),
                        )),
                    )
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| SettingsLayout);
        for width in [MINIMUM_WIDTH, WINDOW_WIDTH, 1400.0] {
            cx.simulate_resize(size(px(width), px(MINIMUM_HEIGHT)));
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            let column = cx
                .debug_bounds("settings-content")
                .expect("content was rendered");
            let sidebar = SIDEBAR_WIDTH;
            let available = width - sidebar - 64.0;
            let expected_width = available.min(PANE_CONTENT_WIDTH);
            assert_eq!(column.size.width, px(expected_width));
            assert_eq!(
                column.origin.x,
                px(sidebar + 32.0 + (available - expected_width) / 2.0)
            );
        }
    }

    #[test]
    fn history_rows_stop_at_a_word() {
        assert_eq!(history_preview("Make it\nlife.", 66), "Make it life.");
        let long = "Make sure all the company you know, like every product we add based on the company and its brand";
        let preview = history_preview(long, 66);
        assert!(preview.ends_with('\u{2026}'));
        assert!(preview.chars().count() <= 67);
        let shown = preview.trim_end_matches('\u{2026}');
        assert!(long.starts_with(shown));
        assert_eq!(long.as_bytes()[shown.len()], b' ', "cut between words");
    }

    #[test]
    fn command_model_failure_has_recovery_without_blocking_dictation() {
        assert!(command_model_notice(&CommandModelStatus::Ready).is_none());
        assert!(command_model_notice(&CommandModelStatus::Disabled).is_none());
        assert_eq!(
            command_model_notice(&CommandModelStatus::Loading)
                .unwrap()
                .0,
            "Preparing voice commands"
        );
        let (_, description) = command_model_notice(&CommandModelStatus::Failed).unwrap();
        assert!(description.contains("Retry"));
        assert!(description.contains("dictation is unaffected"));
    }

    #[test]
    fn opening_the_app_prioritizes_settings_and_missing_permissions() {
        assert_eq!(Pane::default(), Pane::Home);
        let ready = SetupStatus {
            microphone: PermissionState::Ready,
            input_monitoring: PermissionState::Ready,
            accessibility: PermissionState::Ready,
            transcription_model: true,
        };
        assert_eq!(Pane::Modes.on_reopen(ready), Pane::Modes);
        for status in [
            SetupStatus {
                microphone: PermissionState::NeedsRequest,
                ..ready
            },
            SetupStatus {
                input_monitoring: PermissionState::NeedsSettings,
                ..ready
            },
            SetupStatus {
                accessibility: PermissionState::NeedsSettings,
                ..ready
            },
        ] {
            assert_eq!(Pane::Modes.on_reopen(status), Pane::Settings);
            assert_eq!(Pane::Settings.on_reopen(status), Pane::Settings);
        }
        assert_eq!(
            Pane::from_developer(
                serde_json::from_str::<DeveloperPane>(r#""replacements""#).unwrap()
            ),
            Pane::Modes
        );
    }

    #[test]
    fn missing_dictation_model_has_a_notice_even_with_all_permissions_granted() {
        let mut status = SetupStatus {
            microphone: PermissionState::Ready,
            input_monitoring: PermissionState::Ready,
            accessibility: PermissionState::Ready,
            transcription_model: false,
        };
        let (title, description) = dictation_model_notice(status, false).unwrap();
        assert_eq!(title, "Download a speech model to start dictating");
        assert!(description.contains("dictation shortcut"));
        assert!(!status.ready());

        assert_eq!(
            dictation_model_notice(status, true).unwrap().0,
            "Preparing speech model"
        );
        // A failed or cancelled preparation must expose the download action again.
        assert_eq!(dictation_model_notice(status, false).unwrap().0, title);

        status.transcription_model = true;
        assert!(dictation_model_notice(status, false).is_none());
        assert!(dictation_model_notice(status, true).is_none());

        // Permission failures have their own setup UI.
        status.microphone = PermissionState::NeedsRequest;
        assert!(dictation_model_notice(status, false).is_none());
    }

    #[test]
    fn sidebar_update_button_only_appears_for_an_available_update() {
        use crate::sparkle::UpdateStatus;

        for (status, visible) in [
            (UpdateStatus::Unavailable, false),
            (UpdateStatus::Idle, false),
            (UpdateStatus::Checking, false),
            (UpdateStatus::UpToDate, false),
            (UpdateStatus::UpdateAvailable, true),
        ] {
            assert_eq!(sidebar_update_button(status, false).is_some(), visible);
        }
    }

    #[gpui::test]
    fn sidebar_update_click_dispatches_only_outside_preview(cx: &mut gpui::TestAppContext) {
        struct UpdateButton {
            preview: bool,
        }

        impl Render for UpdateButton {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                sidebar_update_button(crate::sparkle::UpdateStatus::UpdateAvailable, self.preview)
                    .unwrap()
                    .debug_selector(|| "sidebar-update".into())
            }
        }

        let calls = Rc::new(std::cell::Cell::new(0));
        cx.update(|cx| {
            let calls = calls.clone();
            cx.on_action(move |_: &CheckForUpdates, _| calls.set(calls.get() + 1));
        });

        for preview in [true, false] {
            let (_, cx) = cx.add_window_view(|_, _| UpdateButton { preview });
            cx.update(|window, cx| {
                // Test windows do not activate automatically; an inactive window masks the bug.
                window.activate_window();
                assert!(cx.active_window() == Some(window.window_handle()));
            });
            cx.run_until_parked();
            let button = cx.debug_bounds("sidebar-update").unwrap();
            cx.simulate_click(button.center(), GpuiModifiers::default());
            assert_eq!(calls.get(), usize::from(!preview), "preview={preview}");
        }
    }

    #[gpui::test]
    fn microphone_picker_occludes_the_controls_beneath_it(cx: &mut gpui::TestAppContext) {
        #[derive(Default)]
        struct Observed {
            beneath_clicks: usize,
            beneath_hovered: bool,
            chosen: Option<Option<String>>,
            dismissed: usize,
        }

        struct PickerOverControl {
            observed: Rc<RefCell<Observed>>,
        }

        impl Render for PickerOverControl {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let observed = self.observed.clone();
                let hovered = self.observed.clone();
                let chosen = self.observed.clone();
                let dismissed = self.observed.clone();
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .relative()
                            .w(px(220.0))
                            .child(disclosure_button("Automatic").id("anchor"))
                            .child(deferred(microphone_picker_menu(
                                vec![None, Some("Studio Microphone".into())],
                                None,
                                None,
                                move |device, _, _| {
                                    chosen.borrow_mut().chosen = Some(device.clone());
                                },
                                move |_, _, _| dismissed.borrow_mut().dismissed += 1,
                            )))
                            .child(
                                div()
                                    .id("beneath")
                                    .debug_selector(|| "beneath".into())
                                    .w(px(220.0))
                                    .h(px(120.0))
                                    .on_hover(move |is_hovered, _, _| {
                                        if *is_hovered {
                                            hovered.borrow_mut().beneath_hovered = true;
                                        }
                                    })
                                    .on_click(move |_, _, _| {
                                        observed.borrow_mut().beneath_clicks += 1;
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .id("outside")
                            .debug_selector(|| "outside".into())
                            .w(px(220.0))
                            .h(px(200.0)),
                    )
            }
        }

        let observed = Rc::new(RefCell::new(Observed::default()));
        let (_, cx) = cx.add_window_view(|_, _| PickerOverControl {
            observed: observed.clone(),
        });
        cx.update(|window, cx| {
            window.activate_window();
            assert!(cx.active_window() == Some(window.window_handle()));
        });
        cx.run_until_parked();
        let beneath = cx.debug_bounds("beneath").unwrap();
        let menu = cx.debug_bounds("microphone-picker").unwrap();
        let second_choice = cx.debug_bounds("microphone-choice-1").unwrap();
        assert!(
            menu.contains(&second_choice.center()) && beneath.contains(&second_choice.center()),
            "fixture must place a menu choice over the control beneath"
        );

        cx.simulate_mouse_move(second_choice.center(), None, GpuiModifiers::default());
        cx.run_until_parked();
        assert!(
            !observed.borrow().beneath_hovered,
            "hover leaked beneath the menu"
        );

        cx.simulate_click(second_choice.center(), GpuiModifiers::default());
        cx.run_until_parked();
        {
            let observed = observed.borrow();
            assert_eq!(observed.beneath_clicks, 0, "click leaked beneath the menu");
            assert_eq!(observed.chosen, Some(Some("Studio Microphone".into())));
            assert_eq!(
                observed.dismissed, 0,
                "choosing must not also count as dismissal"
            );
        }

        let outside = cx.debug_bounds("outside").unwrap();
        cx.simulate_click(outside.center(), GpuiModifiers::default());
        cx.run_until_parked();
        assert_eq!(observed.borrow().dismissed, 1);
    }

    #[test]
    fn inactive_hotkey_controls_keep_their_idle_width() {
        assert_eq!(hotkey_control_width(false, 146.0, 270.0), 146.0);
        assert_eq!(hotkey_control_width(true, 146.0, 270.0), 270.0);
        assert_eq!(hotkey_control_intensity(false, 0.8), 0.0);
        assert_eq!(hotkey_control_intensity(true, 0.8), 0.8);
    }

    #[test]
    fn shortcut_side_changes_reject_overlap_without_changing_the_saved_binding() {
        let mut settings = AppSettings::default();
        settings.dictation_hotkey.modifiers.option = Some(ModifierSide::Left);
        settings.paste_last_hotkey = Some(HotkeyBinding {
            modifiers: HotkeyModifiers {
                option: Some(ModifierSide::Right),
                ..Default::default()
            },
            key: None,
        });
        let original = settings.dictation_hotkey.clone();

        assert!(
            hotkey_side_binding(&settings, HotkeyKind::Dictation, ModifierSide::Right).is_none()
        );
        assert!(
            hotkey_side_binding(&settings, HotkeyKind::Dictation, ModifierSide::Either).is_none()
        );
        assert_eq!(settings.dictation_hotkey, original);
        assert_eq!(
            hotkey_side_binding(&settings, HotkeyKind::Dictation, ModifierSide::Left),
            Some(original)
        );

        settings.paste_last_hotkey = None;
        let candidate =
            hotkey_side_binding(&settings, HotkeyKind::Dictation, ModifierSide::Right).unwrap();
        assert_eq!(
            standalone_modifier_side(&candidate),
            Some(ModifierSide::Right)
        );
    }

    #[test]
    fn side_selection_only_changes_a_standalone_modifier() {
        let mut standalone = HotkeyBinding {
            modifiers: HotkeyModifiers {
                option: Some(ModifierSide::Left),
                ..Default::default()
            },
            key: None,
        };
        set_standalone_modifier_side(&mut standalone, ModifierSide::Either);
        assert_eq!(
            standalone_modifier_side(&standalone),
            Some(ModifierSide::Either)
        );

        let mut chord = HotkeyBinding {
            modifiers: HotkeyModifiers {
                option: Some(ModifierSide::Left),
                ..Default::default()
            },
            key: Some(HotkeyKey {
                code: 0,
                label: "A".into(),
            }),
        };
        set_standalone_modifier_side(&mut chord, ModifierSide::Right);
        assert_eq!(chord.modifiers.option, Some(ModifierSide::Left));
    }

    #[test]
    fn every_indexed_setting_is_found_by_its_own_name() {
        for entry in SETTINGS_INDEX {
            let results = crate::settings_search::search(SETTINGS_INDEX, entry.title);
            assert!(
                results.iter().any(|result| result.title == entry.title),
                "{} is not found by its name",
                entry.title
            );
        }
    }

    #[test]
    fn meeting_transcript_markdown_becomes_named_lines() {
        let markdown = "# Pricing review\n\n**00:00 Anika**  Let's settle the price.\n**00:06 Others**  Eight dollars a seat.\n\nnot a line\n";
        assert_eq!(
            transcript_from_markdown(markdown),
            "Anika: Let's settle the price.\nOthers: Eight dollars a seat.\n"
        );
    }

    #[test]
    fn exported_meetings_have_safe_names_and_every_part() {
        assert!(export_file_name("Design: Q3 / plan", 0).starts_with("Design Q3 plan"));
        assert!(export_file_name("", 0).starts_with("Meeting"));
        let meeting: MeetingManifest = serde_json::from_value(serde_json::json!({
            "schema_version": 1, "id": "m", "title": "Pricing review", "status": "complete",
            "created_at_ms": 0, "ended_at_ms": 60_000, "duration_ms": 60_000,
            "system": {"file": "s.wav", "samples": 0, "dropped_packets": 0},
            "microphone": {"file": "m.wav", "samples": 0, "dropped_packets": 0}
        }))
        .unwrap();
        let summary = MeetingSummary {
            title: "Pricing review".into(),
            points: vec!["$8 a seat.".into()],
            todos: vec!["Rina updates the page.".into()],
            created_at_ms: 0,
        };
        let markdown = meeting_markdown(
            &meeting,
            Some(&summary),
            "Call the bank.",
            "# Pricing review\n\n**00:00 You**  Hello.\n",
        );
        assert!(markdown.starts_with("# Pricing review\n"));
        assert!(markdown.contains("## Summary\n\n- $8 a seat.\n"));
        assert!(markdown.contains("## To-dos\n\n- [ ] Rina updates the page.\n"));
        assert!(markdown.contains("## My notes\n\nCall the bank.\n"));
        assert!(markdown.contains("## Transcript\n\n**00:00 You**  Hello.\n"));
        assert_eq!(markdown.matches("# Pricing review").count(), 1);
    }

    #[test]
    fn settings_pages_open_in_the_sheet_over_the_last_page() {
        let sheet: Vec<Pane> = Pane::all(false)
            .into_iter()
            .filter(|pane| pane.is_sheet())
            .collect();
        assert_eq!(
            sheet,
            Pane::SHEET_TABS
                .iter()
                .map(|(tab, _)| *tab)
                .collect::<Vec<_>>(),
            "every sheet page has a tab, in the same order"
        );
        assert!(!Pane::Home.is_sheet() && !Pane::History.is_sheet());
    }

    #[test]
    fn production_navigation_keeps_commands_available_as_an_opt_in() {
        assert_eq!(
            Pane::all(false),
            vec![
                Pane::Home,
                Pane::Meetings,
                Pane::History,
                Pane::Profile,
                Pane::Dictionary,
                Pane::Snippets,
                Pane::Modes,
                Pane::Transforms,
                Pane::Typing,
                Pane::Commands,
                Pane::General,
                Pane::Settings,
                Pane::Appearance,
                Pane::Sounds,
                Pane::Advanced,
                Pane::Account,
            ]
        );
    }

    #[test]
    fn the_sidebar_lists_its_pages_in_groups() {
        let mut groups: Vec<(&str, Vec<&str>)> = Vec::new();
        for pane in Pane::all(false)
            .into_iter()
            .filter(|pane| !pane.is_sheet() && pane.sidebar_page() == *pane)
        {
            let label = pane.sidebar_item().0;
            match groups.last_mut() {
                Some((group, pages)) if *group == pane.group() => pages.push(label),
                _ => groups.push((pane.group(), vec![label])),
            }
        }
        assert_eq!(
            groups,
            [
                ("Overview", vec!["Home", "Notetaker", "History", "Insights"]),
                ("Your words", vec!["Dictionary", "Modes"]),
                ("Tools", vec!["Writing", "Voice commands"]),
            ]
        );
        assert_eq!(Pane::Snippets.sidebar_page(), Pane::Dictionary);
        assert_eq!(Pane::Typing.sidebar_page(), Pane::Transforms);
        for pane in Pane::all(true) {
            assert_eq!(pane.sidebar_page().group(), pane.group());
        }
    }

    #[test]
    fn settings_search_names_each_setting_once() {
        let mut titles: Vec<&str> = SETTINGS_INDEX.iter().map(|entry| entry.title).collect();
        let count = titles.len();
        titles.sort_unstable();
        titles.dedup();
        assert_eq!(titles.len(), count);
    }

    #[test]
    fn developer_navigation_appends_developer_panes_in_order() {
        assert_eq!(
            Pane::all(true),
            vec![
                Pane::Home,
                Pane::Meetings,
                Pane::History,
                Pane::Profile,
                Pane::Dictionary,
                Pane::Snippets,
                Pane::Modes,
                Pane::Transforms,
                Pane::Typing,
                Pane::Commands,
                Pane::General,
                Pane::Settings,
                Pane::Appearance,
                Pane::Sounds,
                Pane::Advanced,
                Pane::Account,
                Pane::HudLab,
                Pane::Activity,
            ]
        );
    }

    #[test]
    fn application_catalog_loads_only_when_explicitly_requested() {
        let loading = ApplicationCatalogState::Loading;
        let loaded = ApplicationCatalogState::Loaded(Vec::new());

        assert!(application_catalog_load_needed(false, &loading, false));
        assert!(!application_catalog_load_needed(false, &loading, true));
        assert!(!application_catalog_load_needed(false, &loaded, false));
        assert!(!application_catalog_load_needed(true, &loading, false));
    }

    #[test]
    fn hotkey_capture_preserves_the_function_modifier() {
        let modifiers = hotkey_modifiers_with_flags(
            GpuiModifiers {
                function: true,
                ..Default::default()
            },
            0,
        );

        assert!(modifiers.function);
        assert_eq!(modifiers.count(), 1);
    }

    #[test]
    fn toggle_spring_is_frame_rate_independent_and_settles() {
        let simulate = |frame_rate: u32| {
            let mut spring = ToggleSpring::new(false);
            spring.set_enabled(true);
            for _ in 0..frame_rate {
                spring.advance(Duration::from_secs_f32(1.0 / frame_rate as f32));
            }
            spring
        };

        let at_60_hz = simulate(60);
        let at_120_hz = simulate(120);
        assert!(at_60_hz.is_settled());
        assert!(at_120_hz.is_settled());
        assert!((at_60_hz.position - at_120_hz.position).abs() < 0.001);
        assert_eq!(at_60_hz.position, 1.0);
    }

    #[test]
    fn recent_activity_keeps_context_older_than_the_visible_window() {
        let path = std::env::temp_dir().join(format!(
            "voice-control-app-window-{}-{}.ndjson",
            std::process::id(),
            crate::events::now_ms()
        ));
        let mut lines = vec![
            serde_json::to_string(&VoiceEvent::Context {
                timestamp_ms: 1,
                application: Some("Brave Browser".into()),
                browser_url: Some("https://meet.google.com/example".into()),
            })
            .unwrap(),
        ];
        lines.extend((0..=ACTIVITY_LIMIT).map(|timestamp_ms| {
            serde_json::to_string(&VoiceEvent::State {
                timestamp_ms: timestamp_ms as u64 + 2,
                state: VoiceState::Listening,
                device: "Test microphone".into(),
            })
            .unwrap()
        }));
        fs::write(&path, lines.join("\n")).unwrap();

        let mut reader = EventReader::open(&path);
        reader.refresh().unwrap();

        assert_eq!(reader.recent(ACTIVITY_LIMIT).len(), ACTIVITY_LIMIT);
        assert_eq!(
            activity_context(&reader),
            (Some("Brave Browser".into()), Some("meet.google.com".into()))
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn browser_hosts_are_canonicalized_and_deduplicated() {
        assert_eq!(
            browser_hosts(" https://www.Reddit.com/r/rust, , reddit.com, github.com/path"),
            ["github.com", "reddit.com", "www.reddit.com"]
        );
    }

    #[test]
    fn transformations_reorder_in_both_directions() {
        let mut transformations = vec!["one".into(), "two".into(), "three".into()];

        assert!(reorder_transformation(&mut transformations, "one", 2));
        assert_eq!(transformations, ["two", "three", "one"]);
        assert!(reorder_transformation(&mut transformations, "one", 0));
        assert_eq!(transformations, ["one", "two", "three"]);
    }

    #[test]
    fn transformation_reorder_ignores_same_position_and_missing_ids() {
        let mut transformations = vec!["one".into(), "two".into()];

        assert!(!reorder_transformation(&mut transformations, "one", 0));
        assert!(!reorder_transformation(&mut transformations, "missing", 1));
        assert_eq!(transformations, ["one", "two"]);
    }

    #[test]
    fn picker_arrows_stop_at_the_ends() {
        assert_eq!(advance_highlight(0, -1, 4), 0);
        assert_eq!(advance_highlight(2, 1, 4), 3);
        assert_eq!(advance_highlight(3, 1, 4), 3);
    }

    #[test]
    fn selected_transcription_model_is_not_active_until_installed() {
        let selection = TranscriptionSelection::default();
        let model = definition(selection.model);

        assert!(!transcription_selection_is_active(
            &selection,
            model,
            &selection.language,
            false
        ));
        assert!(transcription_selection_is_active(
            &selection,
            model,
            &selection.language,
            true
        ));
    }

    #[test]
    fn custom_catalog_preserves_groups() {
        let compiled = vec![CatalogCommand {
            task: "Built in".into(),
            scope: CommandScope::Global,
            phrase: "built in".into(),
            aliases: Vec::new(),
            description: "Compiled command".into(),
            id: "compiled".into(),
        }];
        let status = StatusSnapshot {
            catalog: vec![
                crate::personal_commands::StatusCommand {
                    id: "default".into(),
                    phrases: vec!["default custom".into()],
                    group: "Other".into(),
                    description: "Custom command".into(),
                    context: StatusContext::Global,
                    execution: StatusExecution::Handler,
                },
                crate::personal_commands::StatusCommand {
                    id: "work".into(),
                    phrases: vec!["do work".into()],
                    group: "Work".into(),
                    description: "Do work".into(),
                    context: StatusContext::Global,
                    execution: StatusExecution::Handler,
                },
            ],
            ..StatusSnapshot::default()
        };

        let merged = merged_catalog(&compiled, &status);
        assert_eq!(merged[0].task, "Built in");
        assert_eq!(merged[1].task, "Other");
        assert_eq!(merged[2].task, "Work");
    }

    #[test]
    fn personal_workspace_states_cover_setup_and_runtime_failures() {
        let mut status = StatusSnapshot::default();
        assert_eq!(
            personal_workspace_state(false, false, &status),
            PersonalWorkspaceState::Missing
        );
        assert_eq!(
            personal_workspace_state(false, true, &status),
            PersonalWorkspaceState::Creating
        );
        assert_eq!(
            personal_workspace_state(true, false, &status),
            PersonalWorkspaceState::Ready
        );
        status.host_state = HostState::Unavailable;
        assert_eq!(
            personal_workspace_state(true, false, &status),
            PersonalWorkspaceState::Error
        );
        status.active_generation = Some(3);
        assert_eq!(
            personal_workspace_state(true, false, &status),
            PersonalWorkspaceState::Ready
        );
    }

    #[test]
    fn insights_labels_read_plainly() {
        assert_eq!(super::hour_label(0), "12 am");
        assert_eq!(super::hour_label(9), "9 am");
        assert_eq!(super::hour_label(12), "12 pm");
        assert_eq!(super::hour_label(23), "11 pm");
        assert_eq!(super::hour_label(24), "12 am");
        assert_eq!(super::saved_label(30_000), "Under a minute");
        assert_eq!(super::saved_label(35 * 60_000), "35 min");
        assert_eq!(super::saved_label(368 * 60_000), "6 h 8 min");
        assert_eq!(super::share_label(0, 10), "0%");
        assert_eq!(super::share_label(1, 500), "under 1%");
        assert_eq!(super::share_label(19, 100), "19%");
    }
}
