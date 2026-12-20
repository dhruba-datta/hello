use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use color_eyre::Result;

use crate::audio::CaptureInstant;
use crate::commands::{Action, ActionExecutor, ActionOutcome, CommandConfig, Decision, Mode};
use crate::context::{ContextMonitor, ContextSnapshot};
use crate::dictation::{ControlStability, DictationControl, DictationProtocol, Finish};
use crate::dictation_audio::{DictationAudio, DictationAudioEvent};
use crate::dictation_indicator::{DictationIndicatorEvent, DictationIndicatorSender};
use crate::events::{
    CommandOutcome, DictationPhase, EventLog, TranscriptPhase, VoiceEvent, VoiceState, now_ms,
};
use crate::feedback::{self, Tone};
use crate::meeting::MeetingRequest;
use crate::moonshine::Moonshine;
use crate::parakeet::{
    DictationJobStage, DictationWorker, PasteKind, TranscriptionTarget, WorkerEvent,
};
use crate::recording_environment::RecordingEnvironmentController;
use crate::spoken_text::normalize;
use crate::suppression::{DictationHotkey, HotkeyAction, InputActivity, InputMonitor};

const UPDATE_INTERVAL: Duration = Duration::from_millis(200);
const ACTIVATION_STABILITY_WINDOW: Duration = Duration::from_millis(750);
const PROGRAMMATIC_LEASE: Duration = Duration::from_secs(10);
const PROGRAMMATIC_COMPLETION_LIMIT: usize = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandModelStatus {
    Disabled,
    Loading,
    Ready,
    Failed,
}

static COMMAND_MODEL_STATUS: Mutex<CommandModelStatus> = Mutex::new(CommandModelStatus::Disabled);

pub fn command_model_status() -> CommandModelStatus {
    *COMMAND_MODEL_STATUS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

fn set_command_model_status(status: CommandModelStatus) {
    *COMMAND_MODEL_STATUS
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = status;
}

#[derive(Default)]
struct ActivationStability {
    pending: Option<(String, Instant)>,
}

impl ActivationStability {
    fn observe(
        &mut self,
        protocol: &DictationProtocol,
        text: &str,
        completed: bool,
        now: Instant,
    ) -> bool {
        let Some(prefix_end) = protocol.start_prefix(text) else {
            self.pending = None;
            return false;
        };
        let phrase = normalize(&text[..prefix_end]);
        let stable = self.pending.as_ref().is_some_and(|(pending, observed_at)| {
            pending == &phrase
                && now.saturating_duration_since(*observed_at) <= ACTIVATION_STABILITY_WINDOW
        });
        let accepted = completed || stable;
        self.pending = (!accepted).then_some((phrase, now));
        accepted
    }

    fn reset(&mut self) {
        self.pending = None;
    }
}

enum FinishResult {
    Discarded,
    Submitted,
    Rejected(String),
}

#[derive(Debug)]
pub enum RecognitionControl {
    PasteLast,
    /// The Finish (✓) button beside the indicator: stop a hands-free dictation and paste.
    FinishHandsFree,
    /// The Cancel (✕) button beside the indicator: throw a hands-free dictation away.
    CancelHandsFree,
    RetryCommands,
    StartDictation {
        source: String,
        owner_token: String,
        levels: SyncSender<DictationLevel>,
        reply: SyncSender<Result<ProgrammaticDictationStart, String>>,
    },
    AttachDictationAudio {
        id: u64,
        owner_token: String,
        audio: SyncSender<DictationAudioChunk>,
        reply: SyncSender<Result<(), String>>,
    },
    FinishDictation {
        id: u64,
        owner_token: String,
        reply: SyncSender<Result<ProgrammaticDictationResult, String>>,
    },
    CancelDictation {
        id: u64,
        owner_token: String,
        reply: SyncSender<Result<(), String>>,
    },
    HeartbeatDictation {
        id: u64,
        owner_token: String,
        reply: SyncSender<Result<(), String>>,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct DictationLevel {
    pub rms_db: f32,
    pub peak_db: f32,
}

#[derive(Clone, Debug)]
pub struct ProgrammaticDictationResult {
    pub transcript: String,
    pub duration_ms: u64,
}

#[derive(Debug)]
pub struct ProgrammaticDictationStart {
    pub id: u64,
    pub sample_rate: u32,
}

#[derive(Debug)]
pub struct DictationAudioChunk {
    pub samples: Vec<f32>,
}

struct ProgrammaticDictation {
    id: u64,
    owner_token: String,
    source: String,
    levels: SyncSender<DictationLevel>,
    audio: Option<SyncSender<DictationAudioChunk>>,
    last_level: Instant,
    lease_deadline: Instant,
}

impl ProgrammaticDictation {
    fn matches_owner(&self, id: u64, owner_token: &str) -> bool {
        self.id == id && self.owner_token == owner_token
    }
}

struct FinishingProgrammaticDictation {
    id: u64,
    owner_token: String,
    duration_ms: u64,
    replies: Vec<SyncSender<Result<ProgrammaticDictationResult, String>>>,
}

impl FinishingProgrammaticDictation {
    fn matches_owner(&self, id: u64, owner_token: &str) -> bool {
        self.id == id && self.owner_token == owner_token
    }
}

#[derive(Clone)]
enum ProgrammaticTerminalOutcome {
    Finished(Result<ProgrammaticDictationResult, String>),
    Cancelled,
}

#[derive(Clone)]
struct ProgrammaticCompletion {
    id: u64,
    owner_token: String,
    outcome: ProgrammaticTerminalOutcome,
}

impl ProgrammaticCompletion {
    fn matches_owner(&self, id: u64, owner_token: &str) -> bool {
        self.id == id && self.owner_token == owner_token
    }
}

/// A voice-delimited dictation capture: the protocol that started it and
/// the stability tracker for its control phrases. Dropping the value is the
/// whole cancellation.
struct VoiceCapture {
    protocol: Arc<DictationProtocol>,
    stability: ControlStability,
}

/// Where the current Moonshine stream's audio began. Every owner-side
/// generation advance makes it stale; readers filter instead of clearing.
#[derive(Clone, Copy)]
struct RecognitionOrigin {
    generation: u64,
    at: CaptureInstant,
}

impl RecognitionOrigin {
    fn for_generation(&self, generation: u64) -> Option<CaptureInstant> {
        (self.generation == generation).then_some(self.at)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn listen(
    project_root: &Path,
    events: EventLog,
    device_override: Option<&str>,
    commands: CommandConfig,
    shutdown: &AtomicBool,
    indicator: Option<DictationIndicatorSender>,
    meeting_requests: Option<SyncSender<MeetingRequest>>,
    history: Option<crate::history::History>,
    controls: Option<Receiver<RecognitionControl>>,
) -> Result<()> {
    let commands = Arc::new(commands);
    let native_runtime = Arc::new(crate::personal_commands::RuntimeSnapshot::native(
        commands.as_ref().clone(),
    ));
    let transformations = Arc::new(crate::personal_commands::TransformationClient::default());
    shutdown.store(false, Ordering::Relaxed);
    // Feedback admission is advisory: a cold audio stack can exceed the
    // preload timeout, and missing tones must not stop desktop recognition.
    if let Err(error) = feedback::preload() {
        tracing::warn!(%error, "recording sounds are unavailable; continuing without feedback");
    }
    let mut microphone_policy = crate::app_settings::microphone_policy();
    let mut commands_enabled = microphone_policy.commands_enabled;
    let mut recognizer = None;
    set_command_model_status(CommandModelStatus::Disabled);
    let mut command_loader =
        commands_enabled.then(|| load_command_recognizer(project_root.to_path_buf()));
    let mut events = events;
    let input_monitor = InputMonitor::start()?;
    let context_monitor = ContextMonitor::start();
    let mut context = ContextSnapshot::default();
    let mut hotkeys = DictationHotkey::new(
        CaptureInstant::now(),
        crate::app_settings::double_tap_lock(),
        crate::app_settings::dictation_hotkey(),
    );
    hotkeys.set_double_tap_only(crate::app_settings::double_tap_only());
    let mut mode = Mode::Listening;
    let mut voice: Option<VoiceCapture> = None;
    let mut activation_stability = ActivationStability::default();
    let mut last_update = Instant::now();
    let mut recognition_origin = None::<RecognitionOrigin>;
    let recording_environment = RecordingEnvironmentController::start();
    let (mut microphone_revision, microphone) = crate::app_settings::microphone_selection();
    let input = DictationAudio::open(
        device_override,
        microphone_revision,
        microphone.as_deref(),
        recording_environment,
        input_monitor.pending_events(),
        microphone_policy.release_while_idle,
    )?;
    let dictation_worker = DictationWorker::start(
        input_monitor.activity.clone(),
        transformations.clone(),
        history,
    );
    let (mut transcription_revision, _) = crate::app_settings::transcription_selection();
    let mut action_executor: Option<ActionExecutor> = None;
    let mut personal_host_enabled =
        commands_enabled || crate::app_settings::custom_transformations_enabled();
    let mut personal_commands = personal_host_enabled
        .then(|| {
            crate::personal_commands::PersonalCommands::start(
                commands.as_ref().clone(),
                transformations.clone(),
            )
        })
        .flatten();
    let mut next_programmatic_id = 1_u64;
    let mut programmatic = None::<ProgrammaticDictation>;
    let mut programmatic_results =
        BTreeMap::<crate::parakeet::DictationJobId, FinishingProgrammaticDictation>::new();
    let mut programmatic_completions = VecDeque::<ProgrammaticCompletion>::new();

    events.emit(&VoiceEvent::SessionStarted {
        timestamp_ms: now_ms(),
    })?;
    if input.is_recovering() {
        hotkeys.suspend();
    }
    if hotkeys.is_recording() {
        let accepted = input.start(capture_boundary(
            &input,
            microphone_policy.release_while_idle,
        ))?;
        if accepted {
            events.dictation(DictationPhase::Started, "")?;
            if let Some(indicator) = &indicator {
                indicator.send(DictationIndicatorEvent::Started);
            }
        } else {
            hotkeys.suspend();
        }
    }
    emit_state(
        &mut events,
        hotkeys.is_recording(),
        mode,
        &input.device_name(),
    )?;
    if commands_enabled {
        tracing::info!(device = %input.device_name(), "voice recognition started");
    } else {
        tracing::info!(device = %input.device_name(), "dictation listener started");
    }

    let mut hands_free_shown = false;
    let mut refused_press = crate::universal_control::RefusedPress::default();
    while !shutdown.load(Ordering::Relaxed) {
        if let Some(controls) = &controls {
            while let Ok(control) = controls.try_recv() {
                match control {
                    RecognitionControl::RetryCommands => {
                        if crate::app_settings::commands_enabled()
                            && command_loader.is_none()
                            && recognizer.is_none()
                        {
                            command_loader =
                                Some(load_command_recognizer(project_root.to_path_buf()));
                        }
                    }
                    RecognitionControl::PasteLast if programmatic.is_none() => {
                        handle_hotkey_action(
                            HotkeyAction::PasteLast,
                            CaptureInstant::now(),
                            &mut recognizer,
                            &input,
                            &dictation_worker,
                            mode,
                            &context,
                            &input.device_name(),
                            &mut events,
                            indicator.as_ref(),
                        )?;
                    }
                    RecognitionControl::PasteLast => {}
                    RecognitionControl::FinishHandsFree | RecognitionControl::CancelHandsFree => {
                        let finish = matches!(control, RecognitionControl::FinishHandsFree);
                        if voice.is_none()
                            && programmatic.is_none()
                            && let Some(action) = hotkeys.end_lock(finish)
                        {
                            let accepted = handle_hotkey_action(
                                action,
                                CaptureInstant::now(),
                                &mut recognizer,
                                &input,
                                &dictation_worker,
                                mode,
                                &context,
                                &input.device_name(),
                                &mut events,
                                indicator.as_ref(),
                            )?;
                            if !accepted {
                                hotkeys.suspend();
                            }
                        }
                    }
                    RecognitionControl::StartDictation {
                        source,
                        owner_token,
                        levels,
                        reply,
                    } => {
                        if programmatic.is_some()
                            || input.is_recording()
                            || hotkeys.is_recording()
                            || voice.is_some()
                        {
                            let _ = reply.send(Err("dictation-busy".into()));
                            continue;
                        }
                        let id = next_programmatic_id;
                        next_programmatic_id = next_programmatic_id.wrapping_add(1).max(1);
                        let boundary =
                            capture_boundary(&input, microphone_policy.release_while_idle);
                        match input.start_programmatic(boundary) {
                            Ok(()) => {
                                hotkeys.disarm_pending_gesture();
                                reset_command_recognizer(&input, &mut recognizer)?;
                                tracing::info!(
                                    dictation_id = id,
                                    source,
                                    "programmatic dictation started"
                                );
                                programmatic = Some(ProgrammaticDictation {
                                    id,
                                    owner_token,
                                    source,
                                    levels,
                                    audio: None,
                                    last_level: Instant::now() - Duration::from_millis(30),
                                    lease_deadline: Instant::now() + PROGRAMMATIC_LEASE,
                                });
                                input_monitor.set_escape_cancels(true);
                                let _ = reply.send(Ok(ProgrammaticDictationStart {
                                    id,
                                    sample_rate: input.sample_rate(),
                                }));
                            }
                            Err(error) => {
                                let _ = reply.send(Err(error.to_string()));
                            }
                        }
                    }
                    RecognitionControl::AttachDictationAudio {
                        id,
                        owner_token,
                        audio,
                        reply,
                    } => {
                        let Some(active) = programmatic
                            .as_mut()
                            .filter(|active| active.matches_owner(id, &owner_token))
                        else {
                            let _ = reply.send(Err("dictation-not-active".into()));
                            continue;
                        };
                        if active.audio.is_some() {
                            let _ = reply.send(Err("audio-already-subscribed".into()));
                            continue;
                        }
                        active.audio = Some(audio);
                        let _ = reply.send(Ok(()));
                    }
                    RecognitionControl::FinishDictation {
                        id,
                        owner_token,
                        reply,
                    } => {
                        if let Some(finishing) = programmatic_results
                            .values_mut()
                            .find(|finishing| finishing.matches_owner(id, &owner_token))
                        {
                            finishing.replies.push(reply);
                            continue;
                        }
                        if let Some(completion) = programmatic_completions
                            .iter()
                            .rev()
                            .find(|completion| completion.matches_owner(id, &owner_token))
                        {
                            let result = match &completion.outcome {
                                ProgrammaticTerminalOutcome::Finished(result) => result.clone(),
                                ProgrammaticTerminalOutcome::Cancelled => Err("cancelled".into()),
                            };
                            let _ = reply.send(result);
                            continue;
                        }
                        if programmatic
                            .as_ref()
                            .is_none_or(|active| !active.matches_owner(id, &owner_token))
                        {
                            let _ = reply.send(Err("dictation-not-active".into()));
                            continue;
                        }
                        let active = programmatic.take().expect("active dictation was checked");
                        let boundary =
                            capture_boundary(&input, microphone_policy.release_while_idle);
                        match input.finish(boundary)? {
                            Finish::Transcribe(clip) => {
                                let duration_ms = clip.duration_ms();
                                match dictation_worker.transcribe(
                                    clip,
                                    TranscriptionTarget::Service,
                                    None,
                                    ContextSnapshot::default(),
                                ) {
                                    Ok(job_id) => {
                                        programmatic_results.insert(
                                            job_id,
                                            FinishingProgrammaticDictation {
                                                id,
                                                owner_token,
                                                duration_ms,
                                                replies: vec![reply],
                                            },
                                        );
                                        tracing::info!(
                                            dictation_id = id,
                                            source = active.source,
                                            "programmatic dictation submitted"
                                        );
                                    }
                                    Err(error) => {
                                        finish_programmatic_with_result(
                                            id,
                                            owner_token,
                                            vec![reply],
                                            Err(error.into()),
                                            &mut programmatic_completions,
                                        );
                                    }
                                }
                            }
                            Finish::Discard => {
                                finish_programmatic_with_result(
                                    id,
                                    owner_token,
                                    vec![reply],
                                    Err("capture-discarded".into()),
                                    &mut programmatic_completions,
                                );
                            }
                        }
                        reset_command_recognizer(&input, &mut recognizer)?;
                    }
                    RecognitionControl::CancelDictation {
                        id,
                        owner_token,
                        reply,
                    } => {
                        if let Some(completion) = programmatic_completions
                            .iter()
                            .rev()
                            .find(|completion| completion.matches_owner(id, &owner_token))
                            && matches!(completion.outcome, ProgrammaticTerminalOutcome::Cancelled)
                        {
                            let _ = reply.send(Ok(()));
                            continue;
                        }
                        if programmatic_results
                            .values()
                            .any(|finishing| finishing.matches_owner(id, &owner_token))
                        {
                            let _ = reply.send(Err("dictation-finishing".into()));
                            continue;
                        }
                        if programmatic
                            .as_ref()
                            .is_none_or(|active| !active.matches_owner(id, &owner_token))
                        {
                            let _ = reply.send(Err("dictation-not-active".into()));
                            continue;
                        }
                        let active = programmatic.take().expect("active dictation was checked");
                        tracing::info!(
                            dictation_id = id,
                            source = active.source,
                            "programmatic dictation cancelled"
                        );
                        cancel_programmatic_capture(
                            active,
                            &input,
                            &mut recognizer,
                            &mut programmatic_completions,
                        )?;
                        let _ = reply.send(Ok(()));
                    }
                    RecognitionControl::HeartbeatDictation {
                        id,
                        owner_token,
                        reply,
                    } => {
                        let Some(active) = programmatic
                            .as_mut()
                            .filter(|active| active.matches_owner(id, &owner_token))
                        else {
                            let _ = reply.send(Err("dictation-not-active".into()));
                            continue;
                        };
                        active.lease_deadline = Instant::now() + PROGRAMMATIC_LEASE;
                        let _ = reply.send(Ok(()));
                    }
                }
            }
        }
        if programmatic
            .as_ref()
            .is_some_and(|active| programmatic_lease_expired(active.lease_deadline, Instant::now()))
        {
            let expired = programmatic.take().expect("expired dictation was checked");
            tracing::warn!(
                dictation_id = expired.id,
                source = expired.source,
                "programmatic dictation lease expired"
            );
            cancel_programmatic_capture(
                expired,
                &input,
                &mut recognizer,
                &mut programmatic_completions,
            )?;
        }
        while let Ok(next_context) = context_monitor.updates.try_recv() {
            if context != next_context {
                input_monitor.activity.invalidate();
            }
            context = next_context;
            events.emit(&VoiceEvent::Context {
                timestamp_ms: now_ms(),
                application: context.application.clone(),
                browser_url: context.browser_url.as_ref().map(ToString::to_string),
            })?;
        }
        if let Some(action_executor) = &action_executor {
            while let Some(outcome) = action_executor.try_recv() {
                handle_action_outcome(outcome, &mut events)?;
            }
        }
        if let Some(personal_commands) = &personal_commands {
            while let Some(outcome) = personal_commands.try_recv() {
                handle_action_outcome(outcome, &mut events)?;
            }
        }
        let next_microphone_policy = crate::app_settings::microphone_policy();
        let next_commands_enabled = next_microphone_policy.commands_enabled;
        let release_policy_changed =
            next_microphone_policy.release_while_idle != microphone_policy.release_while_idle;
        if release_policy_changed && !next_microphone_policy.release_while_idle {
            input.set_release_while_idle(false);
        }
        if next_commands_enabled != commands_enabled {
            commands_enabled = next_commands_enabled;
            mode = Mode::Listening;
            if commands_enabled {
                if command_loader.is_none() {
                    command_loader = Some(load_command_recognizer(project_root.to_path_buf()));
                } else {
                    set_command_model_status(CommandModelStatus::Loading);
                }
                tracing::info!("voice commands enabled; loading command model");
            } else {
                recognizer = None;
                action_executor = None;
                set_command_model_status(CommandModelStatus::Disabled);
                tracing::info!("voice commands disabled");
            }
        }
        if release_policy_changed && next_microphone_policy.release_while_idle {
            input.set_release_while_idle(true);
        }
        microphone_policy = next_microphone_policy;
        let next_personal_host_enabled =
            commands_enabled || crate::app_settings::custom_transformations_enabled();
        if next_personal_host_enabled != personal_host_enabled {
            personal_host_enabled = next_personal_host_enabled;
            personal_commands = personal_host_enabled
                .then(|| {
                    crate::personal_commands::PersonalCommands::start(
                        commands.as_ref().clone(),
                        transformations.clone(),
                    )
                })
                .flatten();
        }
        if let Some(loader) = &command_loader {
            match loader.try_recv() {
                Ok(Ok(loaded)) if commands_enabled => {
                    recognizer = Some(loaded);
                    input.invalidate_recognition()?;
                    action_executor = Some(ActionExecutor::start());
                    command_loader = None;
                    set_command_model_status(CommandModelStatus::Ready);
                    tracing::info!("voice command model loaded");
                }
                Ok(Ok(_)) => command_loader = None,
                Ok(Err(error)) => {
                    command_loader = None;
                    tracing::error!(%error, "could not enable voice commands");
                    if commands_enabled {
                        set_command_model_status(CommandModelStatus::Failed);
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    command_loader = None;
                    tracing::error!("voice command model loader stopped");
                    if commands_enabled {
                        set_command_model_status(CommandModelStatus::Failed);
                    }
                }
            }
        }
        hotkeys.set_double_tap_enabled(crate::app_settings::double_tap_lock());
        hotkeys.set_double_tap_only(crate::app_settings::double_tap_only());
        hotkeys.set_binding(crate::app_settings::dictation_hotkey());
        let (next_microphone_revision, microphone) = crate::app_settings::microphone_selection();
        if next_microphone_revision != microphone_revision {
            input.request_selection(next_microphone_revision, microphone.as_deref());
            microphone_revision = next_microphone_revision;
        }
        let (next_revision, selection) = crate::app_settings::transcription_selection();
        if next_revision != transcription_revision
            && dictation_worker
                .reload(selection, crate::app_settings::second_language())
                .is_ok()
        {
            transcription_revision = next_revision;
        }
        let hotkey_capture_active = crate::app_settings::hotkey_capture_active();
        let hotkey_capture_suspended = hotkey_capture_active || input.is_recovering();
        if hotkey_capture_suspended && voice.is_none() {
            if hotkeys.suspend().is_some() {
                handle_hotkey_action(
                    HotkeyAction::Cancel,
                    input.captured_through(),
                    &mut recognizer,
                    &input,
                    &dictation_worker,
                    mode,
                    &context,
                    &input.device_name(),
                    &mut events,
                    indicator.as_ref(),
                )?;
            }
        }
        while let Ok(observed) = input_monitor.events.try_recv() {
            let _acknowledge = input_monitor.acknowledge_after(observed);
            let input_event = observed.event;
            let capture_at = observed.capture_at;
            if programmatic.is_some() {
                hotkeys.track_key_state(input_event, capture_at);
            }
            if programmatic.is_some() && input_event.is_escape_down() {
                let cancelled = programmatic
                    .take()
                    .expect("programmatic dictation is active");
                cancel_programmatic_capture(
                    cancelled,
                    &input,
                    &mut recognizer,
                    &mut programmatic_completions,
                )?;
                feedback::play(Tone::Cancel);
                continue;
            } else if programmatic.is_some() {
                continue;
            }
            if hotkey_capture_suspended {
                continue;
            }
            if voice.is_some() && input_event.is_escape_down() {
                voice = None;
                end_capture(
                    CaptureEnd::Cancelled,
                    &input,
                    &mut recognizer,
                    mode,
                    &input.device_name(),
                    &mut events,
                    indicator.as_ref(),
                )?;
                continue;
            }
            if !hotkeys.is_recording()
                && input_event.is_escape_down()
                && let Some(job_id) = dictation_worker.cancel_latest()
            {
                feedback::play(Tone::Cancel);
                events.dictation(DictationPhase::Cancelled, "")?;
                if let Some(indicator) = &indicator {
                    indicator.send(DictationIndicatorEvent::JobCancelled {
                        job_id: job_id.value(),
                    });
                }
                continue;
            }
            if let Some((action, ends_recording)) =
                hotkeys.process_shortcut(input_event, capture_at)
            {
                // Another shortcut can share the dictation key's modifier (⌥V to paste the
                // last dictation while ⌥ dictates, or ⌥M, ⌥1). The recording that began when
                // the modifier went down is not a dictation: end it, hide the indicator, then
                // do what the shortcut asks. Otherwise the microphone stays on.
                if ends_recording && voice.is_none() {
                    tracing::info!(
                        ?action,
                        "another shortcut ended the recording its key started"
                    );
                    end_capture(
                        CaptureEnd::Discarded,
                        &input,
                        &mut recognizer,
                        mode,
                        &input.device_name(),
                        &mut events,
                        indicator.as_ref(),
                    )?;
                }
                if matches!(action, HotkeyAction::ToggleMeeting) {
                    toggle_meeting_notes(meeting_requests.as_ref());
                    continue;
                }
                if let HotkeyAction::Transform(slot) = action {
                    crate::transforms::run(slot as usize);
                    continue;
                }
                if matches!(action, HotkeyAction::PasteLast | HotkeyAction::PasteMeeting) {
                    voice = None;
                }
                if voice.is_none()
                    && matches!(action, HotkeyAction::Start)
                    && crate::universal_control::pointer_is_on_another_mac()
                {
                    tracing::info!("shortcut ignored: the pointer is on another Mac");
                    hotkeys.suppress_until_release();
                    // A double tap is always meant as a dictation.
                    if refused_press.refuse(capture_at) || crate::app_settings::double_tap_only() {
                        crate::universal_control::explain();
                    }
                    continue;
                }
                if voice.is_none() {
                    let accepted = handle_hotkey_action(
                        action,
                        capture_at,
                        &mut recognizer,
                        &input,
                        &dictation_worker,
                        mode,
                        &context,
                        &input.device_name(),
                        &mut events,
                        indicator.as_ref(),
                    )?;
                    if !accepted {
                        hotkeys.suspend();
                    }
                }
            }
        }
        if programmatic.is_none()
            && voice.is_none()
            && !hotkey_capture_suspended
            && input_monitor.pending_events().oldest().is_none()
        {
            hotkeys.recover_stale_keys();
        }
        if refused_press.held_long_enough(CaptureInstant::now(), || hotkeys.is_physically_held()) {
            crate::universal_control::explain();
        }
        // Finish and Cancel buttons beside the indicator while locked hands-free.
        let hands_free = hotkeys.is_locked() && voice.is_none() && programmatic.is_none();
        if hands_free != hands_free_shown {
            hands_free_shown = hands_free;
            if let Some(indicator) = &indicator {
                indicator.send(DictationIndicatorEvent::HandsFree(hands_free));
            }
        }
        if hotkeys.is_recording()
            && input.become_intentional(capture_boundary(
                &input,
                microphone_policy.release_while_idle,
            ))?
        {
            feedback::play(Tone::DictationStart);
            crate::corrections::refresh_screen_names();
        }
        if hotkeys.is_recording() {
            dictation_worker.work_ahead(|from| input.piece_so_far(from))?;
        }

        let mut received_worker_event = false;
        while let Some(event) = dictation_worker.try_recv() {
            received_worker_event = true;
            match event {
                WorkerEvent::Completed {
                    job_id,
                    target: TranscriptionTarget::Service,
                    result,
                    ..
                } => {
                    if let Some(finishing) = programmatic_results.remove(&job_id) {
                        let result = result.map(|transcript| ProgrammaticDictationResult {
                            transcript,
                            duration_ms: finishing.duration_ms,
                        });
                        finish_programmatic_with_result(
                            finishing.id,
                            finishing.owner_token,
                            finishing.replies,
                            result,
                            &mut programmatic_completions,
                        );
                    }
                    continue;
                }
                WorkerEvent::Cancelled { job_id } => {
                    if let Some(finishing) = programmatic_results.remove(&job_id) {
                        finish_programmatic_with_result(
                            finishing.id,
                            finishing.owner_token,
                            finishing.replies,
                            Err("cancelled".into()),
                            &mut programmatic_completions,
                        );
                        continue;
                    }
                    handle_dictation_event(
                        WorkerEvent::Cancelled { job_id },
                        &mut events,
                        indicator.as_ref(),
                    )?;
                    continue;
                }
                event => handle_dictation_event(event, &mut events, indicator.as_ref())?,
            }
        }
        input_monitor.set_escape_cancels(
            hotkeys.is_recording()
                || voice.is_some()
                || programmatic.is_some()
                || dictation_worker.pending_count() > 0,
        );
        if received_worker_event {
            emit_engine_state(
                &mut events,
                hotkeys.is_recording() || voice.is_some(),
                &dictation_worker,
                mode,
                &input.device_name(),
            )?;
        }

        while let Some(audio_event) = input.try_recv_event() {
            match audio_event {
                DictationAudioEvent::ReadyIntentional { .. } => {
                    if input.is_recording() {
                        feedback::play(Tone::DictationStart);
                        crate::corrections::refresh_screen_names();
                    }
                }
                DictationAudioEvent::OpenFailed { error, .. } => {
                    programmatic = None;
                    abandon_capture(&mut hotkeys, &mut voice);
                    fail_capture(
                        format!("Could not open microphone: {error}"),
                        &dictation_worker,
                        mode,
                        &input.device_name(),
                        &mut events,
                        indicator.as_ref(),
                    )?;
                }
                DictationAudioEvent::RecognitionDiscontinuity { dropped_frames } => {
                    // With Voice Commands off nothing reads the recognition buffer, so it
                    // always "falls behind"; only a running recognizer is worth a warning.
                    if recognizer.is_some() {
                        tracing::warn!(
                            dropped_recognition_frames = dropped_frames,
                            dropped_recognition_ms =
                                dropped_frames * 1_000 / u64::from(input.sample_rate()),
                            "command recognition fell behind; dictation capture remained continuous"
                        );
                    }
                    resync_recognizer(&input, recognizer.as_mut())?;
                }
                DictationAudioEvent::CaptureDiscontinuity {
                    was_recording,
                    gap_ms,
                    ..
                } => {
                    resync_recognizer(&input, recognizer.as_mut())?;
                    if was_recording {
                        programmatic = None;
                        abandon_capture(&mut hotkeys, &mut voice);
                        fail_capture(
                            format!("Microphone audio was interrupted for {gap_ms} ms."),
                            &dictation_worker,
                            mode,
                            &input.device_name(),
                            &mut events,
                            indicator.as_ref(),
                        )?;
                    }
                }
                DictationAudioEvent::Reopened => {
                    resync_recognizer(&input, recognizer.as_mut())?;
                    if !input.is_recording() {
                        emit_state(&mut events, false, mode, &input.device_name())?;
                    }
                }
                DictationAudioEvent::Interrupted { was_recording, .. } => {
                    if was_recording {
                        programmatic = None;
                    }
                    abandon_capture(&mut hotkeys, &mut voice);
                    resync_recognizer(&input, recognizer.as_mut())?;
                    if was_recording {
                        fail_capture(
                            "Microphone capture was interrupted; reconnecting.".into(),
                            &dictation_worker,
                            mode,
                            &input.device_name(),
                            &mut events,
                            indicator.as_ref(),
                        )?;
                    }
                }
            }
        }

        let audio = input.recv_timeout(Duration::from_millis(20))?;
        if let (Some(active), Some(audio)) = (&mut programmatic, &audio) {
            if active.last_level.elapsed() >= Duration::from_millis(30) {
                let _ = active.levels.try_send(level_for(&audio.samples));
                active.last_level = Instant::now();
            }
            if let Some(sender) = &active.audio {
                match sender.try_send(DictationAudioChunk {
                    samples: audio.samples.clone(),
                }) {
                    Ok(()) | Err(TrySendError::Full(_)) => {}
                    Err(TrySendError::Disconnected(_)) => active.audio = None,
                }
            }
        }
        if let Some(audio) = &audio
            && audio.is_current(input.recognition_generation())
            && recognizer.is_some()
            && programmatic.is_none()
            && !hotkeys.suppresses_recognition()
        {
            let generation = input.recognition_generation();
            if recognition_origin
                .and_then(|origin| origin.for_generation(generation))
                .is_none()
            {
                recognition_origin = Some(RecognitionOrigin {
                    generation,
                    at: audio.captured_from(),
                });
            }
        }
        let mut fed_generation = None;
        if let Some(audio) = audio.filter(|audio| audio.is_current(input.recognition_generation()))
        {
            let suppress_non_voice = programmatic.is_some() || hotkeys.suppresses_recognition();
            if (voice.is_some() || suppress_non_voice)
                && let Some(indicator) = &indicator
            {
                indicator.meter(&audio.samples);
            }
            if (voice.is_some() || !suppress_non_voice)
                && let Some(recognizer) = &mut recognizer
            {
                let generation = input.recognition_generation();
                recognizer.add_audio(&audio.samples, input.sample_rate())?;
                fed_generation = Some(generation);
            }
        }
        if fed_generation.is_some_and(|generation| generation != input.recognition_generation()) {
            resync_recognizer(&input, recognizer.as_mut())?;
            continue;
        }
        if !input.is_recovering()
            && programmatic.is_none()
            && !hotkeys.suppresses_recognition()
            && last_update.elapsed() >= UPDATE_INTERVAL
            && let Some(recognizer) = &mut recognizer
            && let Some(action_executor) = &action_executor
        {
            let generation = input.recognition_generation();
            if recognition_origin
                .and_then(|origin| origin.for_generation(generation))
                .is_none()
            {
                resync_recognizer(&input, Some(recognizer))?;
                last_update = Instant::now();
                continue;
            }
            let updates = recognizer.update()?;
            if generation != input.recognition_generation() {
                resync_recognizer(&input, Some(recognizer))?;
                last_update = Instant::now();
                continue;
            }
            for update in updates {
                if generation != input.recognition_generation() {
                    resync_recognizer(&input, Some(recognizer))?;
                    break;
                }
                let active_runtime = personal_commands
                    .as_ref()
                    .map_or_else(|| native_runtime.clone(), |runtime| runtime.snapshot());
                let is_completed = matches!(update.phase, TranscriptPhase::Completed);
                let activate = if mode == Mode::Listening && voice.is_none() {
                    activation_stability.observe(
                        &active_runtime.dictation,
                        &update.text,
                        is_completed,
                        Instant::now(),
                    )
                } else {
                    activation_stability.reset();
                    false
                };
                if activate {
                    if generation != input.recognition_generation() {
                        break;
                    }
                    let boundary = recognition_boundary(
                        recognition_origin,
                        generation,
                        update.end_ms,
                        input.captured_through(),
                    );
                    if !start_voice_capture(
                        &mut voice,
                        active_runtime.dictation.clone(),
                        recognizer,
                        &input,
                        boundary,
                        generation,
                        mode,
                        &input.device_name(),
                        &mut events,
                        indicator.as_ref(),
                    )? {
                        break;
                    }
                    events.emit(&VoiceEvent::Command {
                        timestamp_ms: now_ms(),
                        heard: update.text,
                        command: Some("dictation.start".into()),
                        outcome: CommandOutcome::Executed,
                        context: context.label(),
                    })?;
                    break;
                }
                if let Some(active) = &mut voice {
                    let control = active
                        .protocol
                        .control_suffix(&update.text)
                        .map(|(control, _)| control);
                    if let Some(control) = active.stability.observe(control, is_completed) {
                        if !input.consume_recognition(generation)? {
                            break;
                        }
                        let boundary = recognition_boundary(
                            recognition_origin,
                            generation,
                            update.end_ms,
                            input.captured_through(),
                        );
                        let active = voice.take().expect("voice capture is active");
                        recognizer.reset_stream()?;
                        handle_voice_dictation_control(
                            control,
                            &update.text,
                            active.protocol,
                            &input,
                            boundary,
                            &dictation_worker,
                            mode,
                            &context,
                            &input.device_name(),
                            &mut events,
                            indicator.as_ref(),
                        )?;
                        break;
                    }
                    continue;
                }
                events.emit(&VoiceEvent::Transcript {
                    timestamp_ms: now_ms(),
                    phase: update.phase,
                    latency_ms: update.latency_ms,
                    text: update.text.clone(),
                })?;
                if is_completed {
                    if generation != input.recognition_generation() {
                        break;
                    }
                    let boundary = recognition_boundary(
                        recognition_origin,
                        generation,
                        update.end_ms,
                        input.captured_through(),
                    );
                    handle_command(
                        &active_runtime.commands,
                        &mut mode,
                        &mut voice,
                        active_runtime.dictation.clone(),
                        recognizer,
                        &input,
                        boundary,
                        generation,
                        action_executor,
                        personal_commands.as_ref(),
                        meeting_requests.as_ref(),
                        &update.text,
                        &context,
                        &input_monitor.activity,
                        &input.device_name(),
                        &mut events,
                        indicator.as_ref(),
                    )?;
                }
            }
            last_update = Instant::now();
        }
    }

    events.emit(&VoiceEvent::State {
        timestamp_ms: now_ms(),
        state: VoiceState::Stopping,
        device: input.device_name(),
    })?;
    events.flush()?;
    if let Some(indicator) = &indicator {
        indicator.send(DictationIndicatorEvent::Discarded);
    }
    Ok(())
}

fn level_for(samples: &[f32]) -> DictationLevel {
    let (sum_squares, peak) = samples
        .iter()
        .fold((0.0_f64, 0.0_f32), |(sum, peak), sample| {
            let magnitude = sample.abs();
            (
                sum + f64::from(*sample) * f64::from(*sample),
                peak.max(magnitude),
            )
        });
    let rms = if samples.is_empty() {
        0.0
    } else {
        (sum_squares / samples.len() as f64).sqrt() as f32
    };
    DictationLevel {
        rms_db: amplitude_db(rms),
        peak_db: amplitude_db(peak),
    }
}

fn remember_programmatic_completion(
    completions: &mut VecDeque<ProgrammaticCompletion>,
    completion: ProgrammaticCompletion,
) {
    completions.push_back(completion);
    while completions.len() > PROGRAMMATIC_COMPLETION_LIMIT {
        completions.pop_front();
    }
}

fn finish_programmatic_with_result(
    id: u64,
    owner_token: String,
    replies: Vec<SyncSender<Result<ProgrammaticDictationResult, String>>>,
    result: Result<ProgrammaticDictationResult, String>,
    completions: &mut VecDeque<ProgrammaticCompletion>,
) {
    for reply in replies {
        let _ = reply.send(result.clone());
    }
    remember_programmatic_completion(
        completions,
        ProgrammaticCompletion {
            id,
            owner_token,
            outcome: ProgrammaticTerminalOutcome::Finished(result),
        },
    );
}

fn cancel_programmatic_capture(
    active: ProgrammaticDictation,
    input: &DictationAudio,
    recognizer: &mut Option<Moonshine>,
    completions: &mut VecDeque<ProgrammaticCompletion>,
) -> Result<()> {
    input.cancel()?;
    reset_command_recognizer(input, recognizer)?;
    remember_programmatic_completion(
        completions,
        ProgrammaticCompletion {
            id: active.id,
            owner_token: active.owner_token,
            outcome: ProgrammaticTerminalOutcome::Cancelled,
        },
    );
    Ok(())
}

fn programmatic_lease_expired(deadline: Instant, now: Instant) -> bool {
    now >= deadline
}

fn amplitude_db(amplitude: f32) -> f32 {
    (20.0 * amplitude.max(0.000_001).log10()).max(-120.0)
}

fn load_command_recognizer(
    project_root: std::path::PathBuf,
) -> Receiver<Result<Moonshine, String>> {
    set_command_model_status(CommandModelStatus::Loading);
    spawn_command_load(move || {
        crate::moonshine::install_model().and_then(|_| Moonshine::load(&project_root))
    })
}

fn spawn_command_load<T: Send + 'static>(
    load: impl FnOnce() -> Result<T> + Send + 'static,
) -> Receiver<Result<T, String>> {
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _ = sender.send(load().map_err(|error| error.to_string()));
    });
    receiver
}

#[allow(clippy::too_many_arguments)]
fn start_voice_capture(
    voice: &mut Option<VoiceCapture>,
    protocol: Arc<DictationProtocol>,
    recognizer: &mut Moonshine,
    dictation: &DictationAudio,
    boundary: CaptureInstant,
    recognition_generation: u64,
    mode: Mode,
    device: &str,
    events: &mut EventLog,
    indicator: Option<&DictationIndicatorSender>,
) -> Result<bool> {
    if !dictation.start_voice(boundary, recognition_generation)? {
        return Ok(false);
    }
    recognizer.reset_stream()?;
    *voice = Some(VoiceCapture {
        protocol,
        stability: ControlStability::default(),
    });
    feedback::play(Tone::DictationStart);
    events.dictation(DictationPhase::Started, "")?;
    if let Some(indicator) = indicator {
        indicator.send(DictationIndicatorEvent::Started);
    }
    emit_state(events, true, mode, device)?;
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
fn handle_hotkey_action(
    action: HotkeyAction,
    action_at: CaptureInstant,
    recognizer: &mut Option<Moonshine>,
    dictation: &DictationAudio,
    worker: &DictationWorker,
    mode: Mode,
    context: &ContextSnapshot,
    device: &str,
    events: &mut EventLog,
    indicator: Option<&DictationIndicatorSender>,
) -> Result<bool> {
    match action {
        HotkeyAction::Start => {
            if !dictation.start(action_at)? {
                return Ok(false);
            }
            reset_command_recognizer(dictation, recognizer)?;
            worker.prepare_paste();
            worker.begin_ahead();
            events.dictation(DictationPhase::Started, "")?;
            if let Some(indicator) = indicator {
                indicator.send(DictationIndicatorEvent::Started);
            }
            emit_state(events, true, mode, device)
        }
        HotkeyAction::Finish => {
            if dictation.become_intentional(action_at)? {
                feedback::play(Tone::DictationStart);
            }
            let _ = finish_dictation(
                dictation,
                action_at,
                worker,
                TranscriptionTarget::Paste,
                None,
                context,
                device,
                events,
                indicator,
            )?;
            reset_command_recognizer(dictation, recognizer)?;
            emit_engine_state(events, false, worker, mode, device)
        }
        HotkeyAction::Discard | HotkeyAction::Cancel => {
            worker.end_ahead();
            end_capture(
                if matches!(action, HotkeyAction::Cancel) {
                    CaptureEnd::Cancelled
                } else {
                    CaptureEnd::Discarded
                },
                dictation,
                recognizer,
                mode,
                device,
                events,
                indicator,
            )
        }
        HotkeyAction::ToggleMeeting | HotkeyAction::Transform(_) => Ok(()),
        HotkeyAction::PasteLast | HotkeyAction::PasteMeeting => {
            worker.end_ahead();
            dictation.cancel()?;
            reset_command_recognizer(dictation, recognizer)?;
            let paste_result = match action {
                HotkeyAction::PasteLast => worker.paste_last(),
                HotkeyAction::PasteMeeting => worker.paste_meeting(),
                _ => unreachable!(),
            };
            if let Err(error) = paste_result {
                feedback::play(Tone::Error);
                events.dictation(DictationPhase::Failed(error.into()), "")?;
            }
            emit_engine_state(events, false, worker, mode, device)
        }
    }?;
    Ok(true)
}

/// The meeting notes shortcut: starts notes, or stops and saves the ones being taken.
/// While notes are starting it does nothing.
fn toggle_meeting_notes(requests: Option<&SyncSender<MeetingRequest>>) {
    let Some(requests) = requests else {
        return;
    };
    let status = crate::meeting::list()
        .ok()
        .and_then(|meetings| crate::meeting::active(&meetings).map(|meeting| meeting.status));
    let request = match status {
        // While the last meeting is still being written, the Notetaker answers with a notice.
        None | Some(crate::meeting::MeetingStatus::Transcribing) => MeetingRequest::Start,
        Some(crate::meeting::MeetingStatus::Recording) => MeetingRequest::Stop,
        Some(_) => return,
    };
    tracing::info!(?request, "meeting notes shortcut pressed");
    if let Err(error) = requests.try_send(request) {
        tracing::warn!(%error, "meeting notes shortcut could not reach the Notetaker");
    }
}

/// The instant a shortcut edge applies to. A released microphone has no
/// authoritative timeline yet, so the edge uses wall-clock time instead.
fn capture_boundary(input: &DictationAudio, release_while_idle: bool) -> CaptureInstant {
    if release_while_idle {
        CaptureInstant::now()
    } else {
        input.captured_through()
    }
}

fn reset_recognizer(recognizer: Option<&mut Moonshine>) -> Result<()> {
    if let Some(recognizer) = recognizer {
        recognizer.reset_stream()?;
    }
    Ok(())
}

/// Drops queued command audio and restarts the Moonshine stream after the
/// owner already advanced the recognition generation.
fn resync_recognizer(dictation: &DictationAudio, recognizer: Option<&mut Moonshine>) -> Result<()> {
    dictation.discard_recognition_backlog();
    reset_recognizer(recognizer)
}

/// Advances the recognition generation, then resynchronizes the recognizer.
fn reset_command_recognizer(
    dictation: &DictationAudio,
    recognizer: &mut Option<Moonshine>,
) -> Result<()> {
    dictation.invalidate_recognition()?;
    reset_recognizer(recognizer.as_mut())
}

/// Drops the shortcut- and voice-owned capture state after the microphone
/// stopped delivering audio. Programmatic ownership stays with the caller
/// because only a recording interruption ends it.
fn abandon_capture(hotkeys: &mut DictationHotkey, voice: &mut Option<VoiceCapture>) {
    hotkeys.suspend();
    *voice = None;
}

fn fail_capture(
    message: String,
    worker: &DictationWorker,
    mode: Mode,
    device: &str,
    events: &mut EventLog,
    indicator: Option<&DictationIndicatorSender>,
) -> Result<()> {
    feedback::play(Tone::Error);
    events.dictation(DictationPhase::Failed(message), "")?;
    if let Some(indicator) = indicator {
        indicator.send(DictationIndicatorEvent::Failed);
    }
    emit_engine_state(events, false, worker, mode, device)
}

#[derive(Clone, Copy)]
enum CaptureEnd {
    /// The capture never became a dictation; no feedback tone.
    Discarded,
    /// The user cancelled an intentional capture; plays the cancel tone.
    Cancelled,
}

/// Cancels the active capture and resets command recognition before
/// reporting the ending.
fn end_capture(
    end: CaptureEnd,
    dictation: &DictationAudio,
    recognizer: &mut Option<Moonshine>,
    mode: Mode,
    device: &str,
    events: &mut EventLog,
    indicator: Option<&DictationIndicatorSender>,
) -> Result<()> {
    dictation.cancel()?;
    reset_command_recognizer(dictation, recognizer)?;
    report_capture_end(end, mode, device, events, indicator)
}

fn report_capture_end(
    end: CaptureEnd,
    mode: Mode,
    device: &str,
    events: &mut EventLog,
    indicator: Option<&DictationIndicatorSender>,
) -> Result<()> {
    let (phase, indicator_event) = match end {
        CaptureEnd::Discarded => (
            DictationPhase::Discarded,
            DictationIndicatorEvent::Discarded,
        ),
        CaptureEnd::Cancelled => {
            feedback::play(Tone::Cancel);
            (
                DictationPhase::Cancelled,
                DictationIndicatorEvent::Cancelled,
            )
        }
    };
    events.dictation(phase, "")?;
    if let Some(indicator) = indicator {
        indicator.send(indicator_event);
    }
    emit_state(events, false, mode, device)
}

#[allow(clippy::too_many_arguments)]
fn handle_command(
    commands: &CommandConfig,
    mode: &mut Mode,
    voice: &mut Option<VoiceCapture>,
    active_protocol: Arc<DictationProtocol>,
    recognizer: &mut Moonshine,
    dictation: &DictationAudio,
    boundary: CaptureInstant,
    recognition_generation: u64,
    action_executor: &ActionExecutor,
    personal_commands: Option<&crate::personal_commands::PersonalCommands>,
    meeting_requests: Option<&SyncSender<MeetingRequest>>,
    heard: &str,
    context: &ContextSnapshot,
    input_activity: &InputActivity,
    device: &str,
    events: &mut EventLog,
    indicator: Option<&DictationIndicatorSender>,
) -> Result<()> {
    let decision = commands.resolve(*mode, heard, context);
    let starts_dictation = matches!(
        &decision,
        Decision::Execute {
            action: Action::StartDictation,
            ..
        }
    );
    if !matches!(&decision, Decision::Ignore)
        && !starts_dictation
        && !dictation.consume_recognition(recognition_generation)?
    {
        return Ok(());
    }
    if matches!(
        &decision,
        Decision::Execute { .. } | Decision::ExecuteSequence { .. }
    ) {
        input_activity.invalidate();
    }
    let decision = match decision {
        Decision::ExecuteSequence { commands } => {
            let submission = action_executor.submit_sequence(
                commands
                    .iter()
                    .map(|command| (command.id, command.action.clone())),
                heard,
                context.label(),
            );
            if submission.is_err() {
                feedback::play(Tone::Error);
            }
            for command in commands {
                events.emit(&VoiceEvent::Command {
                    timestamp_ms: now_ms(),
                    heard: heard.into(),
                    command: Some(command.id.into()),
                    outcome: match submission {
                        Ok(()) => CommandOutcome::Submitted,
                        Err(error) => CommandOutcome::Failed(error.into()),
                    },
                    context: context.label(),
                })?;
            }
            return Ok(());
        }
        decision => decision,
    };
    let (command, outcome) = match decision {
        Decision::Ignore => (None, CommandOutcome::Ignored),
        Decision::Wake => {
            *mode = Mode::Listening;
            feedback::play(Tone::Wake);
            emit_state(events, false, *mode, device)?;
            (Some("mode.wake".into()), CommandOutcome::Woke)
        }
        Decision::Sleep => {
            *mode = Mode::Sleeping;
            feedback::play(Tone::Sleep);
            emit_state(events, false, *mode, device)?;
            (Some("mode.sleep".into()), CommandOutcome::Slept)
        }
        Decision::Execute {
            id,
            action: Action::StartDictation,
        } => {
            let _ = start_voice_capture(
                voice,
                active_protocol,
                recognizer,
                dictation,
                boundary,
                recognition_generation,
                *mode,
                device,
                events,
                indicator,
            )?;
            (Some(id.into()), CommandOutcome::Executed)
        }
        Decision::Execute { id, action }
            if matches!(action, Action::StartMeeting | Action::StopMeeting) =>
        {
            let request = match action {
                Action::StartMeeting => MeetingRequest::Start,
                Action::StopMeeting => MeetingRequest::Stop,
                _ => unreachable!(),
            };
            let outcome = meeting_requests
                .ok_or("meeting controls require the Hello app")
                .and_then(|requests| {
                    requests.try_send(request).map_err(|error| match error {
                        TrySendError::Full(_) => "meeting controller is busy",
                        TrySendError::Disconnected(_) => "meeting controller is unavailable",
                    })
                });
            submission_outcome(id, outcome, CommandOutcome::Executed)
        }
        Decision::Execute {
            id,
            action:
                Action::InvokeHandler {
                    generation,
                    captures,
                },
        } => {
            let outcome = personal_commands
                .ok_or("personal command host is unavailable")
                .and_then(|runtime| {
                    runtime.invoke(generation, id, heard, context.clone(), captures)
                });
            submission_outcome(id, outcome, CommandOutcome::Submitted)
        }
        Decision::Execute { id, action } => submission_outcome(
            id,
            action_executor.submit(id, action, heard, context.label()),
            CommandOutcome::Submitted,
        ),
        Decision::ExecuteSequence { .. } => unreachable!(),
    };
    events.emit(&VoiceEvent::Command {
        timestamp_ms: now_ms(),
        heard: heard.into(),
        command,
        outcome,
        context: context.label(),
    })?;
    Ok(())
}

/// The command event for a submission: `ok` on success, otherwise a failure
/// outcome with the error tone.
fn submission_outcome(
    id: &str,
    result: Result<(), &str>,
    ok: CommandOutcome,
) -> (Option<String>, CommandOutcome) {
    let outcome = match result {
        Ok(()) => ok,
        Err(error) => {
            feedback::play(Tone::Error);
            CommandOutcome::Failed(error.into())
        }
    };
    (Some(id.into()), outcome)
}

fn handle_action_outcome(outcome: ActionOutcome, events: &mut EventLog) -> Result<()> {
    let command_outcome = match outcome.result {
        Ok(()) => CommandOutcome::Executed,
        Err(error) => {
            feedback::play(Tone::Error);
            CommandOutcome::Failed(error)
        }
    };
    events.emit(&VoiceEvent::Command {
        timestamp_ms: now_ms(),
        heard: outcome.heard,
        command: Some(outcome.id),
        outcome: command_outcome,
        context: outcome.context,
    })?;
    Ok(())
}

fn emit_state(events: &mut EventLog, suppressed: bool, mode: Mode, device: &str) -> Result<()> {
    emit_voice_state(events, suppressed, false, mode, device)
}

fn emit_engine_state(
    events: &mut EventLog,
    capturing: bool,
    worker: &DictationWorker,
    mode: Mode,
    device: &str,
) -> Result<()> {
    emit_voice_state(events, capturing, worker.is_busy(), mode, device)
}

fn emit_voice_state(
    events: &mut EventLog,
    capturing: bool,
    transcribing: bool,
    mode: Mode,
    device: &str,
) -> Result<()> {
    events.emit(&VoiceEvent::State {
        timestamp_ms: now_ms(),
        state: if capturing {
            VoiceState::Dictating
        } else if transcribing {
            VoiceState::Transcribing
        } else if mode == Mode::Sleeping {
            VoiceState::Sleeping
        } else {
            VoiceState::Listening
        },
        device: device.into(),
    })?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn finish_dictation(
    capture: &DictationAudio,
    ended_at: CaptureInstant,
    worker: &DictationWorker,
    target: TranscriptionTarget,
    protocol: Option<Arc<DictationProtocol>>,
    context: &ContextSnapshot,
    device: &str,
    events: &mut EventLog,
    indicator: Option<&DictationIndicatorSender>,
) -> Result<FinishResult> {
    let Finish::Transcribe(clip) = capture.finish(ended_at)? else {
        events.dictation(DictationPhase::Discarded, "")?;
        if let Some(indicator) = indicator {
            indicator.send(DictationIndicatorEvent::Discarded);
        }
        return Ok(FinishResult::Discarded);
    };
    feedback::play(Tone::DictationStop);
    events.emit(&VoiceEvent::State {
        timestamp_ms: now_ms(),
        state: VoiceState::Transcribing,
        device: device.into(),
    })?;
    events.dictation(DictationPhase::Transcribing, "")?;
    match worker.transcribe(clip, target, protocol, context.clone()) {
        Ok(job_id) => {
            if let Some(indicator) = indicator {
                indicator.send(DictationIndicatorEvent::Submitted {
                    job_id: job_id.value(),
                });
            }
            Ok(FinishResult::Submitted)
        }
        Err(error) => {
            feedback::play(Tone::Error);
            events.dictation(DictationPhase::Failed(error.into()), "")?;
            if let Some(indicator) = indicator {
                indicator.send(DictationIndicatorEvent::Failed);
            }
            Ok(FinishResult::Rejected(error.into()))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_voice_dictation_control(
    control: DictationControl,
    heard: &str,
    protocol: Arc<DictationProtocol>,
    dictation: &DictationAudio,
    boundary: CaptureInstant,
    worker: &DictationWorker,
    mode: Mode,
    context: &ContextSnapshot,
    device: &str,
    events: &mut EventLog,
    indicator: Option<&DictationIndicatorSender>,
) -> Result<()> {
    let id = match control {
        DictationControl::Stop => "dictation.stop",
        DictationControl::Send => "dictation.send",
        DictationControl::Cancel => "dictation.cancel",
    };
    match control {
        DictationControl::Stop | DictationControl::Send => {
            let target = match control {
                DictationControl::Send => TranscriptionTarget::Send,
                DictationControl::Stop => TranscriptionTarget::Paste,
                DictationControl::Cancel => unreachable!(),
            };
            let finish = finish_dictation(
                dictation,
                boundary,
                worker,
                target,
                Some(protocol),
                context,
                device,
                events,
                indicator,
            )?;
            emit_engine_state(events, false, worker, mode, device)?;
            events.emit(&VoiceEvent::Command {
                timestamp_ms: now_ms(),
                heard: heard.into(),
                command: Some(id.into()),
                outcome: finish_outcome(&finish),
                context: context.label(),
            })?;
            return Ok(());
        }
        DictationControl::Cancel => {
            // The caller already consumed the recognition generation and reset
            // the stream, so only the capture itself is cancelled here.
            dictation.cancel()?;
            report_capture_end(CaptureEnd::Cancelled, mode, device, events, indicator)?;
        }
    }
    events.emit(&VoiceEvent::Command {
        timestamp_ms: now_ms(),
        heard: heard.into(),
        command: Some(id.into()),
        outcome: CommandOutcome::Executed,
        context: context.label(),
    })?;
    Ok(())
}

fn recognition_boundary(
    origin: Option<RecognitionOrigin>,
    generation: u64,
    stream_ms: u64,
    fallback: CaptureInstant,
) -> CaptureInstant {
    origin
        .and_then(|origin| origin.for_generation(generation))
        .and_then(|origin| origin.checked_add(Duration::from_millis(stream_ms)))
        .unwrap_or(fallback)
}

fn finish_outcome(result: &FinishResult) -> CommandOutcome {
    match result {
        FinishResult::Submitted => CommandOutcome::Executed,
        FinishResult::Discarded => CommandOutcome::Failed("capture was too short".into()),
        FinishResult::Rejected(error) => CommandOutcome::Failed(error.clone()),
    }
}

fn handle_dictation_event(
    event: WorkerEvent,
    events: &mut EventLog,
    indicator: Option<&DictationIndicatorSender>,
) -> Result<()> {
    match event {
        WorkerEvent::Completed {
            job_id,
            result: Ok(text),
            ..
        } if text.trim().is_empty() => {
            events.dictation(DictationPhase::Discarded, "")?;
            if let Some(indicator) = indicator {
                indicator.send(DictationIndicatorEvent::JobCompleted {
                    job_id: job_id.value(),
                });
            }
        }
        WorkerEvent::Completed {
            job_id,
            target,
            result: Ok(text),
            processing,
        } => {
            let phase = match target {
                TranscriptionTarget::Paste | TranscriptionTarget::Send => DictationPhase::Pasted,
                TranscriptionTarget::Service => return Ok(()),
            };
            events.processed_dictation(phase, text, processing)?;
            if let Some(indicator) = indicator {
                indicator.send(DictationIndicatorEvent::JobCompleted {
                    job_id: job_id.value(),
                });
            }
        }
        WorkerEvent::Completed {
            job_id,
            result: Err(error),
            ..
        } => {
            tracing::error!(%error, "dictation failed");
            feedback::play(Tone::Error);
            events.dictation(DictationPhase::Failed(error), "")?;
            if let Some(indicator) = indicator {
                indicator.send(DictationIndicatorEvent::JobFailed {
                    job_id: job_id.value(),
                });
            }
        }
        WorkerEvent::Stage { job_id, stage } => {
            if let Some(indicator) = indicator {
                indicator.send(match stage {
                    DictationJobStage::Transcribing => DictationIndicatorEvent::Transcribing {
                        job_id: job_id.value(),
                    },
                    DictationJobStage::Processing => DictationIndicatorEvent::Processing {
                        job_id: job_id.value(),
                    },
                });
            }
        }
        WorkerEvent::Cancelled { .. } => {}
        WorkerEvent::ModelFailed(error) => {
            tracing::error!(%error, "dictation failed");
            feedback::play(Tone::Error);
            events.dictation(DictationPhase::Failed(error), "")?;
            if let Some(indicator) = indicator {
                indicator.send(DictationIndicatorEvent::Failed);
            }
        }
        WorkerEvent::Pasted {
            kind,
            result: Ok(text),
        } => {
            let phase = match kind {
                PasteKind::LastTranscript => DictationPhase::Repasted,
                PasteKind::MeetingDelta => DictationPhase::MeetingPasted,
            };
            events.dictation(phase, text)?;
        }
        WorkerEvent::Pasted {
            result: Err(error), ..
        } => {
            feedback::play(Tone::Error);
            events.dictation(DictationPhase::Failed(error), "")?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_preparation_does_not_block_the_listener_or_propagate_failure() {
        let (release, wait) = mpsc::sync_channel(1);
        let (loaded, receiver) = mpsc::sync_channel(1);
        let caller = std::thread::spawn(move || {
            let pending = spawn_command_load(move || {
                wait.recv().unwrap();
                Err::<(), _>(color_eyre::eyre::eyre!("fixture download failed"))
            });
            loaded.send(pending).unwrap();
        });
        let pending = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("listener must not wait for the command model");
        assert!(matches!(pending.try_recv(), Err(TryRecvError::Empty)));
        release.send(()).unwrap();
        assert_eq!(
            pending
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap_err(),
            "fixture download failed"
        );
        caller.join().unwrap();
    }

    fn say_protocol() -> DictationProtocol {
        DictationProtocol::try_new(
            vec!["say".into()],
            vec!["say stop".into()],
            vec!["say send".into()],
            vec!["say cancel".into()],
        )
        .unwrap()
    }

    #[test]
    fn programmatic_meter_reports_rms_and_peak_in_decibels() {
        let level = level_for(&[0.5, -0.5, 0.0, 0.0]);
        assert!((level.rms_db - -9.0309).abs() < 0.001);
        assert!((level.peak_db - -6.0206).abs() < 0.001);
        assert_eq!(level_for(&[]).rms_db, -120.0);
    }

    #[test]
    fn programmatic_lease_expires_at_its_deadline() {
        let now = Instant::now();
        let deadline = now + PROGRAMMATIC_LEASE;
        assert!(!programmatic_lease_expired(
            deadline,
            deadline - Duration::from_millis(1)
        ));
        assert!(programmatic_lease_expired(deadline, deadline));
    }

    #[test]
    fn programmatic_completion_cache_is_bounded() {
        let mut completions = VecDeque::new();
        for id in 0..PROGRAMMATIC_COMPLETION_LIMIT as u64 + 2 {
            remember_programmatic_completion(
                &mut completions,
                ProgrammaticCompletion {
                    id,
                    owner_token: format!("owner-{id}"),
                    outcome: ProgrammaticTerminalOutcome::Cancelled,
                },
            );
        }
        assert_eq!(completions.len(), PROGRAMMATIC_COMPLETION_LIMIT);
        assert_eq!(completions.front().map(|completion| completion.id), Some(2));
    }

    #[test]
    fn recognition_boundary_ignores_an_origin_from_a_stale_generation() {
        let at = CaptureInstant::from_nanos(60_000_000_000);
        let fallback = CaptureInstant::from_nanos(90_000_000_000);
        let origin = Some(RecognitionOrigin { generation: 3, at });

        assert_eq!(
            recognition_boundary(origin, 3, 250, fallback),
            at + Duration::from_millis(250)
        );
        assert_eq!(recognition_boundary(origin, 4, 250, fallback), fallback);
        assert_eq!(recognition_boundary(None, 3, 250, fallback), fallback);
    }

    #[test]
    fn transient_start_hypothesis_does_not_activate_voice_dictation() {
        let now = Instant::now();
        let mut stability = ActivationStability::default();
        let protocol = say_protocol();

        assert!(!stability.observe(&protocol, "say", false, now));
        assert!(!stability.observe(
            &protocol,
            "denormalized",
            false,
            now + Duration::from_millis(200)
        ));
    }

    #[test]
    fn stable_standalone_start_phrase_activates_voice_dictation() {
        let now = Instant::now();
        let mut stability = ActivationStability::default();
        let protocol = say_protocol();

        assert!(!stability.observe(&protocol, "say", false, now));
        assert!(stability.observe(&protocol, "Say.", false, now + Duration::from_millis(200)));
    }

    #[test]
    fn stable_start_prefix_with_dictated_speech_activates() {
        let now = Instant::now();
        let mut stability = ActivationStability::default();
        let protocol = say_protocol();

        assert!(!stability.observe(&protocol, "say", false, now));
        assert!(stability.observe(
            &protocol,
            "say something about normalization",
            false,
            now + Duration::from_millis(200)
        ));
    }

    #[test]
    fn completed_standalone_start_phrase_activates_immediately() {
        let mut stability = ActivationStability::default();

        assert!(stability.observe(&say_protocol(), "Say!", true, Instant::now()));
    }
}
